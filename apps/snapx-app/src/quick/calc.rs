//! Calculator for the launcher's calc lane.
//!
//! The text is tokenised and walked by a small recursive-descent parser. Nothing
//! reaches `eval`, `exec` or `compile` (there is no interpreter here at all):
//! the only names the parser can resolve are the constants in [`constant`] and
//! the callables in [`lookup_function`], so attributes, strings, unknown
//! identifiers and unbalanced parentheses simply make [`evaluate`] return
//! `None` and the lane stays quiet.
//!
//! Percentages follow launcher habits: `10%` is 0.1, `20% of 50` is 10, while a
//! bare percentage added to or subtracted from a value is relative to it
//! (`50 + 10%` is 55). Trigonometry is in radians unless the argument carries a
//! `deg` suffix, as in `sin(30 deg)`.

/// One evaluated expression. `line` is what the launcher prints.
#[derive(Debug, Clone)]
pub struct CalcResult {
    pub value: f64,
    pub formatted: String,
    pub expr: String,
    pub line: String,
}

const DEGREE: f64 = std::f64::consts::PI / 180.0;

/// Significant digits used by the `%g`-style formatting of extreme magnitudes.
const GENERAL_PRECISION: usize = 10;

// --- names --------------------------------------------------------------

/// Constant values visible to the parser. Nothing else is resolvable.
fn constant(name: &str) -> Option<f64> {
    match name {
        "pi" | "π" => Some(std::f64::consts::PI),
        "e" => Some(std::f64::consts::E),
        "tau" => Some(std::f64::consts::TAU),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FnKind {
    Abs,
    Sqrt,
    Cbrt,
    Exp,
    Ln,
    Log,
    Log10,
    Sin,
    Cos,
    Tan,
    Asin,
    Acos,
    Atan,
    Floor,
    Ceil,
    Round,
    Min,
    Max,
    Hypot,
    Sinh, Cosh, Tanh, Asinh, Acosh, Atanh, Signum, Atan2,
}

/// Only these take their argument in degrees when it carries a `deg` suffix.
fn is_trigonometry(name: &str) -> bool {
    matches!(name, "sin" | "cos" | "tan")
}

/// name -> (callable, minimum arguments, maximum arguments or `None` for no limit)
fn lookup_function(name: &str) -> Option<(FnKind, usize, Option<usize>)> {
    let entry = match name {
        "sinh" => (FnKind::Sinh, 1, Some(1)),
        "cosh" => (FnKind::Cosh, 1, Some(1)),
        "tanh" => (FnKind::Tanh, 1, Some(1)),
        "asinh" => (FnKind::Asinh, 1, Some(1)),
        "acosh" => (FnKind::Acosh, 1, Some(1)),
        "atanh" => (FnKind::Atanh, 1, Some(1)),
        "signum" => (FnKind::Signum, 1, Some(1)),
        "atan2" => (FnKind::Atan2, 2, Some(2)),
        "abs" => (FnKind::Abs, 1, Some(1)),
        "sqrt" => (FnKind::Sqrt, 1, Some(1)),
        "cbrt" => (FnKind::Cbrt, 1, Some(1)),
        "exp" => (FnKind::Exp, 1, Some(1)),
        "ln" => (FnKind::Ln, 1, Some(1)),
        "log" => (FnKind::Log, 1, Some(2)),
        "log10" => (FnKind::Log10, 1, Some(1)),
        "sin" => (FnKind::Sin, 1, Some(1)),
        "cos" => (FnKind::Cos, 1, Some(1)),
        "tan" => (FnKind::Tan, 1, Some(1)),
        "asin" => (FnKind::Asin, 1, Some(1)),
        "acos" => (FnKind::Acos, 1, Some(1)),
        "atan" => (FnKind::Atan, 1, Some(1)),
        "floor" => (FnKind::Floor, 1, Some(1)),
        "ceil" => (FnKind::Ceil, 1, Some(1)),
        "round" => (FnKind::Round, 1, Some(2)),
        "min" => (FnKind::Min, 1, None),
        "max" => (FnKind::Max, 1, None),
        "hypot" => (FnKind::Hypot, 1, None),
        _ => return None,
    };
    Some(entry)
}

fn is_function(name: &str) -> bool {
    lookup_function(name).is_some()
}

// --- tokens -------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
enum Tok {
    Num(String),
    Ident(String),
    Op(Op),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    Plus,
    Minus,
    Star,
    Slash,
    FloorDiv,
    Percent,
    Pow,
    Caret,
    LParen,
    RParen,
    Comma,
    /// `of`, which is an identifier token but a multiplicative operator.
    Of,
}

fn op_symbol(op: Op) -> &'static str {
    match op {
        Op::Plus => "+",
        Op::Minus => "-",
        Op::Star => "*",
        Op::Slash => "/",
        Op::FloorDiv => "//",
        Op::Percent => "%",
        Op::Pow | Op::Caret => "^",
        Op::Of => "of",
        Op::LParen => "(",
        Op::RParen => ")",
        Op::Comma => ",",
    }
}

fn single_op(c: char) -> Option<Op> {
    match c {
        '+' => Some(Op::Plus),
        '-' => Some(Op::Minus),
        '*' => Some(Op::Star),
        '/' => Some(Op::Slash),
        '%' => Some(Op::Percent),
        '^' => Some(Op::Caret),
        '(' => Some(Op::LParen),
        ')' => Some(Op::RParen),
        ',' => Some(Op::Comma),
        _ => None,
    }
}

/// End index of one number literal, absorbing thousands separators.
fn scan_number(chars: &[char], start: usize, grouped: bool) -> usize {
    let length = chars.len();
    let mut index = start;
    let mut seen_point = chars[index] == '.';
    if seen_point {
        index += 1;
    }
    while index < length {
        let char = chars[index];
        if char.is_ascii_digit() {
            index += 1;
        } else if char == '.' && !seen_point {
            seen_point = true;
            index += 1;
        } else if char == ',' && !seen_point && grouped {
            let group: String = chars[index + 1..(index + 4).min(length)].iter().collect();
            let next_is_digit = index + 4 < length && chars[index + 4].is_ascii_digit();
            if group.chars().count() == 3
                && group.chars().all(|digit| digit.is_ascii_digit())
                && !next_is_digit
            {
                index += 4;
            } else {
                break;
            }
        } else {
            break;
        }
    }
    if index < length && matches!(chars[index], 'e' | 'E') {
        let mut end = index + 1;
        if end < length && matches!(chars[end], '+' | '-') { end += 1; }
        let digits = end;
        while end < length && chars[end].is_ascii_digit() { end += 1; }
        if end > digits { index = end; }
    }
    index
}

fn tokenize(text: &str) -> Result<Vec<Tok>, ()> { tokenize_mode(text, true) }

fn tokenize_mode(text: &str, grouped: bool) -> Result<Vec<Tok>, ()> {
    let chars: Vec<char> = text.chars().collect();
    let length = chars.len();
    let mut tokens: Vec<Tok> = Vec::new();
    let mut index = 0;
    while index < length {
        let char = chars[index];
        if char.is_whitespace() {
            index += 1;
        } else if char.is_ascii_digit()
            || (char == '.' && index + 1 < length && chars[index + 1].is_ascii_digit())
        {
            let end = scan_number(&chars, index, grouped);
            tokens.push(Tok::Num(chars[index..end].iter().collect()));
            index = end;
        } else if char.is_alphabetic() {
            let mut end = index + 1;
            while end < length && (chars[end].is_alphanumeric() || chars[end] == '_') {
                end += 1;
            }
            let ident: String = chars[index..end].iter().collect();
            tokens.push(Tok::Ident(ident.to_lowercase()));
            index = end;
        } else if index + 1 < length
            && ((char == '*' && chars[index + 1] == '*')
                || (char == '/' && chars[index + 1] == '/'))
        {
            let pair = if char == '*' { Op::Pow } else { Op::FloorDiv };
            tokens.push(Tok::Op(pair));
            index += 2;
        } else if let Some(op) = single_op(char) {
            tokens.push(Tok::Op(op));
            index += 1;
        } else {
            return Err(());
        }
    }
    Ok(tokens)
}

fn starts_operand(token: Option<&Tok>) -> bool {
    match token {
        Some(Tok::Num(_)) => true,
        Some(Tok::Op(Op::LParen)) => true,
        Some(Tok::Ident(text)) => constant(text).is_some() || is_function(text),
        _ => false,
    }
}

// --- arithmetic ---------------------------------------------------------

/// One parsed node: value, whether it is still a bare percentage, and its text.
#[derive(Debug, Clone)]
struct Node {
    value: f64,
    percent: bool,
    text: String,
}

/// Python's `%` keeps the sign of the divisor.
fn python_mod(left: f64, right: f64) -> f64 {
    let rem = left % right;
    if rem == 0.0 {
        0.0
    } else if (rem < 0.0) != (right < 0.0) {
        rem + right
    } else {
        rem
    }
}

/// Fold one binary operator into `left`. `syntax_only` skips domain checks so
/// the grammar can be validated without knowing where the function is defined.
fn combine(left: Node, operator: Op, right: Node, syntax_only: bool) -> Result<Node, ()> {
    let Node {
        value: left_value,
        percent: left_percent,
        text: left_text,
    } = left;
    let Node {
        value: right_value,
        percent: right_percent,
        text: right_text,
    } = right;
    match operator {
        Op::Plus | Op::Minus => {
            if right_percent && !left_percent {
                // "50 + 10%" is relative: ten percent of the left side.
                let scaled = left_value * right_value;
                let value = if operator == Op::Plus {
                    left_value + scaled
                } else {
                    left_value - scaled
                };
                return Ok(Node {
                    value,
                    percent: false,
                    text: format!("{} {} {}", left_text, op_symbol(operator), right_text),
                });
            }
            let value = if operator == Op::Plus {
                left_value + right_value
            } else {
                left_value - right_value
            };
            Ok(Node {
                value,
                percent: left_percent && right_percent,
                text: format!("{} {} {}", left_text, op_symbol(operator), right_text),
            })
        }
        Op::Star | Op::Of => Ok(Node {
            value: left_value * right_value,
            percent: false,
            text: format!("{} {} {}", left_text, op_symbol(operator), right_text),
        }),
        Op::Slash => {
            if !syntax_only && right_value == 0.0 {
                return Err(());
            }
            Ok(Node {
                value: left_value / right_value,
                percent: false,
                text: format!("{} {} {}", left_text, op_symbol(operator), right_text),
            })
        }
        Op::FloorDiv => {
            if !syntax_only && right_value == 0.0 {
                return Err(());
            }
            let quotient = left_value / right_value;
            let adjusted = python_mod(left_value, right_value);
            let div = (left_value - adjusted) / right_value;
            let mut floored = div.floor();
            if div - floored > 0.5 {
                floored += 1.0;
            }
            if div == 0.0 {
                floored = 0.0_f64.copysign(quotient);
            }
            Ok(Node {
                value: floored,
                percent: false,
                text: format!("{} {} {}", left_text, op_symbol(operator), right_text),
            })
        }
        Op::Percent => {
            if !syntax_only && right_value == 0.0 {
                return Err(());
            }
            Ok(Node {
                value: python_mod(left_value, right_value),
                percent: false,
                text: format!("{} {} {}", left_text, op_symbol(operator), right_text),
            })
        }
        Op::Pow | Op::Caret => {
            if !syntax_only {
                if left_value < 0.0 && right_value.fract() != 0.0 {
                    // Python yields a complex number here, which is not a float.
                    return Err(());
                }
                if left_value == 0.0 && right_value < 0.0 {
                    return Err(());
                }
            }
            let value = left_value.powf(right_value);
            if !syntax_only && value.is_infinite() && left_value.is_finite() && right_value.is_finite() {
                // Python raises OverflowError instead of yielding infinity.
                return Err(());
            }
            Ok(Node {
                value,
                percent: false,
                text: format!("{}^{}", left_text, right_text),
            })
        }
        Op::LParen | Op::RParen | Op::Comma => Err(()),
    }
}

fn positive_for_log(value: f64) -> Result<(), ()> {
    if value <= 0.0 {
        Err(())
    } else {
        Ok(())
    }
}

/// Python's round-half-to-even (`round`), including `round(x)` returning the
/// integral value as a float.
fn round_half_even(value: f64) -> f64 {
    if !value.is_finite() {
        return value;
    }
    let floor = value.floor();
    let fraction = value - floor;
    if fraction > 0.5 {
        floor + 1.0
    } else if fraction < 0.5 {
        floor
    } else if floor % 2.0 == 0.0 {
        floor
    } else {
        floor + 1.0
    }
}

fn round_digits(value: f64, digits: i32) -> f64 {
    if digits > 308 {
        return value;
    }
    if digits < -308 {
        return 0.0_f64.copysign(value);
    }
    if digits >= 0 {
        let scale = 10f64.powi(digits);
        round_half_even(value * scale) / scale
    } else {
        let scale = 10f64.powi(-digits);
        round_half_even(value / scale) * scale
    }
}

/// Call one of the whitelisted functions, with the same domain errors Python
/// raises (`ValueError`, `OverflowError`, `ZeroDivisionError`).
fn apply(kind: FnKind, args: &[f64]) -> Result<f64, ()> {
    let first = args[0];
    match kind {
        FnKind::Sinh => Ok(first.sinh()),
        FnKind::Cosh => Ok(first.cosh()),
        FnKind::Tanh => Ok(first.tanh()),
        FnKind::Asinh => Ok(first.asinh()),
        FnKind::Acosh => Ok(first.acosh()),
        FnKind::Atanh => Ok(first.atanh()),
        FnKind::Signum => Ok(first.signum()),
        FnKind::Atan2 => Ok(first.atan2(args[1])),
        FnKind::Abs => Ok(first.abs()),
        FnKind::Sqrt => {
            if first < 0.0 {
                Err(())
            } else {
                Ok(first.sqrt())
            }
        }
        FnKind::Cbrt => Ok(first.cbrt()),
        FnKind::Exp => {
            let value = first.exp();
            if value.is_infinite() && first.is_finite() {
                Err(())
            } else {
                Ok(value)
            }
        }
        FnKind::Ln => {
            positive_for_log(first)?;
            Ok(first.ln())
        }
        FnKind::Log => {
            positive_for_log(first)?;
            if args.len() == 1 {
                return Ok(first.ln());
            }
            let base = args[1];
            positive_for_log(base)?;
            if base == 1.0 {
                return Err(());
            }
            // CPython picks log2/log10 for those bases instead of dividing logs.
            if base == 2.0 {
                return Ok(first.log2());
            }
            if base == 10.0 {
                return Ok(first.log10());
            }
            Ok(first.ln() / base.ln())
        }
        FnKind::Log10 => {
            positive_for_log(first)?;
            Ok(first.log10())
        }
        FnKind::Sin | FnKind::Cos | FnKind::Tan => {
            if first.is_infinite() {
                return Err(());
            }
            Ok(match kind {
                FnKind::Sin => first.sin(),
                FnKind::Cos => first.cos(),
                _ => first.tan(),
            })
        }
        FnKind::Asin | FnKind::Acos => {
            if first < -1.0 || first > 1.0 {
                return Err(());
            }
            Ok(if kind == FnKind::Asin {
                first.asin()
            } else {
                first.acos()
            })
        }
        FnKind::Atan => Ok(first.atan()),
        FnKind::Floor | FnKind::Ceil => {
            if !first.is_finite() {
                return Err(());
            }
            Ok(if kind == FnKind::Floor {
                first.floor()
            } else {
                first.ceil()
            })
        }
        FnKind::Round => {
            if args.len() == 2 {
                let digits = args[1];
                if !digits.is_finite() || digits.fract() != 0.0 {
                    return Err(());
                }
                if !first.is_finite() {
                    return Ok(first);
                }
                Ok(round_digits(first, digits as i32))
            } else {
                if !first.is_finite() {
                    return Err(());
                }
                Ok(round_half_even(first))
            }
        }
        FnKind::Min => {
            let mut best = first;
            for &value in &args[1..] {
                if value < best {
                    best = value;
                }
            }
            Ok(best)
        }
        FnKind::Max => {
            let mut best = first;
            for &value in &args[1..] {
                if value > best {
                    best = value;
                }
            }
            Ok(best)
        }
        FnKind::Hypot => {
            let mut scale = 0.0f64;
            for &value in args {
                scale = scale.max(value.abs());
            }
            if scale == 0.0 {
                return Ok(0.0);
            }
            if scale.is_infinite() {
                return Ok(f64::INFINITY);
            }
            let sum: f64 = args.iter().map(|&value| (value / scale).powi(2)).sum();
            let value = scale * sum.sqrt();
            if value.is_infinite() {
                return Err(());
            }
            Ok(value)
        }
    }
}

// --- parser -------------------------------------------------------------

struct Parser {
    tokens: Vec<Tok>,
    pos: usize,
    degrees: bool,
    graph_x: Option<f64>,
    /// Set only while sampling a 3D surface; `y` stays an unknown name elsewhere.
    graph_y: Option<f64>,
    /// Validate the grammar without evaluating: domain errors (`1/0`, `ln(0)`,
    /// `sqrt(-1)`) are ignored because a graphable function may be undefined at
    /// the sampled point yet perfectly valid over its own domain.
    syntax_only: bool,
}

impl Parser {
    fn new(tokens: Vec<Tok>) -> Self {
        Parser {
            tokens,
            pos: 0,
            degrees: false,
            graph_x: None,
            graph_y: None,
            syntax_only: false,
        }
    }

    fn peek(&self, offset: usize) -> Option<&Tok> {
        self.tokens.get(self.pos + offset)
    }

    fn take(&mut self) -> Result<Tok, ()> {
        let token = self.tokens.get(self.pos).cloned().ok_or(())?;
        self.pos += 1;
        Ok(token)
    }

    fn at(&self, offset: usize, wanted: Op) -> bool {
        matches!(self.peek(offset), Some(Tok::Op(op)) if *op == wanted)
    }

    fn parse(&mut self) -> Result<Node, ()> {
        let node = self.expr()?;
        if self.pos != self.tokens.len() {
            return Err(());
        }
        Ok(node)
    }

    fn expr(&mut self) -> Result<Node, ()> {
        let mut node = self.term()?;
        loop {
            let operator = match self.peek(0).cloned() {
                Some(Tok::Op(op @ (Op::Plus | Op::Minus))) => op,
                _ => return Ok(node),
            };
            self.take()?;
            node = combine(node, operator, self.term()?, self.syntax_only)?;
        }
    }

    fn term(&mut self) -> Result<Node, ()> {
        let mut node = self.unary()?;
        loop {
            match self.peek(0).cloned() {
                Some(Tok::Op(op @ (Op::Star | Op::Slash | Op::FloorDiv | Op::Percent))) => {
                    self.take()?;
                    let right = self.unary()?;
                    if self.graph_x.is_some() && op == Op::Percent {
                        if !self.syntax_only && right.value == 0.0 { return Err(()); }
                        node = Node { value: node.value % right.value, percent: false,
                            text: format!("{} % {}", node.text, right.text) };
                    } else {
                        node = combine(node, op, right, self.syntax_only)?;
                    }
                }
                Some(Tok::Ident(text)) if text == "of" => {
                    self.take()?;
                    node = combine(node, Op::Of, self.unary()?, self.syntax_only)?;
                }
                // Parenthesized factors immediately following a number or a
                // closing parenthesis have the same precedence as `*`.
                Some(Tok::Op(Op::LParen))
                    if matches!(self.tokens.get(self.pos.wrapping_sub(1)),
                        Some(Tok::Num(_)) | Some(Tok::Op(Op::RParen))) =>
                {
                    node = combine(node, Op::Star, self.unary()?, self.syntax_only)?;
                }
                _ => return Ok(node),
            }
        }
    }

    fn unary(&mut self) -> Result<Node, ()> {
        let sign = match self.peek(0).cloned() {
            Some(Tok::Op(Op::Minus)) => Some("-"),
            Some(Tok::Op(Op::Plus)) => Some("+"),
            _ => None,
        };
        if let Some(sign) = sign {
            self.take()?;
            let inner = self.unary()?;
            let value = if sign == "-" { -inner.value } else { inner.value };
            return Ok(Node {
                value,
                percent: inner.percent,
                text: format!("{}{}", sign, inner.text),
            });
        }
        self.power()
    }

    fn power(&mut self) -> Result<Node, ()> {
        let base = self.postfix()?;
        let operator = match self.peek(0).cloned() {
            Some(Tok::Op(op @ (Op::Pow | Op::Caret))) => op,
            _ => return Ok(base),
        };
        self.take()?;
        // Right associative, and the exponent may carry its own sign.
        combine(base, operator, self.unary()?, self.syntax_only)
    }

    fn postfix(&mut self) -> Result<Node, ()> {
        let mut node = self.atom()?;
        loop {
            if self.at(0, Op::Percent) && !node.percent && !starts_operand(self.peek(1)) {
                self.take()?;
                node = Node {
                    value: node.value / 100.0,
                    percent: true,
                    text: format!("{}%", node.text),
                };
            } else if matches!(self.peek(0), Some(Tok::Ident(text)) if text == "deg")
                && self.degrees
            {
                self.take()?;
                node = Node {
                    value: node.value * DEGREE,
                    percent: false,
                    text: format!("{} deg", node.text),
                };
            } else {
                return Ok(node);
            }
        }
    }

    fn atom(&mut self) -> Result<Node, ()> {
        let token = self.peek(0).cloned().ok_or(())?;
        match token {
            Tok::Num(text) => {
                self.take()?;
                let value: f64 = text.replace(',', "").parse().map_err(|_| ())?;
                Ok(Node {
                    value,
                    percent: false,
                    text,
                })
            }
            Tok::Op(Op::LParen) => {
                self.take()?;
                let inner = self.expr()?;
                if !self.at(0, Op::RParen) {
                    return Err(());
                }
                self.take()?;
                Ok(Node {
                    value: inner.value,
                    percent: inner.percent,
                    text: format!("({})", inner.text),
                })
            }
            Tok::Ident(name) => {
                self.take()?;
                if self.at(0, Op::LParen) {
                    return self.call(&name);
                }
                if name == "x" {
                    return self.graph_x.map(|value| Node { value, percent: false, text: name }).ok_or(());
                }
                if name == "y" {
                    return self.graph_y.map(|value| Node { value, percent: false, text: name }).ok_or(());
                }
                match constant(&name) {
                    Some(value) => Ok(Node {
                        value,
                        percent: false,
                        text: name,
                    }),
                    None => Err(()),
                }
            }
            Tok::Op(_) => Err(()),
        }
    }

    fn call(&mut self, name: &str) -> Result<Node, ()> {
        let (kind, low, high) = lookup_function(name).ok_or(())?;
        self.take()?; // "("
        let mut values: Vec<f64> = Vec::new();
        let mut texts: Vec<String> = Vec::new();
        let outer = self.degrees;
        self.degrees = self.degrees || is_trigonometry(name);
        if !self.at(0, Op::RParen) {
            loop {
                let node = self.expr()?;
                values.push(node.value);
                texts.push(node.text);
                if !self.at(0, Op::Comma) {
                    break;
                }
                self.take()?;
            }
        }
        self.degrees = outer;
        if !self.at(0, Op::RParen) {
            return Err(());
        }
        self.take()?;
        if values.len() < low || high.is_some_and(|high| values.len() > high) {
            return Err(());
        }
        let value = if self.syntax_only {
            0.0
        } else if self.graph_x.is_some() && name == "round" && values.len() == 1 {
            values[0].round()
        } else { apply(kind, &values)? };
        Ok(Node {
            value,
            percent: false,
            text: format!("{}({})", name, texts.join(", ")),
        })
    }
}

// --- results ------------------------------------------------------------

fn translate(char: char) -> char {
    match char {
        '٠'..='٩' => std::char::from_digit(char as u32 - 0x0660, 10).unwrap_or(char),
        '×' => '*',
        '÷' => '/',
        '−' | '–' | '—' => '-',
        '٪' => '%',
        '،' => ',',
        other => other,
    }
}

fn normalize(text: &str) -> String {
    let text: String = text.chars().map(translate).collect();
    let text = text.trim();
    let text = text.trim_start_matches('=').trim();
    let text = text.trim_end_matches(|char| char == '=' || char == '?').trim();
    let text = text.trim_end_matches('؟').trim();
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Group the integer part of an already-trimmed decimal in thousands.
fn group_thousands(text: &str) -> String {
    let (sign, rest) = match text.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", text),
    };
    let (integer, fraction) = match rest.split_once('.') {
        Some((integer, fraction)) => (integer, Some(fraction)),
        None => (rest, None),
    };
    let digits: Vec<char> = integer.chars().collect();
    let mut grouped = String::new();
    for (index, digit) in digits.iter().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(*digit);
    }
    match fraction {
        Some(fraction) => format!("{}{}.{}", sign, grouped, fraction),
        None => format!("{}{}", sign, grouped),
    }
}

