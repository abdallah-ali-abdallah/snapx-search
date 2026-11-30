//! Launcher conversions: units, temperature and currency.
//!
//! Ported from the omarchy `local.snapx-search` plugin's `units.py`. The parser
//! is deliberately forgiving: it accepts `to`/`in`/`into`/`->`/`→`/`=`, the
//! Arabic `إلى`/`الى`/`الي`, Arabic-Indic digits, a leading
//! `convert`/`what is`/`how much is`/`كم`/`حوّل`/`حول` and a trailing `?`.
//!
//! `rates` is a table of currency code to units per USD (`USD = 1`); the caller
//! supplies it. Nothing here touches the network, fetches or caches rates.

use std::collections::HashMap;
use std::sync::LazyLock;

use regex::Regex;

#[derive(Debug, Clone)]
pub struct Conversion {
    pub value: f64,
    pub formatted: String,
    pub line: String,
    pub from: String,
    pub to: String,
    /// `"exact"` for units and temperature, `"standard factor"` for pressure, `"exchange rate"` for currency.
    /// Empty when `needs_rates` is set, since nothing was converted.
    pub source: String,
    /// When the currency rates behind this answer were fetched, as the caller's
    /// rate cache describes it. `rates` is a bare code-to-rate table and carries
    /// no timestamp, so this is always empty; the caller may fill it in.
    pub updated: String,
    /// The query is a currency conversion and `rates` is empty. `value`,
    /// `formatted`, `line` and `source` are then empty (value `0.0`).
    pub needs_rates: bool,
}

/// Currency aliases, including Arabic names and symbols, to ISO code.
const CURRENCY: &[(&str, &str)] = &[
    ("usd", "USD"),
    ("dollar", "USD"),
    ("dollars", "USD"),
    ("us dollar", "USD"),
    ("us dollars", "USD"),
    ("us$", "USD"),
    ("$", "USD"),
    ("دولار", "USD"),
    ("egp", "EGP"),
    ("egyptian pound", "EGP"),
    ("egyptian pounds", "EGP"),
    ("جنيه", "EGP"),
    ("جنيه مصري", "EGP"),
    ("ج.م", "EGP"),
    ("eur", "EUR"),
    ("euro", "EUR"),
    ("euros", "EUR"),
    ("€", "EUR"),
    ("يورو", "EUR"),
    ("gbp", "GBP"),
    ("british pound", "GBP"),
    ("£", "GBP"),
    ("sterling", "GBP"),
    ("sar", "SAR"),
    ("saudi riyal", "SAR"),
    ("saudi riyals", "SAR"),
    ("ريال", "SAR"),
    ("ريال سعودي", "SAR"),
    ("aed", "AED"),
    ("dirham", "AED"),
    ("dirhams", "AED"),
    ("uae dirham", "AED"),
    ("درهم", "AED"),
    ("kwd", "KWD"),
    ("qar", "QAR"),
    ("omr", "OMR"),
    ("bhd", "BHD"),
    ("jod", "JOD"),
    ("cny", "CNY"),
    ("yuan", "CNY"),
    ("jpy", "JPY"),
    ("yen", "JPY"),
    ("inr", "INR"),
    ("rupee", "INR"),
    ("cad", "CAD"),
    ("aud", "AUD"),
    ("chf", "CHF"),
    ("try", "TRY"),
    ("rub", "RUB"),
];

/// Temperature aliases to `C`/`F`/`K`.
const TEMPERATURE: &[(&str, &str)] = &[
    ("c", "C"),
    ("celsius", "C"),
    ("centigrade", "C"),
    ("°c", "C"),
    ("f", "F"),
    ("fahrenheit", "F"),
    ("°f", "F"),
    ("k", "K"),
    ("kelvin", "K"),
];

