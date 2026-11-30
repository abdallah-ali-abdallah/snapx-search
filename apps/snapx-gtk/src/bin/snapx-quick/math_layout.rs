//! Bounded display parser and GTK layout for calculator expressions.
use gtk4 as gtk;
use gtk::prelude::*;

#[derive(Debug, PartialEq)]
enum Expr {
    Text(String), Group(Box<Expr>), Binary(Box<Expr>, &'static str, Box<Expr>),
    Unary(&'static str, Box<Expr>), Fraction(Box<Expr>, Box<Expr>), Power(Box<Expr>, Box<Expr>), Root(Box<Expr>),
}

fn permits_implicit_product(e: &Expr) -> bool {
    match e {
        Expr::Text(text) => text.bytes().last().is_some_and(|c| c.is_ascii_digit()),
        Expr::Group(_) | Expr::Power(_, _) | Expr::Root(_) => true,
        Expr::Binary(_, _, right) | Expr::Fraction(_, right) => permits_implicit_product(right),
        Expr::Unary(_, inner) => permits_implicit_product(inner),
    }
}

struct Parser<'a> { input: &'a [u8], pos: usize, depth: usize }
impl Parser<'_> {
    fn space(&mut self) { while self.input.get(self.pos).is_some_and(u8::is_ascii_whitespace) { self.pos += 1; } }
    fn take(&mut self, s: &[u8]) -> bool { self.space(); if self.input[self.pos..].starts_with(s) { self.pos += s.len(); true } else { false } }
    fn expr(&mut self) -> Option<Expr> { self.sum() }
    fn sum(&mut self) -> Option<Expr> {
        let mut e = self.product()?;
        loop { let op = if self.take(b"+") { "+" } else if self.take(b"-") { "−" } else if self.take(b"=") { "=" } else { break }; e = Expr::Binary(Box::new(e), op, Box::new(self.product()?)); }
        Some(e)
    }
    fn product(&mut self) -> Option<Expr> {
        let mut e = self.unary()?;
        loop {
            self.space();
            if self.input[self.pos..].starts_with(b"**") { break; }
            if self.take(b"*") { e = Expr::Binary(Box::new(e), "×", Box::new(self.unary()?)); }
            else if self.take(b"/") { e = Expr::Fraction(Box::new(e), Box::new(self.unary()?)); }
            else if self.input.get(self.pos) == Some(&b'(') && permits_implicit_product(&e) { e = Expr::Binary(Box::new(e), "", Box::new(self.unary()?)); }
            else { break; }
        }
        Some(e)
    }
    fn unary(&mut self) -> Option<Expr> {
        if self.take(b"-") { Some(Expr::Unary("−", Box::new(self.unary()?))) }
        else if self.take(b"+") { Some(Expr::Unary("+", Box::new(self.unary()?))) }
        else { self.power() }
    }
    fn power(&mut self) -> Option<Expr> {
        let e = self.atom()?;
        if self.take(b"^") || self.take(b"**") { Some(Expr::Power(Box::new(e), Box::new(self.unary()?))) } else { Some(e) }
    }
    fn atom(&mut self) -> Option<Expr> {
        self.space(); self.depth += 1;
        if self.depth > 32 { return None; }
        let result = if self.take(b"sqrt(") { let x = self.expr()?; if !self.take(b")") { return None; } Some(Expr::Root(Box::new(x))) }
        else if self.take(b"(") { let x = self.expr()?; if !self.take(b")") { return None; } Some(Expr::Group(Box::new(x))) }
        else {
            self.space(); let start = self.pos;
            while self.input.get(self.pos).is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'.' || *c == b'_' || *c == b',') { self.pos += 1; }
            let text = std::str::from_utf8(&self.input[start..self.pos]).ok()?;
            if text.is_empty() || (text.contains(',') && !valid_grouped_number(text)) { None } else { Some(Expr::Text(text.to_string())) }
        };
        self.depth -= 1; result
    }
}
// Commas are only accepted as thousands separators, never as operators or argument separators.
fn valid_grouped_number(text: &str) -> bool {
    let mut parts = text.split('.');
    let integer = parts.next().unwrap_or_default();
    if let Some(fraction) = parts.next() {
        if fraction.is_empty() || !fraction.bytes().all(|c| c.is_ascii_digit()) { return false; }
    }
    if parts.next().is_some() { return false; }
    let mut groups = integer.split(',');
    let first = groups.next().unwrap_or_default();
    !first.is_empty() && first.len() <= 3 && first.bytes().all(|c| c.is_ascii_digit())
        && groups.all(|g| g.len() == 3 && g.bytes().all(|c| c.is_ascii_digit()))
}
fn parse(input: &str) -> Option<Expr> {
    if input.len() > 512 || !input.is_ascii() { return None; }
    let mut p = Parser { input: input.as_bytes(), pos: 0, depth: 0 };
    let e = p.expr()?; p.space(); (p.pos == p.input.len()).then_some(e)
}
fn strip_group(e: &Expr) -> &Expr { if let Expr::Group(inner) = e { inner } else { e } }
fn label(text: &str, small: bool, compact: bool) -> gtk::Widget {
    let l = gtk::Label::new(Some(text)); l.add_css_class("math-text"); if compact { l.add_css_class("math-compact"); } if small { l.add_css_class("math-small"); } l.upcast()
}
fn row() -> gtk::Box { let b = gtk::Box::new(gtk::Orientation::Horizontal, 0); b.set_valign(gtk::Align::Center); b }
fn render(e: &Expr, small: bool, compact: bool) -> gtk::Widget {
    match e {
        Expr::Text(t) => label(t, small, compact),
        Expr::Group(x) => { let b = row(); b.append(&label("(", small, compact)); b.append(&render(x, small, compact)); b.append(&label(")", small, compact)); b.upcast() }
        Expr::Unary(op, x) => { let b = row(); b.append(&label(op, small, compact)); b.append(&render(x, small, compact)); b.upcast() }
        Expr::Binary(a, op, c) => { let b = row(); b.append(&render(a, small, compact)); if !op.is_empty() { b.append(&label(&format!(" {op} "), small, compact)); } b.append(&render(c, small, compact)); b.upcast() }
        Expr::Fraction(a, c) => {
            let b = gtk::Box::new(gtk::Orientation::Vertical, 2); b.set_valign(gtk::Align::Center);
            let n = render(strip_group(a), small, compact); n.set_halign(gtk::Align::Center); b.append(&n);
            let line = gtk::Separator::new(gtk::Orientation::Horizontal); line.add_css_class("math-rule"); b.append(&line);
            let d = render(strip_group(c), small, compact); d.set_halign(gtk::Align::Center); b.append(&d); b.upcast()
        }
        Expr::Power(a, c) => { let b = row(); b.append(&render(a, small, compact)); let exponent = render(strip_group(c), true, compact); exponent.set_valign(gtk::Align::Start); exponent.set_margin_bottom(if small { 10 } else { 18 }); b.append(&exponent); b.upcast() }
        Expr::Root(x) => { let b = row(); let radical = label("√", small, compact); radical.set_valign(gtk::Align::Center); b.append(&radical); let content = gtk::Box::new(gtk::Orientation::Horizontal, 0); content.add_css_class("math-radicand"); content.append(&render(x, small, compact)); b.append(&content); b.upcast() }
    }
}
/// Returns None for syntax we cannot faithfully render; callers retain the plain-text fallback.
pub fn widget(text: &str) -> Option<gtk::Widget> { let e = parse(text)?; let w = render(&e, false, text.len() > 24); w.set_halign(gtk::Align::Center); w.set_valign(gtk::Align::Center); w.set_hexpand(true); w.set_vexpand(true); Some(w) }

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn fraction_root_and_power() {
        let e = parse("(sqrt(16)^2)/4 = 4").unwrap();
        assert!(matches!(e, Expr::Binary(a, "=", _) if matches!(&*a, Expr::Fraction(n, d) if matches!(**n, Expr::Group(_)) && matches!(**d, Expr::Text(_)))));
        assert!(matches!(parse("sqrt(16)^2"), Some(Expr::Power(a, _)) if matches!(*a, Expr::Root(_))));
        assert!(matches!(parse("1/(2/3)"), Some(Expr::Fraction(_, d)) if matches!(*d, Expr::Group(_))));
    }
    #[test] fn unary_power_precedence_and_grouping() {
        assert!(matches!(parse("-2^2"), Some(Expr::Unary("−", x)) if matches!(*x, Expr::Power(_, _))));
        assert!(matches!(parse("(-2)^2"), Some(Expr::Power(x, _)) if matches!(*x, Expr::Group(_))));
        assert!(matches!(parse("2^-2"), Some(Expr::Power(_, x)) if matches!(*x, Expr::Unary("−", _))));
    }
    #[test] fn grouped_result_and_implicit_multiplication() {
        for input in ["55+6/5*6*(33^2) = 7,895.8", "55+6/5*6(33^2) = 7,895.8"] {
            let Expr::Binary(left, "=", result) = parse(input).unwrap() else { panic!("{input}") };
            assert_eq!(*result, Expr::Text("7,895.8".into()));
            let Expr::Binary(_, "+", product) = *left else { panic!("{input}") };
            let Expr::Binary(multiple, _, group) = *product else { panic!("{input}") };
            assert!(matches!(*group, Expr::Group(power) if matches!(*power, Expr::Power(_, _))));
            assert!(matches!(*multiple, Expr::Binary(fraction, "×", _) if matches!(*fraction, Expr::Fraction(_, _))));
        }
        assert!(matches!(parse("6(33^2)"), Some(Expr::Binary(_, "", _))));
    }
    #[test] fn falls_back_on_unsupported_and_unbalanced_input() { for s in ["sin(2)", "sqrt(1", "<b>x</b>", "2%", "1,00", "1,000,00", "1,000.2.3"] { assert!(parse(s).is_none(), "{s}"); } }
}