/// Python's `format(value, ".10g")`: ten significant digits, trailing zeros
/// stripped, scientific notation outside `1e-4 <= |value| < 1e10`.
fn format_general(value: f64) -> String {
    let negative = value.is_sign_negative();
    let scientific = format!("{:e}", value.abs());
    let (mantissa, exponent) = scientific
        .split_once('e')
        .unwrap_or((scientific.as_str(), "0"));
    let mut exponent: i32 = exponent.parse().unwrap_or(0);
    let mantissa: f64 = mantissa.parse().unwrap_or(0.0);

    // Round the mantissa to `GENERAL_PRECISION` significant digits.
    let rendered = format!("{:.*}", GENERAL_PRECISION - 1, mantissa);
    let mut digits: Vec<char> = rendered.chars().filter(|char| char.is_ascii_digit()).collect();
    if digits.len() > GENERAL_PRECISION {
        // Rounding carried into a new leading digit (9.99.. -> 10.0..).
        digits.truncate(GENERAL_PRECISION);
        exponent += 1;
    }
    while digits.len() < GENERAL_PRECISION {
        digits.push('0');
    }

    let mut out = String::new();
    if negative {
        out.push('-');
    }
    if exponent < -4 || exponent >= GENERAL_PRECISION as i32 {
        out.push(digits[0]);
        let fraction: String = digits[1..].iter().collect();
        let fraction = fraction.trim_end_matches('0');
        if !fraction.is_empty() {
            out.push('.');
            out.push_str(fraction);
        }
        out.push('e');
        out.push(if exponent < 0 { '-' } else { '+' });
        out.push_str(&format!("{:02}", exponent.unsigned_abs()));
    } else if exponent >= 0 {
        let integer_len = exponent as usize + 1;
        let mut integer: String = digits.iter().take(integer_len).copied().collect();
        while integer.len() < integer_len {
            integer.push('0');
        }
        out.push_str(&integer);
        if digits.len() > integer_len {
            let fraction: String = digits[integer_len..].iter().collect();
            let fraction = fraction.trim_end_matches('0');
            if !fraction.is_empty() {
                out.push('.');
                out.push_str(&fraction);
            }
        }
    } else {
        let leading = (-exponent - 1) as usize;
        let mut fraction = "0".repeat(leading);
        fraction.extend(digits.iter());
        let fraction = fraction.trim_end_matches('0');
        out.push('0');
        if !fraction.is_empty() {
            out.push('.');
            out.push_str(fraction);
        }
    }
    out
}