/// `(dimension, alias, factor to the dimension's base unit)`.
const UNITS: &[(&str, &str, f64)] = &[
    // length (base: metre)
    ("length", "m", 1.0),
    ("length", "meter", 1.0),
    ("length", "meters", 1.0),
    ("length", "metre", 1.0),
    ("length", "metres", 1.0),
    ("length", "km", 1000.0),
    ("length", "kilometer", 1000.0),
    ("length", "kilometers", 1000.0),
    ("length", "kilometre", 1000.0),
    ("length", "cm", 0.01),
    ("length", "centimeter", 0.01),
    ("length", "centimeters", 0.01),
    ("length", "mm", 0.001),
    ("length", "millimeter", 0.001),
    ("length", "millimeters", 0.001),
    ("length", "mi", 1609.344),
    ("length", "mile", 1609.344),
    ("length", "miles", 1609.344),
    ("length", "ft", 0.3048),
    ("length", "foot", 0.3048),
    ("length", "feet", 0.3048),
    ("length", "in", 0.0254),
    ("length", "inch", 0.0254),
    ("length", "inches", 0.0254),
    ("length", "yd", 0.9144),
    ("length", "yard", 0.9144),
    ("length", "yards", 0.9144),
    ("length", "nmi", 1852.0),
    ("length", "nautical mile", 1852.0),
    ("length", "nautical miles", 1852.0),
    // mass (base: kilogram)
    ("mass", "kg", 1.0),
    ("mass", "kilogram", 1.0),
    ("mass", "kilograms", 1.0),
    ("mass", "kilo", 1.0),
    ("mass", "g", 0.001),
    ("mass", "gram", 0.001),
    ("mass", "grams", 0.001),
    ("mass", "mg", 1e-6),
    ("mass", "milligram", 1e-6),
    ("mass", "milligrams", 1e-6),
    ("mass", "lb", 0.453_592_37),
    ("mass", "lbs", 0.453_592_37),
    ("mass", "pound", 0.453_592_37),
    ("mass", "pounds", 0.453_592_37),
    ("mass", "oz", 0.028_349_523_125),
    ("mass", "ounce", 0.028_349_523_125),
    ("mass", "ounces", 0.028_349_523_125),
    ("mass", "t", 1000.0),
    ("mass", "ton", 1000.0),
    ("mass", "tons", 1000.0),
    ("mass", "tonne", 1000.0),
    ("mass", "tonnes", 1000.0),
    ("mass", "stone", 6.350_293_18),
    ("mass", "st", 6.350_293_18),
    // data (base: byte)
    ("data", "b", 1.0),
    ("data", "bit", 0.125),
    ("data", "bits", 0.125),
    ("data", "kilobit", 125.0),
    ("data", "kilobits", 125.0),
    ("data", "kbit", 125.0),
    ("data", "megabit", 125_000.0),
    ("data", "megabits", 125_000.0),
    ("data", "mbit", 125_000.0),
    ("data", "gigabit", 125_000_000.0),
    ("data", "gigabits", 125_000_000.0),
    ("data", "gbit", 125_000_000.0),
    ("data", "byte", 1.0),
    ("data", "bytes", 1.0),
    ("data", "kb", 1e3),
    ("data", "mb", 1e6),
    ("data", "gb", 1e9),
    ("data", "tb", 1e12),
    ("data", "pb", 1e15),
    ("data", "kib", 1024.0),
    ("data", "mib", 1_048_576.0),
    ("data", "gib", 1_073_741_824.0),
    ("data", "tib", 1_099_511_627_776.0),
    // time (base: second)
    ("time", "s", 1.0),
    ("time", "millisecond", 0.001),
    ("time", "milliseconds", 0.001),
    ("time", "msec", 0.001),
    ("time", "microsecond", 0.000_001),
    ("time", "microseconds", 0.000_001),
    ("time", "usec", 0.000_001),
    ("time", "nanosecond", 0.000_000_001),
    ("time", "nanoseconds", 0.000_000_001),
    ("time", "nsec", 0.000_000_001),
    ("time", "sec", 1.0),
    ("time", "secs", 1.0),
    ("time", "second", 1.0),
    ("time", "seconds", 1.0),
    ("time", "min", 60.0),
    ("time", "mins", 60.0),
    ("time", "minute", 60.0),
    ("time", "minutes", 60.0),
    ("time", "h", 3600.0),
    ("time", "hr", 3600.0),
    ("time", "hour", 3600.0),
    ("time", "hours", 3600.0),
    ("time", "day", 86_400.0),
    ("time", "days", 86_400.0),
    ("time", "week", 604_800.0),
    ("time", "weeks", 604_800.0),
    // volume (base: litre)
    ("volume", "l", 1.0),
    ("volume", "liter", 1.0),
    ("volume", "liters", 1.0),
    ("volume", "litre", 1.0),
    ("volume", "litres", 1.0),
    ("volume", "ml", 0.001),
    ("volume", "milliliter", 0.001),
    ("volume", "milliliters", 0.001),
    ("volume", "gal", 3.785_411_784),
    ("volume", "gallon", 3.785_411_784),
    ("volume", "gallons", 3.785_411_784),
    ("volume", "qt", 0.946_352_946),
    ("volume", "quart", 0.946_352_946),
    ("volume", "quarts", 0.946_352_946),
    ("volume", "cup", 0.236_588_236_5),
    ("volume", "cups", 0.236_588_236_5),
    ("volume", "tbsp", 0.014_786_764_8),
    ("volume", "tsp", 0.004_928_921_6),
    // pressure (base: pascal). Conventional mmHg differs slightly from torr.
    ("pressure", "pa", 1.0),
    ("pressure", "pascal", 1.0),
    ("pressure", "pascals", 1.0),
    ("pressure", "kpa", 1000.0),
    ("pressure", "kilopascal", 1000.0),
    ("pressure", "kilopascals", 1000.0),
    ("pressure", "mpa", 1_000_000.0),
    ("pressure", "bar", 100_000.0),
    ("pressure", "mbar", 100.0),
    ("pressure", "millibar", 100.0),
    ("pressure", "millibars", 100.0),
    ("pressure", "atm", 101_325.0),
    ("pressure", "atmosphere", 101_325.0),
    ("pressure", "atmospheres", 101_325.0),
    ("pressure", "psi", 6_894.757_293_168),
    ("pressure", "torr", 101_325.0 / 760.0),
    ("pressure", "mmhg", 133.322_387_415),
    // speed (base: km/h)
    ("speed", "kmh", 1.0),
    ("speed", "kph", 1.0),
    ("speed", "km/h", 1.0),
    ("speed", "kilometers per hour", 1.0),
    ("speed", "mph", 1.609_344),
    ("speed", "miles per hour", 1.609_344),
    ("speed", "ms", 3.6),
    ("speed", "m/s", 3.6),
    ("speed", "ft/s", 1.097_28),
    ("speed", "feet per second", 1.097_28),
    ("speed", "cm/s", 0.036),
    ("speed", "meters per second", 3.6),
    ("speed", "knot", 1.852),
    ("speed", "knots", 1.852),
    ("speed", "kn", 1.852),
];

