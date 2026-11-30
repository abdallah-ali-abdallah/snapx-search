//! Exact integer base conversions, independent of floating point.

/// `base <integer> to bin|oct|dec|hex`. Inputs use decimal or 0b/0o/0x prefixes.
pub fn convert(query: &str) -> Option<String> {
    let words: Vec<_> = query.split_whitespace().collect();
    let [command, number, separator, target] = words.as_slice() else { return None };
    if !command.eq_ignore_ascii_case("base") || !separator.eq_ignore_ascii_case("to") { return None; }
    let (negative, unsigned) = match number.strip_prefix('-') { Some(rest) => (true, rest), None => (false, number.strip_prefix('+').unwrap_or(number)) };
    let (radix, digits) = if unsigned.starts_with("0x") || unsigned.starts_with("0X") { (16, &unsigned[2..]) }
        else if unsigned.starts_with("0b") || unsigned.starts_with("0B") { (2, &unsigned[2..]) }
        else if unsigned.starts_with("0o") || unsigned.starts_with("0O") { (8, &unsigned[2..]) }
        else { (10, unsigned) };
    if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_hexdigit() && c.to_digit(radix).is_some()) { return None; }
    let signed = if negative { format!("-{digits}") } else { digits.to_string() };
    let value = i128::from_str_radix(&signed, radix).ok()?;
    let magnitude = value.unsigned_abs();
    let sign = if value < 0 { "-" } else { "" };
    match target.to_ascii_lowercase().as_str() {
        "bin" | "binary" => Some(format!("{sign}0b{magnitude:b}")),
        "oct" | "octal" => Some(format!("{sign}0o{magnitude:o}")),
        "dec" | "decimal" => Some(value.to_string()),
        "hex" | "hexadecimal" => Some(format!("{sign}0x{magnitude:x}")),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn converts_exact_values_and_signed_boundaries() {
        for (input, expected) in [
            ("base 255 to hex", "0xff"), ("base 0Xff to binary", "0b11111111"),
            ("base -0b100000 to oct", "-0o40"), ("base 0o377 to decimal", "255"),
            ("base -0x80000000000000000000000000000000 to dec", "-170141183460469231731687303715884105728"),
            ("base 170141183460469231731687303715884105727 to hex", "0x7fffffffffffffffffffffffffffffff"),
        ] { assert_eq!(convert(input).as_deref(), Some(expected), "{input}"); }
    }
    #[test]
    fn rejects_invalid_digits_out_of_range_and_ambiguous_syntax() {
        for input in ["base 0b102 to dec", "base 0x to dec", "base 128 to xyz", "base 1.5 to hex", "base 0x100000000000000000000000000000000 to dec", "base -0x80000000000000000000000000000001 to dec", "255 to hex", "base 5 to hex extra"] {
            assert!(convert(input).is_none(), "{input}");
        }
    }
}