fn format_value(value: f64) -> String {
    if value == 0.0 {
        return "0".to_string();
    }
    let magnitude = value.abs();
    if magnitude >= 1e15 || magnitude < 1e-6 {
        return format_general(value);
    }
    let rendered = format!("{:.6}", value);
    let trimmed = rendered.trim_end_matches('0').trim_end_matches('.');
    group_thousands(trimmed)
}

/// Evaluate one arithmetic expression, or `None` when it is not one.
pub fn evaluate(text: &str) -> Option<CalcResult> {
    let cleaned = normalize(text);
    if cleaned.is_empty() {
        return None;
    }
    let tokens = tokenize(&cleaned).ok()?;
    if tokens.is_empty() {
        return None;
    }
    let single_number = tokens.len() == 1 && matches!(tokens[0], Tok::Num(_));
    let node = Parser::new(tokens).parse().ok()?;
    if single_number {
        return None; // a bare number is not worth a row
    }
    let mut value = node.value;
    if value == 0.0 {
        value = 0.0;
    }
    if !value.is_finite() {
        return None;
    }
    let formatted = format_value(value);
    let expr = node.text;
    let line = format!("{} = {}", expr, formatted);
    Some(CalcResult {
        value,
        formatted,
        expr,
        line,
    })
}

#[cfg(test)]
mod tests {
    use super::evaluate;