static AMOUNT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"^(?P<amount>[+-]?\d+(?:[.,]\d+)?)\s*(?P<from>[\w°$/.\s]+?)\s*",
        r"(?:to|in|into|->|→|=|إلى|الى|الي)\s*(?P<to>[\w°$/.\s]+)$"
    ))
    .unwrap()
});

static PAIR_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"^(?P<from>[\w°$/.\s]+?)\s*",
        r"(?:to|in|into|->|→|إلى|الى|الي)\s*(?P<to>[\w°$/.\s]+)$"
    ))
    .unwrap()
});

static PREFIX_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(convert|what is|how much is|كم|حوّل|حول)\s+").unwrap());

static SPACES_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").unwrap());

/// One recognised unit token: the dimension it belongs to, the label a
/// conversion reports (ISO code for currency, `C`/`F`/`K`, otherwise the alias
/// the user typed) and its factor to the dimension's base unit.
#[derive(Debug, Clone, Copy)]
struct Unit {
    dimension: &'static str,
    canonical: &'static str,
    factor: f64,
}

/// A query that parsed into two compatible units.
#[derive(Debug, Clone, Copy)]
struct Parsed {
    amount: f64,
    dimension: &'static str,
    from: Unit,
    to: Unit,
}

/// `(dimension, canonical, factor)` for one unit token.
fn unit(token: &str) -> Option<Unit> {
    let token = token.trim();
    if token.is_empty() {
        return None;
    }
    if let Some(&(_, code)) = CURRENCY.iter().find(|(alias, _)| *alias == token) {
        return Some(Unit {
            dimension: "currency",
            canonical: code,
            factor: 1.0,
        });
    }
    if let Some(&(_, code)) = TEMPERATURE.iter().find(|(alias, _)| *alias == token) {
        return Some(Unit {
            dimension: "temperature",
            canonical: code,
            factor: 1.0,
        });
    }
    UNITS
        .iter()
        .find(|(_, alias, _)| *alias == token)
        .map(|&(dimension, alias, factor)| Unit {
            dimension,
            canonical: alias,
            factor,
        })
}

