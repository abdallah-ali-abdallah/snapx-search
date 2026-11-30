//! Display-only formatting for calculator input. The result is plain text, never markup.

fn superscript(c: char) -> Option<char> {
    Some(match c {
        '0' => '⁰', '1' => '¹', '2' => '²', '3' => '³', '4' => '⁴',
        '5' => '⁵', '6' => '⁶', '7' => '⁷', '8' => '⁸', '9' => '⁹',
        '+' => '⁺', '-' => '⁻', _ => return None,
    })
}

/// Format common notation without interpreting or evaluating the input.
pub fn format(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    render(&chars)
}

fn render(chars: &[char]) -> String {
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        // Recognize a whole function name and a balanced argument.
        if chars[i..].starts_with(&['s', 'q', 'r', 't', '('])
            && (i == 0 || !chars[i - 1].is_alphanumeric() && chars[i - 1] != '_') {
            let mut depth = 1;
            let mut end = i + 5;
            while end < chars.len() && depth > 0 {
                match chars[end] { '(' => depth += 1, ')' => depth -= 1, _ => {} }
                end += 1;
            }
            if depth == 0 {
                let argument = render(&chars[i + 5..end - 1]);
                // Parentheses make the extent of the radical unambiguous for expressions.
                if argument.chars().all(|c| c.is_alphanumeric() || c == '.') {
                    out.push_str(&format!("(√{argument})"));
                } else {
                    out.push_str(&format!("√({argument})"));
                }
                i = end;
                continue;
            }
        }
        if chars[i] == '^' || (chars[i] == '*' && chars.get(i + 1) == Some(&'*')) {
            let start = i + if chars[i] == '^' { 1 } else { 2 };
            let mut end = start;
            if chars.get(end).is_some_and(|c| *c == '+' || *c == '-') { end += 1; }
            let digit_start = end;
            while chars.get(end).is_some_and(|c| c.is_ascii_digit()) { end += 1; }
            // Decimal and identifier exponents stay literal, avoiding a misleading partial exponent.
            if end > digit_start && !chars.get(end).is_some_and(|c| c.is_alphanumeric() || *c == '.' || *c == '_') {
                out.extend(chars[start..end].iter().filter_map(|&c| superscript(c)));
                i = end;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::format;
    #[test]
    fn displays_radicals_and_integer_powers() {
        assert_eq!(format("sqrt(16)^2 = 16"), "(√16)² = 16");
        assert_eq!(format("x^2 - 4 = 0"), "x² - 4 = 0");
        assert_eq!(format("2**-10"), "2⁻¹⁰");
        assert_eq!(format("sqrt(x+1)"), "√(x+1)");
    }
    #[test]
    fn preserves_unsupported_syntax_and_markup_as_text() {
        assert_eq!(format("<b>x</b>^0.5"), "<b>x</b>^0.5");
        assert_eq!(format("sqrt(1"), "sqrt(1");
        assert_eq!(format("mysqrt(4)"), "mysqrt(4)");
    }
}