    fn value_of(text: &str) -> f64 {
        evaluate(text).unwrap_or_else(|| panic!("{text:?} should evaluate")).value
    }

    fn formatted(text: &str) -> String {
        evaluate(text)
            .unwrap_or_else(|| panic!("{text:?} should evaluate"))
            .formatted
    }

    fn rejected(text: &str) {
        assert!(evaluate(text).is_none(), "{text:?} should be rejected");
    }

    #[test]
    fn addition_is_formatted_without_decimals() {
        let result = evaluate("3+3").expect("3+3 evaluates");
        assert_eq!(result.value, 6.0);
        assert_eq!(result.formatted, "6");
        assert_eq!(result.expr, "3 + 3");
        assert_eq!(result.line, "3 + 3 = 6");
    }

    #[test]
    fn power_groups_thousands() {
        assert_eq!(formatted("2^10"), "1,024");
        assert_eq!(formatted("2**10"), "1,024");
        assert_eq!(value_of("2^10"), 1024.0);
    }

    #[test]
    fn adjacent_parentheses_multiply_at_the_same_precedence_as_division() {
        for expression in ["55+6/5*6*(33^2)", "55+6/5*6(33^2)"] {
            assert_eq!(formatted(expression), "7,895.8");
        }
        assert_eq!(value_of("12/3(2+2)"), 16.0);
        assert_eq!(value_of("(2+1)(3+1)"), 12.0);
        assert_eq!(value_of("2*sqrt(9)"), 6.0);
        rejected("report (2024).pdf");
        rejected("file 6(33^2)");
    }

    #[test]
    fn square_root_renders_plainly() {
        assert_eq!(formatted("sqrt(9)"), "3");
        assert_eq!(value_of("sqrt(9)"), 3.0);
    }

    #[test]
    fn percent_of_is_plain_multiplication() {
        assert_eq!(value_of("20% of 50"), 10.0);
        assert_eq!(formatted("20% of 50"), "10");
    }

    #[test]
    fn added_percent_is_relative() {
        assert_eq!(value_of("50+10%"), 55.0);
        assert_eq!(formatted("50+10%"), "55");
    }

    #[test]
    fn subtracted_percent_is_relative() {
        assert_eq!(value_of("50-10%"), 45.0);
        assert_eq!(formatted("50-10%"), "45");
    }

    #[test]
    fn thousands_separators_are_accepted() {
        assert_eq!(value_of("1,000+2"), 1002.0);
        assert_eq!(formatted("1,000+2"), "1,002");
        assert_eq!(evaluate("1,000+2").unwrap().expr, "1,000 + 2");
    }