/// Lowercase, translate Arabic-Indic digits to ASCII, drop `?`/`؟`, drop a
/// leading "convert"/"what is"/… and collapse runs of whitespace.
fn clean(text: &str) -> String {
    let mapped: String = text
        .trim()
        .chars()
        .map(|c| match c {
            '\u{0660}'..='\u{0669}' => char::from(b'0' + (c as u32 - 0x0660) as u8),
            other => other,
        })
        .collect();
    let lowered = mapped.to_lowercase().replace(|c| c == '؟' || c == '?', "");
    let stripped = PREFIX_RE.replace(lowered.trim(), "");
    SPACES_RE.replace_all(stripped.trim(), " ").into_owned()
}

fn number(text: &str) -> Option<f64> {
    text.trim().replace(',', "").parse::<f64>().ok()
}

fn parse(text: &str) -> Option<Parsed> {
    let text = clean(text);
    let (amount, source, target) = if let Some(caps) = AMOUNT_RE.captures(&text) {
        (
            number(&caps["amount"])?,
            caps["from"].trim().to_string(),
            caps["to"].trim().to_string(),
        )
    } else if let Some(caps) = PAIR_RE.captures(&text) {
        (
            1.0,
            caps["from"].trim().to_string(),
            caps["to"].trim().to_string(),
        )
    } else {
        return None;
    };
    let from = unit(&source)?;
    let to = unit(&target)?;
    if from.dimension != to.dimension {
        return None;
    }
    Some(Parsed {
        amount,
        dimension: from.dimension,
        from,
        to,
    })
}

fn temperature(value: f64, source: &str, target: &str) -> f64 {
    let celsius = match source {
        "C" => value,
        "F" => (value - 32.0) * 5.0 / 9.0,
        _ => value - 273.15,
    };
    match target {
        "C" => celsius,
        "F" => celsius * 9.0 / 5.0 + 32.0,
        _ => celsius + 273.15,
    }
}

/// Drop a trailing `.` and trailing zeros of a fixed-point rendering.
fn trim_zeros(mut text: String) -> String {
    if text.contains('.') {
        while text.ends_with('0') {
            text.pop();
        }
        if text.ends_with('.') {
            text.pop();
        }
    }
    text
}

/// Insert `,` every three digits of the integer part of `text`.
fn with_commas(text: &str) -> String {
    let (sign, rest) = match text.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", text),
    };
    let (integer, fraction) = match rest.find('.') {
        Some(at) => rest.split_at(at),
        None => (rest, ""),
    };
    let digits: Vec<char> = integer.chars().collect();
    let mut grouped = String::with_capacity(text.len() + digits.len() / 3);
    for (index, digit) in digits.iter().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(*digit);
    }
    format!("{sign}{grouped}{fraction}")
}

/// Render a converted value: currency two decimals, otherwise four decimals
/// (six below 1), trailing zeros trimmed, thousands separated from 1000 up.
fn format_value(value: f64, dimension: &str, label: &str) -> String {
    let magnitude = value.abs();
    if dimension == "currency" {
        return format!("{} {label}", with_commas(&format!("{value:.2}")));
    }
    if magnitude > 0.0 && magnitude < 0.000_001 {
        format!("{} {label}", format_general(value))
    } else if magnitude >= 1000.0 {
        format!(
            "{} {label}",
            with_commas(&trim_zeros(format!("{value:.4}")))
        )
    } else if magnitude >= 1.0 {
        format!("{} {label}", trim_zeros(format!("{value:.4}")))
    } else {
        format!("{} {label}", trim_zeros(format!("{value:.6}")))
    }
}

