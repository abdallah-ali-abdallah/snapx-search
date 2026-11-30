//! Isolated JSONL probe: one input object and one output object per line.
//! `parse_samples_ms` measures duckling::parse only (not JSON, spans, IPC or startup).
use chrono::{DateTime, Datelike};
use duckling::{parse, Context, DimensionKind, Lang, Locale, Options, Region};
use serde_json::{json, Value};
use std::io::{self, BufRead, Write};
use std::time::Instant;

fn dimension(name: &str) -> Result<DimensionKind, String> {
    Ok(match name {
        "time" => DimensionKind::Time,
        "duration" => DimensionKind::Duration,
        "number" => DimensionKind::Numeral,
        "ordinal" => DimensionKind::Ordinal,
        "temperature" => DimensionKind::Temperature,
        "distance" => DimensionKind::Distance,
        "volume" => DimensionKind::Volume,
        "quantity" => DimensionKind::Quantity,
        "amount-of-money" => DimensionKind::AmountOfMoney,
        "email" => DimensionKind::Email,
        "phone-number" => DimensionKind::PhoneNumber,
        "url" => DimensionKind::Url,
        "credit-card-number" => DimensionKind::CreditCardNumber,
        "time-grain" => DimensionKind::TimeGrain,
        other => return Err(format!("unsupported dimension: {other}")),
    })
}
fn run(req: &Value) -> Result<Value, String> {
    if req.get("op").and_then(Value::as_str) == Some("ready") {
        return Ok(
            json!({"ready":true,"crate":"duckling","version":"0.4.0","protocol":1,
            "offset_unit":"utf8_bytes","end_exclusive":true}),
        );
    }
    let text = req
        .get("text")
        .and_then(Value::as_str)
        .ok_or("text is required")?;
    let language = req.get("language").and_then(Value::as_str).unwrap_or("en");
    let lang = match language {
        "en" => Lang::EN,
        "ar" => Lang::AR,
        _ => return Err("probe supports en/ar only; no silent locale fallback".into()),
    };
    let region = match req.get("region").and_then(Value::as_str) {
        None => None,
        Some("EG") => Some(Region::EG),
        Some("GB") => Some(Region::GB),
        Some("US") => Some(Region::US),
        _ => return Err("probe supports EG/GB/US regions only".into()),
    };
    let reference = req
        .get("reference_now")
        .and_then(Value::as_str)
        .ok_or("reference_now RFC3339 with offset is required")?;
    let reference_time = DateTime::parse_from_rfc3339(reference).map_err(|e| e.to_string())?;
    let locale = Locale::new(lang, region);
    let context = Context::new(reference_time, locale);
    let opts = Options {
        with_latent: req
            .get("with_latent")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    };
    let dims: Vec<DimensionKind> = match req.get("dimensions") {
        None => vec![DimensionKind::Time],
        Some(Value::Array(a)) => a
            .iter()
            .map(|v| {
                v.as_str()
                    .ok_or("dimensions must be strings".to_owned())
                    .and_then(dimension)
            })
            .collect::<Result<_, _>>()?,
        _ => return Err("dimensions must be an array (empty means crate locale defaults)".into()),
    };
    let repeats = req
        .get("repeats")
        .and_then(Value::as_u64)
        .unwrap_or(1)
        .clamp(1, 10000);
    let mut samples = Vec::with_capacity(repeats as usize);
    let started = Instant::now();
    let entities = parse(text, &locale, &dims, &context, &opts);
    samples.push(started.elapsed().as_secs_f64() * 1000.0);
    for _ in 1..repeats {
        let started = Instant::now();
        let next = parse(text, &locale, &dims, &context, &opts);
        samples.push(started.elapsed().as_secs_f64() * 1000.0);
        std::hint::black_box(next);
    }
    let output: Vec<Value> = entities.iter().map(|e| json!({
        "body":e.body,"dimension":e.value.dim_kind().to_string(),"latent":e.latent,
        "start_byte":e.start,"end_byte":e.end,
        "start_char":text[..e.start].chars().count(),"end_char":text[..e.end].chars().count(),
        "value":e.value,
    })).collect();
    Ok(
        json!({"crate":"duckling","version":"0.4.0","text":text,"language":language,
        "region":req.get("region"),"reference_now":reference_time.to_rfc3339(),
        "reference_weekday":reference_time.weekday().to_string(),
        "clock_type":"fixed_offset; IANA timezone interpretation belongs to caller",
        "dimensions":dims.iter().map(ToString::to_string).collect::<Vec<_>>(),
        "with_latent":opts.with_latent,"entities":output,"matched":!entities.is_empty(),
        "parse_samples_ms":samples,"timing_scope":"duckling::parse only; first sample may compile/cache rules"}),
    )
}
fn main() {
    let stdin = io::stdin();
    let mut stdout = io::BufWriter::new(io::stdout().lock());
    for line in stdin.lock().lines() {
        let result = match line {
            Ok(line) => serde_json::from_str::<Value>(&line)
                .map_err(|e| e.to_string())
                .and_then(|req| run(&req)),
            Err(e) => Err(e.to_string()),
        };
        let value = match result {
            Ok(v) => v,
            Err(e) => json!({"error":e}),
        };
        if writeln!(stdout, "{}", value)
            .and_then(|_| stdout.flush())
            .is_err()
        {
            break;
        }
    }
}