    #[test]
    fn degree_suffix_only_inside_trigonometry() {
        let result = evaluate("sin(30 deg)").expect("sin(30 deg) evaluates");
        assert!((result.value - 0.5).abs() < 1e-12, "value was {}", result.value);
        assert_eq!(result.formatted, "0.5");
        assert_eq!(result.expr, "sin(30 deg)");
    }

    #[test]
    fn arabic_indic_digits_are_translated() {
        assert_eq!(value_of("٣+٣"), 6.0);
        assert_eq!(formatted("٣+٣"), "6");
        assert_eq!(value_of("٥ × ٤"), 20.0);
    }

    #[test]
    fn unknown_names_and_attributes_are_rejected() {
        rejected("hello");
        rejected("__import__('os')");
        rejected("os.system");
        rejected("'3'");
    }

    #[test]
    fn arithmetic_errors_are_rejected() {
        rejected("1/0");
        rejected("1//0");
        rejected("5 % 0");
        rejected("sqrt(-1)");
        rejected("ln(0)");
        rejected("2^10240");
    }

    #[test]
    fn bare_number_is_not_a_result() {
        rejected("3");
        rejected("3.5");
        rejected("1,000");
    }

    #[test]
    fn unbalanced_input_is_rejected() {
        rejected("(2+3");
        rejected("2+3)");
        rejected("sqrt(4");
        rejected("2 +");
        rejected("sin()");
        rejected("sqrt(4, 5)");
    }

    #[test]
    fn arithmetic_operators_match_python() {
        assert_eq!(value_of("7 // 2"), 3.0);
        assert_eq!(value_of("-7 // 2"), -4.0);
        assert_eq!(value_of("7 % 3"), 1.0);
        assert_eq!(value_of("-7 % 3"), 2.0);
        assert_eq!(value_of("10÷4"), 2.5);
        assert_eq!(value_of("6×7"), 42.0);
        assert_eq!(value_of("2^-3"), 0.125);
        assert_eq!(value_of("pi"), std::f64::consts::PI);
        assert_eq!(formatted("0.1+0.2"), "0.3");
        assert_eq!(formatted("1/3"), "0.333333");
        assert_eq!(formatted("round(1234, -2)"), "1,200");
        assert_eq!(formatted("1000000000000000*10"), "1e+16");
        assert_eq!(formatted("0.0000001*1"), "1e-07");
    }

    #[test]
    fn constants_and_functions_are_whitelisted() {
        assert!((value_of("2*pi") - 2.0 * std::f64::consts::PI).abs() < 1e-12);
        assert!((value_of("tau") - std::f64::consts::TAU).abs() < 1e-12);
        assert_eq!(value_of("max(1, 9, 4)"), 9.0);
        assert_eq!(value_of("round(2.5)"), 2.0);
        assert_eq!(value_of("round(3.5)"), 4.0);
        assert_eq!(value_of("log(8, 2)"), 3.0);
        assert_eq!(value_of("hypot(3, 4)"), 5.0);
    }

    #[test]
    fn leading_and_trailing_markers_are_ignored() {
        assert_eq!(value_of("= 2+2 ="), 4.0);
        assert_eq!(value_of("2+2؟"), 4.0);
    }

    #[test]
    fn empty_input_is_rejected() {
        rejected("");
        rejected("   ");
        rejected("؟");
    }
}

/// A real-valued function sampled over the requested window. The preview can
/// resample its curve; roots remain numerical candidates in the requested window,
/// not a complete symbolic solution.
#[derive(Debug, Clone)]
pub struct GraphResult {
    pub segments: Vec<Vec<(f64, f64)>>,
    pub roots: Vec<f64>,
    pub x_min: f64,
    pub x_max: f64,
    pub y_min: f64,
    pub y_max: f64,
    tokens: Vec<Tok>,
}

const GRAPH_STEPS: usize = 800;

impl GraphResult {
    /// Resample the curve in the current viewport without changing the requested
    /// domain or its numerical root results. Work stays bounded while zooming.
    pub fn segments_in_view(&self, x_min: f64, x_max: f64, y_min: f64, y_max: f64) -> Vec<Vec<(f64, f64)>> {
        if ![x_min, x_max, y_min, y_max].iter().all(|value| value.is_finite())
            || x_min >= x_max || y_min >= y_max { return Vec::new(); }
        let f = |x| graph_value(&self.tokens, x);
        graph_segments(&graph_samples(&f, x_min, x_max), &f, y_min, y_max)
    }
}

fn graph_value(tokens: &[Tok], x: f64) -> f64 {
    let mut parser = Parser::new(tokens.to_vec());
    parser.graph_x = Some(x);
    parser.parse().map(|node| node.value).unwrap_or(f64::NAN)
}

fn graph_samples(f: &impl Fn(f64) -> f64, x_min: f64, x_max: f64) -> Vec<(f64, f64)> {
    let step = (x_max - x_min) / GRAPH_STEPS as f64;
    (0..=GRAPH_STEPS).map(|i| { let x = x_min + i as f64 * step; (x, f(x)) }).collect()
}

/// Clip each sampled edge to the visible y range, retaining its intersection
/// with the plot border. Non-finite values and jumps across poles break paths.
fn graph_segments(samples: &[(f64, f64)], f: &impl Fn(f64) -> f64, y_min: f64, y_max: f64) -> Vec<Vec<(f64, f64)>> {
    let mut segments = Vec::new();
    let mut segment = Vec::new();
    let threshold = (y_max - y_min) * 0.25;
    let clip = |(x0, y0): (f64, f64), (x1, y1): (f64, f64), edge: f64| {
        (x0 + (x1 - x0) * ((edge / 2.0 - y0 / 2.0) / (y1 / 2.0 - y0 / 2.0)), edge)
    };
    for pair in samples.windows(2) {
        let [(px, py), (x, y)] = [pair[0], pair[1]];
        let outside = (py < y_min && y < y_min) || (py > y_max && y > y_max);
        let broken = !py.is_finite() || !y.is_finite() || outside || ((y - py).abs() > threshold && {
            let middle = f((px + x) / 2.0);
            !middle.is_finite() || (middle - (py / 2.0 + y / 2.0)).abs() > threshold
        });
        if broken {
            if !segment.is_empty() { segments.push(std::mem::take(&mut segment)); }
            continue;
        }
        let from = if py < y_min { clip((px, py), (x, y), y_min) }
            else if py > y_max { clip((px, py), (x, y), y_max) } else { (px, py) };
        let to = if y < y_min { clip((px, py), (x, y), y_min) }
            else if y > y_max { clip((px, py), (x, y), y_max) } else { (x, y) };
        if segment.last() != Some(&from) {
            if !segment.is_empty() { segments.push(std::mem::take(&mut segment)); }
            segment.push(from);
        }
        segment.push(to);
    }
    if !segment.is_empty() { segments.push(segment); }
    segments
}

/// True when the text mentions `x` at all: a token, or an equation side that
/// contains the letter. Prose can pass this; [`is_graph_query`] adds the
/// grammar check that keeps it out of the graph lane.
fn mentions_x(text: &str) -> bool {
    let tokens = tokenize(text).unwrap_or_default();
    tokens.iter().any(|t| matches!(t, Tok::Ident(name) if name == "x"))
        || (text.contains('=') && text.chars().any(|c| c == 'x' || c == 'X'))
}

/// The expression to sample, without the optional domain suffix: the right side
/// of `y = expression`, or the difference of the two sides of an equation.
fn expression_after_options(normalized: &str) -> Option<String> {
    match normalized.split_once('=') {
        Some((left, right)) if !right.contains('=') && !left.trim().is_empty() && !right.trim().is_empty() => {
            if left.trim().eq_ignore_ascii_case("y") { Some(right.trim().to_string()) }
            else { Some(format!("({})-({})", left.trim(), right.trim())) }
        }
        Some(_) => None,
        None => Some(normalized.to_string()),
    }
}