/// Python's `g` presentation for the amount echoed in a temperature line:
/// six significant digits, no trailing zeros, exponent form from `1e-4` up.
fn format_general(value: f64) -> String {
    const PRECISION: i32 = 6;
    if value == 0.0 {
        return "0".to_string();
    }
    if !value.is_finite() {
        return value.to_string();
    }
    let mut exponent = value.abs().log10().floor() as i32;
    if exponent < -4 || exponent >= PRECISION {
        let mut mantissa = value / 10f64.powi(exponent);
        if format!("{:.5}", mantissa.abs())
            .parse::<f64>()
            .unwrap_or(0.0)
            >= 10.0
        {
            exponent += 1;
            mantissa = value / 10f64.powi(exponent);
        }
        let mantissa = trim_zeros(format!("{:.*}", (PRECISION - 1) as usize, mantissa));
        let sign = if exponent < 0 { '-' } else { '+' };
        return format!("{mantissa}e{sign}{:02}", exponent.abs());
    }
    let decimals = (PRECISION - 1 - exponent).max(0) as usize;
    trim_zeros(format!("{value:.decimals$}"))
}

/// Convert `text` such as `"5 km to mi"`, `"20 c in f"` or
/// `"١٠٠ دولار إلى جنيه"`. Returns `None` when the text is not a conversion or
/// the two units measure different things.
pub fn convert(text: &str, rates: Option<&HashMap<String, f64>>) -> Option<Conversion> {
    let parsed = parse(text)?;
    let from = parsed.from.canonical.to_string();
    let to = parsed.to.canonical.to_string();
    let (value, unit_rate, source) = if parsed.dimension == "currency" {
        let Some(table) = rates.filter(|table| !table.is_empty()) else {
            return Some(Conversion {
                value: 0.0,
                formatted: String::new(),
                line: String::new(),
                from,
                to,
                source: String::new(),
                updated: String::new(),
                needs_rates: true,
            });
        };
        let source_rate = *table.get(parsed.from.canonical)?;
        let target_rate = *table.get(parsed.to.canonical)?;
        (
            parsed.amount / source_rate * target_rate,
            1.0 / source_rate * target_rate,
            "exchange rate",
        )
    } else if parsed.dimension == "temperature" {
        (
            temperature(parsed.amount, parsed.from.canonical, parsed.to.canonical),
            0.0,
            "exact",
        )
    } else {
        (
            parsed.amount * parsed.from.factor / parsed.to.factor,
            parsed.from.factor / parsed.to.factor,
            if parsed.dimension == "pressure" { "standard factor" } else { "exact" },
        )
    };
    if !value.is_finite() || !unit_rate.is_finite() { return None; }
    let formatted = format_value(value, parsed.dimension, &to);
    let line = if parsed.dimension == "temperature" {
        format!("{} {from} = {formatted}", format_general(parsed.amount))
    } else {
        format!(
            "1 {from} = {}",
            format_value(unit_rate, parsed.dimension, &to)
        )
    };
    Some(Conversion {
        value,
        formatted,
        line,
        from,
        to,
        source: source.to_string(),
        updated: String::new(),
        needs_rates: false,
    })
}

/// Whether `text` is a conversion of two compatible units, rates or not.
pub fn is_conversion(text: &str) -> bool {
    parse(text).is_some()
}

/// Whether `text` is a currency conversion, i.e. one that needs `rates`.
pub fn wants_rates(text: &str) -> bool {
    parse(text).is_some_and(|parsed| parsed.dimension == "currency")
}

