//! Closed choices over bounded, caller-supplied evidence.
use super::{call_bounded, probability, Config};
use anyhow::{anyhow, Result};
use serde_json::{json, Map, Value};

pub const MAX_SEARCH_CANDIDATES: usize = 10;
pub const EXCERPT_CHARS: usize = 360;

pub struct Question<'a> {
    pub name: &'a str,
    pub instructions: &'a str,
    pub candidates: usize,
}

pub fn choose(
    config: &Config,
    input: Value,
    questions: &[Question<'_>],
    deadline_ms: u64,
) -> Result<(Vec<Option<usize>>, Value)> {
    let payload = questions
        .iter()
        .map(|question| {
            let mut criteria: Map<String, Value> = (0..question.candidates)
                .map(|index| (format!("c{index}"), Value::Null))
                .collect();
            criteria.insert(
                "unknown".into(),
                json!("The evidence is missing or inconclusive"),
            );
            (
                question.name.into(),
                json!({
                    "type": "choice",
                    "instructions": question.instructions,
                    "criteria": criteria,
                }),
            )
        })
        .collect::<Map<_, _>>();
    let (body, trace) = call_bounded(config, input, Value::Object(payload), deadline_ms)?;
    if body["_snapx_transport"]["native_probabilities"] != true {
        anyhow::bail!("evidence selection requires native decision confidence");
    }
    let choices = questions
        .iter()
        .map(|question| {
            let answer = &body["answers"][question.name];
            let choice = answer["choice"]
                .as_str()
                .ok_or_else(|| anyhow!("missing evidence choice"))?;
            if choice == "unknown" {
                return Ok(None);
            }
            let Some(confidence) = answer.get("confidence") else {
                return Ok(None);
            };
            let confidence = probability(confidence)?;
            let index = choice
                .strip_prefix('c')
                .and_then(|id| id.parse::<usize>().ok())
                .filter(|&index| index < question.candidates)
                .ok_or_else(|| anyhow!("invalid evidence choice"))?;
            Ok((confidence >= config.threshold).then_some(index))
        })
        .collect::<Result<_>>()?;
    Ok((choices, trace))
}