fn graph_expression_text(text: &str) -> Option<String> {
    let (normalized, _, _, _) = graph_options(text)?;
    expression_after_options(normalized)
}

/// Recognize a query for the graph lane.
///
/// The expression must mention `x` and parse under the calculator grammar, so
/// only `x`, numbers, constants and the whitelisted functions are accepted:
/// prose that happens to contain an `x` ("what is hunter x hunter") stays a
/// search. Explicit `graph ` input is owned by the caller even when it fails
/// this check, so a typo there still gets the "unable to graph" hint.
pub fn is_graph_query(text: &str) -> bool {
    let text = text.trim().trim_start_matches("graph ").trim();
    if text.len() > 512 || !mentions_x(text) { return false; }
    let Some(expression) = graph_expression_text(text) else { return false; };
    let Ok(tokens) = tokenize_mode(&expression, false) else { return false; };
    let mut parser = Parser::new(tokens);
    parser.graph_x = Some(0.0);
    parser.syntax_only = true;
    parser.parse().is_ok()
}

/// One sampled surface `z = f(x, y)` on a rectangular grid. The z bounds are the
/// 1st and 99th percentiles of the finite samples, so a pole cannot flatten the plot.
#[derive(Debug, Clone)]
pub struct Surface3D {
    pub expression: String,
    pub x_min: f64,
    pub x_max: f64,
    pub y_min: f64,
    pub y_max: f64,
    pub z_min: f64,
    pub z_max: f64,
    pub cols: usize,
    pub rows: usize,
    values: Vec<Option<f64>>,
}

impl Surface3D {
    pub fn value(&self, row: usize, col: usize) -> Option<f64> {
        self.values.get(row * self.cols + col).copied().flatten()
    }
    pub fn x_at(&self, col: usize) -> f64 {
        self.x_min + (self.x_max - self.x_min) * col as f64 / (self.cols - 1) as f64
    }
    pub fn y_at(&self, row: usize) -> f64 {
        self.y_min + (self.y_max - self.y_min) * row as f64 / (self.rows - 1) as f64
    }
}

const SURFACE_COLS: usize = 41;
const SURFACE_ROWS: usize = 41;
const SURFACE_MIN: f64 = -10.0;
const SURFACE_MAX: f64 = 10.0;

/// The validated expression behind a 3D query: the right side of `z = ...`, or a
/// bare expression that mentions `y`. Other equations stay in the 2D lane.
pub fn surface_expression(text: &str) -> Option<String> {
    let normalized: String = text.chars().map(translate).collect();
    let trimmed = normalized.trim();
    let trimmed = trimmed.strip_prefix("graph ").unwrap_or(trimmed).trim();
    let expression = match trimmed.split_once('=') {
        Some((left, right)) if !right.contains('=') && left.trim().eq_ignore_ascii_case("z") => right.trim(),
        Some(_) => return None,
        None => {
            let tokens = tokenize_mode(trimmed, false).ok()?;
            if !tokens.iter().any(|token| matches!(token, Tok::Ident(name) if name == "y")) {
                return None;
            }
            trimmed
        }
    };
    if expression.is_empty() || expression.len() > 512 {
        return None;
    }
    let tokens = tokenize_mode(expression, false).ok()?;
    let mut parser = Parser::new(tokens);
    parser.graph_x = Some(0.0);
    parser.graph_y = Some(0.0);
    parser.syntax_only = true;
    parser.parse().ok()?;
    Some(expression.to_string())
}

/// Sample `z = f(x, y)` over the fixed surface domain for the 3D preview.
pub fn surface(text: &str) -> Option<Surface3D> {
    let expression = surface_expression(text)?;
    let tokens = tokenize_mode(&expression, false).ok()?;
    let mut values = Vec::with_capacity(SURFACE_COLS * SURFACE_ROWS);
    for row in 0..SURFACE_ROWS {
        let y = SURFACE_MIN + (SURFACE_MAX - SURFACE_MIN) * row as f64 / (SURFACE_ROWS - 1) as f64;
        for col in 0..SURFACE_COLS {
            let x = SURFACE_MIN + (SURFACE_MAX - SURFACE_MIN) * col as f64 / (SURFACE_COLS - 1) as f64;
            let mut parser = Parser::new(tokens.clone());
            parser.graph_x = Some(x);
            parser.graph_y = Some(y);
            values.push(parser.parse().ok().map(|node| node.value).filter(|value| value.is_finite()));
        }
    }
    let mut finite: Vec<f64> = values.iter().flatten().copied().collect();
    if finite.is_empty() {
        return None;
    }
    finite.sort_by(f64::total_cmp);
    let pick = |fraction: f64| finite[((finite.len() - 1) as f64 * fraction).round() as usize];
    let (mut z_min, mut z_max) = (pick(0.01), pick(0.99));
    if z_max - z_min < 1e-9 {
        let middle = (z_min + z_max) / 2.0;
        z_min = middle - 1.0;
        z_max = middle + 1.0;
    }
    Some(Surface3D {
        expression,
        x_min: SURFACE_MIN,
        x_max: SURFACE_MAX,
        y_min: SURFACE_MIN,
        y_max: SURFACE_MAX,
        z_min,
        z_max,
        cols: SURFACE_COLS,
        rows: SURFACE_ROWS,
        values,
    })
}

/// Parse an optional explicit x domain; reject malformed or excessively wide ranges.
fn graph_domain(text: &str) -> Option<(&str, f64, f64)> {
    let Some((expression, domain)) = text.rsplit_once(" from ") else { return Some((text, -10.0, 10.0)) };
    let (left, right) = domain.split_once(" to ")?;
    let left: f64 = left.trim().parse().ok()?;
    let right: f64 = right.trim().parse().ok()?;
    if expression.trim().is_empty() || !left.is_finite() || !right.is_finite()
        || left < -1_000_000.0 || right > 1_000_000.0 || right - left < 0.000001 { return None; }
    Some((expression.trim(), left, right))
}
#[derive(Clone, Copy)]
enum YRange { Fixed(f64, f64), Auto }
fn graph_options(text: &str) -> Option<(&str, f64, f64, YRange)> {
    let (expression, y) = match text.rsplit_once(" y ") {
        None => (text, YRange::Fixed(-10.0, 10.0)),
        Some((expression, "auto")) => (expression, YRange::Auto),
        Some((expression, range)) => {
            let (low, high) = range.split_once(" to ")?;
            let (low, high): (f64, f64) = (low.trim().parse().ok()?, high.trim().parse().ok()?);
            if !low.is_finite() || !high.is_finite() || low < -1_000_000.0 || high > 1_000_000.0 || high - low < 0.000001 { return None; }
            (expression, YRange::Fixed(low, high))
        }
    };
    let (expression, left, right) = graph_domain(expression)?;
    Some((expression, left, right, y))
}

/// Expression without an optional domain suffix, for the preview label.
pub fn graph_expression(text: &str) -> &str {
    let text = text.trim().strip_prefix("graph ").unwrap_or(text.trim()).trim();
    graph_options(text).map(|(expression, _, _, _)| expression).unwrap_or(text)
}

// Bounded golden-section minimization of |f| within three sampled points. This
// supplements bracketing for roots that touch zero without changing sign.
fn touching_root(f: &impl Fn(f64) -> f64, mut left: f64, mut right: f64, scale: f64) -> Option<f64> {
    const RATIO: f64 = 0.6180339887498949;
    let mut a = right - RATIO * (right - left);
    let mut b = left + RATIO * (right - left);
    let mut fa = f(a).abs();
    let mut fb = f(b).abs();
    for _ in 0..100 {
        if !fa.is_finite() || !fb.is_finite() { return None; }
        if fa < fb {
            right = b; b = a; fb = fa;
            a = right - RATIO * (right - left); fa = f(a).abs();
        } else {
            left = a; a = b; fa = fb;
            b = left + RATIO * (right - left); fb = f(b).abs();
        }
    }
    let (x, residual) = if fa < fb { (a, fa) } else { (b, fb) };
    // Compare to the neighboring samples, rather than accepting an arbitrary
    // small absolute value: a shallow positive minimum is not itself a root.
    (residual.is_finite() && residual <= scale * 1e-14).then_some(x)
}