/// The ISO codes behind a currency conversion query, e.g. `("USD", "EGP")`, for the history preview.
pub fn currency_pair(text: &str) -> Option<(String, String)> {
    let parsed = parse(text)?;
    (parsed.dimension == "currency")
        .then(|| (parsed.from.canonical.to_string(), parsed.to.canonical.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rates() -> HashMap<String, f64> {
        HashMap::from([
            ("USD".to_string(), 1.0),
            ("EGP".to_string(), 50.0),
            ("EUR".to_string(), 0.9),
        ])
    }

    #[test]
    fn currency_pair_names_the_iso_codes() {
        assert_eq!(currency_pair("usd to egp"), Some(("USD".to_string(), "EGP".to_string())));
        assert_eq!(currency_pair("1.5 usd in egp"), Some(("USD".to_string(), "EGP".to_string())));
        assert_eq!(currency_pair("5 km to mi"), None);
        assert_eq!(currency_pair("hunter x hunter"), None);
    }

    #[test]
    fn length_km_to_miles() {
        let conversion = convert("5 km to mi", None).expect("conversion");
        assert!((conversion.value - 3.106_855_961_2).abs() < 1e-9);
        assert_eq!(conversion.formatted, "3.1069 mi");
        assert_eq!(conversion.line, "1 km = 0.621371 mi");
        assert_eq!(conversion.from, "km");
        assert_eq!(conversion.to, "mi");
        assert_eq!(conversion.source, "exact");
        assert_eq!(conversion.updated, "");
        assert!(!conversion.needs_rates);
    }

    #[test]
    fn data_gb_to_mib() {
        let conversion = convert("1 gb to mib", None).expect("conversion");
        assert!((conversion.value - 953.674_316_406_25).abs() < 1e-6);
        assert_eq!(conversion.formatted, "953.6743 mib");
        assert_eq!(conversion.line, "1 gb = 953.6743 mib");
    }

    #[test]
    fn temperature_celsius_to_fahrenheit() {
        let conversion = convert("20 c to f", None).expect("conversion");
        assert_eq!(conversion.value, 68.0);
        assert_eq!(conversion.formatted, "68 F");
        assert_eq!(conversion.line, "20 C = 68 F");
        assert_eq!(conversion.from, "C");
        assert_eq!(conversion.to, "F");
        assert_eq!(conversion.source, "exact");
    }

    #[test]
    fn temperature_degrees_form() {
        let conversion = convert("convert 212°f in c", None).expect("conversion");
        assert_eq!(conversion.value, 100.0);
        assert_eq!(conversion.line, "212 F = 100 C");
    }

    #[test]
    fn currency_usd_to_egp() {
        let table = rates();
        let conversion = convert("1 usd to egp", Some(&table)).expect("conversion");
        assert_eq!(conversion.value, 50.0);
        assert_eq!(conversion.formatted, "50.00 EGP");
        assert_eq!(conversion.line, "1 USD = 50.00 EGP");
        assert_eq!(conversion.source, "exchange rate");
        assert!(!conversion.needs_rates);
    }

    #[test]
    fn currency_egp_to_usd() {
        let table = rates();
        let conversion = convert("100 egp to usd", Some(&table)).expect("conversion");
        assert_eq!(conversion.value, 2.0);
        assert_eq!(conversion.formatted, "2.00 USD");
        assert_eq!(conversion.line, "1 EGP = 0.02 USD");
    }

    #[test]
    fn currency_arabic_digits_and_words() {
        let table = rates();
        let conversion = convert("١٠٠ دولار إلى جنيه", Some(&table)).expect("conversion");
        assert_eq!(conversion.value, 5000.0);
        assert_eq!(conversion.formatted, "5,000.00 EGP");
        assert_eq!(conversion.from, "USD");
        assert_eq!(conversion.to, "EGP");
    }

    #[test]
    fn currency_missing_rates() {
        let conversion = convert("10 eur to egp", None).expect("parsed");
        assert!(conversion.needs_rates);
        assert_eq!(conversion.from, "EUR");
        assert_eq!(conversion.to, "EGP");
        assert_eq!(conversion.formatted, "");
        assert_eq!(conversion.line, "");
        assert_eq!(conversion.value, 0.0);

        let empty = HashMap::new();
        let conversion = convert("10 eur to egp", Some(&empty)).expect("parsed");
        assert!(conversion.needs_rates);
    }

    #[test]
    fn currency_unknown_code_is_none() {
        let table = HashMap::from([("USD".to_string(), 1.0)]);
        assert!(convert("1 usd to egp", Some(&table)).is_none());
    }

    #[test]
    fn mismatched_dimensions_are_none() {
        assert!(convert("5 km to kg", None).is_none());
        assert!(!is_conversion("5 km to kg"));
        assert!(convert("5 km to c", None).is_none());
    }

    #[test]
    fn non_conversions_are_none() {
        assert!(convert("how do i convert files", None).is_none());
        assert!(convert("5", None).is_none());
        assert!(!wants_rates("5 km to mi"));
        assert!(wants_rates("1 usd to egp"));
    }

    #[test]
    fn pair_form_uses_one() {
        let conversion = convert("km to mi", None).expect("conversion");
        assert!((conversion.value - 1000.0 / 1609.344).abs() < 1e-12);
        assert_eq!(conversion.formatted, "0.621371 mi");
        assert_eq!(conversion.line, "1 km = 0.621371 mi");
        assert!(convert("usd to egp", None).expect("parsed").needs_rates);
    }

    #[test]
    fn arrows_equals_and_arabic_separators() {
        for text in [
            "5 km -> mi",
            "5 km → mi",
            "5 km = mi",
            "5 km الى mi",
            "5 km الي mi",
        ] {
            let conversion = convert(text, None).unwrap_or_else(|| panic!("{text}"));
            assert!((conversion.value - 3.106_855_961_2).abs() < 1e-9, "{text}");
        }
    }

    #[test]
    fn time_and_speed() {
        let hours = convert("2 hours in minutes", None).expect("conversion");
        assert_eq!(hours.value, 120.0);
        assert_eq!(hours.formatted, "120 minutes");
        assert_eq!(hours.line, "1 hours = 60 minutes");

        let speed = convert("100 km/h to mph", None).expect("conversion");
        assert!((speed.value - 62.137_119_223_733_4).abs() < 1e-9);
        assert_eq!(speed.formatted, "62.1371 mph");
        assert_eq!(speed.line, "1 km/h = 0.621371 mph");
    }

    #[test]
    fn pressure_bits_subsecond_and_speed_use_correct_factors() {
        for (query, expected) in [
            ("1 atm to kpa", 101.325),
            ("1 bar to pa", 100_000.0),
            ("1 psi to pa", 6_894.757_293_168),
            ("760 torr to atm", 1.0),
            ("8 bits to byte", 1.0),
            ("1 megabit to kb", 125.0),
            ("1 kib to bits", 8192.0),
            ("1 second to milliseconds", 1000.0),
            ("1 ft/s to m/s", 0.3048),
        ] {
            let value = convert(query, None).unwrap_or_else(|| panic!("{query}")).value;
            assert!((value - expected).abs() < 1e-8, "{query}: {value}");
        }
        let tiny = convert("1 nsec to seconds", None).unwrap();
        assert_eq!(tiny.formatted, "1e-09 seconds");
        assert_eq!(convert("1 atm to psi", None).unwrap().source, "standard factor");
        assert!((convert("1 mmhg to pa", None).unwrap().value - convert("1 torr to pa", None).unwrap().value).abs() > 0.00001);
        assert!(convert("1 atm to km", None).is_none());
        assert!(convert("1 msec to mph", None).is_none());
        // Existing ms speed alias is preserved; milliseconds require an unambiguous name.
        assert!((convert("1 ms to km/h", None).unwrap().value - 3.6).abs() < 1e-12);
    }

    #[test]
    fn inches_are_not_the_separator() {
        let conversion = convert("5 in to cm", None).expect("conversion");
        assert!((conversion.value - 12.7).abs() < 1e-9);
        assert_eq!(conversion.formatted, "12.7 cm");
        assert_eq!(conversion.line, "1 in = 2.54 cm");
        assert_eq!(conversion.from, "in");
    }

    #[test]
    fn formatting_rules() {
        assert_eq!(
            format_value(953.674_316_406_25, "data", "mib"),
            "953.6743 mib"
        );
        assert_eq!(format_value(1234.5678, "length", "m"), "1,234.5678 m");
        assert_eq!(format_value(0.000_123_456_7, "length", "m"), "0.000123 m");
        assert_eq!(format_value(5000.0, "currency", "EGP"), "5,000.00 EGP");
        assert_eq!(format_value(2.0, "currency", "USD"), "2.00 USD");
        assert_eq!(format_value(-1234.5678, "mass", "g"), "-1,234.5678 g");
        assert_eq!(format_value(0.5, "length", "m"), "0.5 m");
        assert_eq!(format_value(1.0, "length", "m"), "1 m");
        assert_eq!(format_general(20.0), "20");
        assert_eq!(format_general(21.5), "21.5");
        assert_eq!(format_general(0.000_01), "1e-05");
        assert_eq!(format_general(1234.5678), "1234.57");
        assert_eq!(format_general(1_234_567.0), "1.23457e+06");
    }

    #[test]
    fn question_marks_and_prefixes() {
        let conversion = convert("what is 5 km to mi?", None).expect("conversion");
        assert_eq!(conversion.from, "km");
        let arabic = convert("كم 5 km إلى mi", None).expect("conversion");
        assert!((arabic.value - 3.106_855_961_2).abs() < 1e-9);
    }
}