/// Parse with the calculator's bounded grammar; Brent's method refines sign-changing roots.
/// A bounded minimum search also estimates some touching roots; finite sampling can miss roots.
pub fn graph(text: &str) -> Option<GraphResult> {
    let normalized: String = text.chars().map(translate).collect();
    let normalized = normalized.trim().strip_prefix("graph ").unwrap_or(normalized.trim()).trim();
    if !mentions_x(normalized) || normalized.len() > 512 { return None; }
    let (normalized, x_min, x_max, y_range) = graph_options(normalized)?;
    let expression = expression_after_options(normalized)?;
    let tokens = tokenize_mode(&expression, false).ok()?;
    let f = |x| graph_value(&tokens, x);
    let step = (x_max - x_min) / GRAPH_STEPS as f64;
    let samples = graph_samples(&f, x_min, x_max);
    let (y_min, y_max) = match y_range {
        YRange::Fixed(low, high) => (low, high),
        YRange::Auto => {
            let mut values = samples.iter().filter_map(|(_, y)| y.is_finite().then_some(y.clamp(-1_000_000.0, 1_000_000.0)));
            let first = values.next()?;
            let (low, high) = values.fold((first, first), |(low, high), y| (low.min(y), high.max(y)));
            let padding = ((high - low) * 0.05).max(0.5);
            ((low - padding).max(-1_000_000.0), (high + padding).min(1_000_000.0))
        }
    };
    let segments = graph_segments(&samples, &f, y_min, y_max);
    let mut roots = Vec::new();
    let mut previous: Option<(f64, f64)> = None;
    let mut before_previous: Option<(f64, f64)> = None;
    let mut any_finite = false;
    for (x, y) in samples {
        if y.is_finite() {
            any_finite = true;
            if y == 0.0 { roots.push(x); }
            if let (Some((lx, ly)), Some((_, my))) = (before_previous, previous) {
                if my.abs() < ly.abs() && my.abs() < y.abs() {
                    if let Some(root) = touching_root(&f, lx, x, ly.abs().min(y.abs())) { roots.push(root); }
                }
            }
            if let Some((px, py)) = previous {
                if py.signum() != y.signum() && py != 0.0 && y != 0.0 {
                    let mut convergence = roots::SimpleConvergency { eps: 1e-12, max_iter: 100 };
                    if let Ok(root) = roots::find_root_brent(px, x, &f, &mut convergence) {
                        // A sign change across a pole is not a root.
                        let residual = f(root);
                        if residual.is_finite() && residual.abs() < 1e-7 { roots.push(root); }
                    }
                }
            }
            before_previous = previous;
            previous = Some((x, y));
        } else {
            previous = None;
            before_previous = None;
        }
    }
    if !any_finite { return None; }
    roots.sort_by(f64::total_cmp);
    roots.dedup_by(|a, b| (*a - *b).abs() < 1e-6_f64.min(step / 10.0));
    Some(GraphResult { segments, roots, x_min, x_max, y_min, y_max, tokens })
}

/// Display a numerical root with the same formatting as calculator answers.
pub fn format_root(value: f64) -> String { format_value(value) }

#[cfg(test)]
mod graph_tests {
    use super::*;

    #[test]
    fn solves_and_samples_equation() {
        let result = graph("x^2 - 4 = 0").unwrap();
        assert_eq!(result.roots.len(), 2);
        assert!((result.roots[0] + 2.0).abs() < 1e-7);
        assert!((result.roots[1] - 2.0).abs() < 1e-7);
        assert!(!result.segments.is_empty());
    }

    #[test]
    fn viewport_resampling_extends_both_axes_and_preserves_roots() {
        let parabola = graph("x^2 - 4 = 0").unwrap();
        let roots = parabola.roots.clone();
        let expanded = parabola.segments_in_view(-20.0, 20.0, -20.0, 20.0);
        assert_eq!(expanded.len(), 1);
        assert_eq!(expanded[0].first().unwrap().1, 20.0);
        assert_eq!(expanded[0].last().unwrap().1, 20.0);
        for x in [-4.0, 4.0] {
            assert!(expanded[0].iter().any(|&(px, py)| (px - x).abs() < 1e-9 && (py - 12.0).abs() < 1e-9));
        }
        assert_eq!(parabola.roots, roots);
        assert_eq!((parabola.x_min, parabola.x_max, parabola.y_min, parabola.y_max), (-10.0, 10.0, -10.0, 10.0));

        let sine = graph("sin(x)").unwrap();
        let panned = sine.segments_in_view(5.0, 25.0, -2.0, 2.0);
        assert_eq!(panned.len(), 1);
        assert_eq!(panned[0].len(), GRAPH_STEPS + 1);
        assert_eq!(panned[0].first().unwrap().0, 5.0);
        assert_eq!(panned[0].last().unwrap().0, 25.0);
        assert!(panned[0].iter().all(|&(x, y)| (y - x.sin()).abs() < 1e-12));
        let close = sine.segments_in_view(12.0, 12.1, -2.0, 2.0);
        assert_eq!(close[0].len(), GRAPH_STEPS + 1);
    }

    #[test]
    fn viewport_clipping_keeps_steep_lines_and_breaks_at_poles() {
        let line = graph("1000*x").unwrap();
        let visible = line.segments_in_view(-20.0, 20.0, -20.0, 20.0);
        assert_eq!(visible.len(), 1);
        let &(x, y) = visible[0].first().unwrap();
        assert!((x + 0.02).abs() < 1e-12 && y == -20.0);
        let &(x, y) = visible[0].last().unwrap();
        assert!((x - 0.02).abs() < 1e-12 && y == 20.0);
        for expression in ["1/(x-0.013)", "1/x", "tan(x)"] {
            let pole = graph(expression).unwrap();
            let segments = pole.segments_in_view(-20.0, 20.0, -20.0, 20.0);
            assert!(segments.len() >= 2, "{expression}");
            for edge in segments.iter().flat_map(|segment| segment.windows(2)) {
                assert!(!(edge[0].1 < -10.0 && edge[1].1 > 10.0)
                    && !(edge[0].1 > 10.0 && edge[1].1 < -10.0), "{expression}: bridged a pole");
            }
        }
        let sqrt = graph("sqrt(x)").unwrap().segments_in_view(-20.0, 20.0, -20.0, 20.0);
        assert!(sqrt.iter().flatten().all(|&(x, y)| x >= 0.0 && y.is_finite()));
        assert!(line.segments_in_view(f64::NAN, 1.0, -1.0, 1.0).is_empty());
        assert!(line.segments_in_view(1.0, -1.0, -1.0, 1.0).is_empty());
    }

    #[test]
    fn custom_domain_recomputes_roots_and_samples() {
        let default = graph("x^2 - 400 = 0").unwrap();
        assert!(default.roots.is_empty());
        let expanded = graph("graph x^2 - 400 = 0 from -25 to 25").unwrap();
        assert_eq!((expanded.x_min, expanded.x_max), (-25.0, 25.0));
        assert_eq!(expanded.roots.len(), 2);
        assert!((expanded.roots[0] + 20.0).abs() < 1e-7 && (expanded.roots[1] - 20.0).abs() < 1e-7);
        assert_eq!(graph_expression("graph x^2 - 400 = 0 from -25 to 25"), "x^2 - 400 = 0");
        let positive = graph("x^2 - 400 = 0 from 0 to 25").unwrap();
        assert_eq!(positive.roots.len(), 1);
        assert!((positive.roots[0] - 20.0).abs() < 1e-7);
        assert!(graph("1/(x-20.013) from 15 to 25").unwrap().roots.is_empty());
    }
    #[test]
    fn y_range_and_autoscale_change_plot_not_roots() {
        let fixed = graph("graph x^2 - 4 = 0 from -5 to 5 y -2 to 30").unwrap();
        assert_eq!((fixed.x_min, fixed.x_max, fixed.y_min, fixed.y_max), (-5.0, 5.0, -2.0, 30.0));
        assert_eq!(fixed.roots.len(), 2);
        let auto = graph("graph x^2 - 4 = 0 from -5 to 5 y auto").unwrap();
        assert_eq!(auto.roots, fixed.roots);
        assert!(auto.y_min < -4.0 && auto.y_max > 21.0);
        assert_eq!(graph_expression("graph x^2 - 4 = 0 from -5 to 5 y auto"), "x^2 - 4 = 0");
        let constant = graph("0*x + 2 y auto").unwrap();
        assert!(constant.y_min < 2.0 && constant.y_max > 2.0);
        let pole = graph("1/(x-0.013) y auto").unwrap();
        assert!(pole.roots.is_empty());
        assert!(pole.y_min >= -1_000_000.0 && pole.y_max <= 1_000_000.0);
    }
    #[test]
    fn invalid_y_ranges_are_rejected() {
        for text in ["x y 0 to 0", "x y 2 to -2", "x y nan to 2", "x y -1000001 to 2", "x y 0 to 1000001", "x y 0 to 0.0000001", "x y auto extra"] { assert!(graph(text).is_none(), "{text}"); }
    }

    #[test]
    fn invalid_custom_domains_are_rejected() {
        for text in ["x from 1 to 1", "x from 2 to -2", "x from NaN to 2", "x from -inf to 2", "x from -1000001 to 1", "x from 0 to 1000001", "x from 0 to 0.0000001", "x from 1 to 2 extra"] {
            assert!(graph(text).is_none(), "{text}");
        }
    }

    #[test]
    fn supports_functions_and_two_sides() {
        let result = graph("sin(x) = 0.5").unwrap();
        assert!(result.roots.iter().any(|x| (*x - std::f64::consts::PI / 6.0).abs() < 1e-7));
        assert!(graph("y = sqrt(x)").is_some());
    }

    #[test]
    fn finds_touching_roots_without_accepting_positive_minima() {
        let result = graph("(x-0.013)^2 = 0").unwrap();
        assert_eq!(result.roots.len(), 1);
        assert!((result.roots[0] - 0.013).abs() < 1e-7);
        for expression in ["(x-0.013)^2 + 0.0000000001", "1/(x-0.013)^2"] {
            assert!(graph(expression).unwrap().roots.is_empty(), "{expression}");
        }
    }

    #[test]
    fn graph_parser_matches_recorded_meval_results() {
        // Reference values recorded with meval 0.2.0 at x = 2.5 before removal.
        for (expression, expected) in [
            ("sin(x)", 0.5984721441039565), ("ln(x)", 0.9162907318741551),
            ("x^2", 6.25), ("-x^2", -6.25), ("2^x^2", 76.10925536017415),
            ("sinh(x)", 6.0502044810397875), ("atan2(x,2)", 0.8960553845713439),
            ("round(x)", 3.0), ("x%2", 0.5), ("1e-3*x", 0.0025),
        ] {
            let mut parser = Parser::new(tokenize_mode(expression, false).unwrap());
            parser.graph_x = Some(2.5);
            let actual = parser.parse().unwrap().value;
            assert!((actual - expected).abs() < 1e-12, "{expression}: {actual} != {expected}");
        }
        let mut remainder = Parser::new(tokenize_mode("x%2", false).unwrap());
        remainder.graph_x = Some(-2.5);
        assert_eq!(remainder.parse().unwrap().value, -0.5);
        assert!(graph("x + unknown").is_none());
        assert!(graph("sin(x, 2)").is_none());
        assert!(graph("sqrt(-1-x^2)").is_none());
        assert!(graph("1/(x-0.013)").unwrap().roots.is_empty());
    }

    #[test]
    fn graph_input_is_bounded_and_unknown_variables_fail() {
        assert!(graph("x + y").is_none());
        assert!(graph("unknown(x)").is_none());
        let nested = format!("{}x{}", "(".repeat(200), ")".repeat(200));
        assert!(graph(&nested).is_some());
        let too_long = format!("{}x{}", "(".repeat(256), ")".repeat(256));
        assert!(graph(&too_long).is_none());
    }

    #[test]
    fn prose_with_an_x_is_not_a_graph_query() {
        for text in ["what is hunter x hunter", "hunter x hunter", "what is x", "x men",
                     "report x 2024", "explain x axis", "x from the movie"] {
            assert!(!is_graph_query(text), "{text}");
            assert!(graph(text).is_none(), "{text}");
        }
        assert!(!is_graph_query("x + unknown"));
        assert!(!is_graph_query("unknown(x)"));
        assert!(!is_graph_query("x = = 2"));
    }

    #[test]
    fn syntax_validation_ignores_the_domain_at_the_sampled_point() {
        for text in ["ln(x)", "sqrt(x - 1)", "1/(x - 1)", "log(x, 10)", "asin(x)"] {
            assert!(is_graph_query(text), "{text}");
        }
        assert!(is_graph_query("x^2 - 400 = 0 from -25 to 25"));
        assert!(is_graph_query("x^2 - 4 = 0 from -5 to 5 y auto"));
    }

    #[test]
    fn rejects_invalid_and_does_not_treat_poles_as_roots() {
        assert!(graph("x + unknown").is_none());
        assert!(graph("x = = 2").is_none());
        let graph = graph("1/(x-0.013)").unwrap();
        assert!(graph.roots.is_empty());
        assert!(graph.segments.len() >= 2);
        assert!(!is_graph_query("text"));
    }
}

#[cfg(test)]
mod surface_tests {
    use super::*;

    #[test]
    fn samples_z_as_a_function_of_x_and_y() {
        let surface = surface("z = x^2 + y^2").expect("a paraboloid");
        assert_eq!(surface.expression, "x^2 + y^2");
        let (last_row, last_col) = (surface.rows - 1, surface.cols - 1);
        assert!((surface.value(last_row, last_col).unwrap() - 200.0).abs() < 1e-9);
        assert!((surface.value(last_row, 0).unwrap() - 200.0).abs() < 1e-9);
        assert!(surface.value(surface.rows / 2, surface.cols / 2).unwrap().abs() < 1e-9);
        assert!((surface.x_at(0) + 10.0).abs() < 1e-9 && (surface.x_at(last_col) - 10.0).abs() < 1e-9);
        assert!((surface.y_at(0) + 10.0).abs() < 1e-9 && (surface.y_at(last_row) - 10.0).abs() < 1e-9);
    }

    #[test]
    fn accepts_bare_and_z_queries_but_not_other_equations() {
        assert_eq!(surface_expression("graph z = sin(x)*cos(y)").as_deref(), Some("sin(x)*cos(y)"));
        assert!(surface("sin(x)*cos(y)").is_some());
        assert!(surface("z = sin(y)").is_some());
        let constant = surface("z = 2").expect("a constant plane");
        assert!(constant.z_min < 2.0 && constant.z_max > 2.0);
        assert!(surface("sin(x)").is_none(), "no y: a 2D curve");
        assert!(surface("y = sin(x)").is_none(), "y on the left is a 2D curve");
        assert!(surface("x^2 + y^2 = 4").is_none(), "implicit equations are not sampled");
        assert!(surface("z = unknown(x, y)").is_none());
        assert!(surface("what is hunter x hunter").is_none());
        assert!(surface("what is y").is_none());
    }

    #[test]
    fn the_2d_lane_still_rejects_y() {
        assert!(!is_graph_query("sin(x)*cos(y)"));
        assert!(!is_graph_query("z = sin(x)"));
        assert!(is_graph_query("sin(x)"));
    }
}
