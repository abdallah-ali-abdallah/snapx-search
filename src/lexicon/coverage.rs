//! Coverage gate for the embedded decision lexicon.

use serde_json::{json, Map, Value};

use super::language::Language;
use super::rules::RuleSet;

fn groups(rules: &RuleSet) -> Vec<&super::Group> {
    vec![
        &rules.periods,
        &rules.statuses,
        &rules.modified,
        &rules.modify_verbs,
        &rules.created,
        &rules.negators,
        &rules.auxiliaries,
        &rules.wrappers,
        &rules.content,
        &rules.irrelevant,
        &rules.mtime,
        &rules.different,
        &rules.articles,
        &rules.connectors,
    ]
}

/// Every mandatory id in every required language, as `group/language/id`.
pub fn missing(rules: &RuleSet) -> Vec<String> {
    let mut missing = Vec::new();
    for group in groups(rules).into_iter().filter(|group| group.required) {
        for id in group.ids() {
            for language in Language::REQUIRED {
                if group.count(language, id) == 0 {
                    missing.push(format!("{}/{}/{}", group.name, language.code(), id));
                }
            }
        }
    }
    missing
}

/// Counts and gaps for diagnostics. This is not part of a search reply.
pub fn snapshot(rules: &RuleSet) -> Value {
    let mut out = Map::new();
    for group in groups(rules) {
        let mut languages = Map::new();
        for language in Language::ALL {
            let mut ids = Map::new();
            for id in group.ids() {
                let count = group.count(language, id);
                if count > 0 {
                    ids.insert((*id).to_owned(), json!(count));
                }
            }
            if !ids.is_empty() {
                languages.insert(language.code().to_owned(), Value::Object(ids));
            }
        }
        out.insert(
            group.name.to_owned(),
            json!({
                "required": group.required,
                "total": group.total(),
                "languages": languages,
            }),
        );
    }
    json!({
        "version": super::VERSION,
        "required_languages": Language::REQUIRED.iter().map(|language| language.code()).collect::<Vec<_>>(),
        "extended_languages": Language::EXTENDED.iter().map(|language| language.code()).collect::<Vec<_>>(),
        "groups": out,
        "missing": missing(rules),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_names_every_group_and_gate() {
        let value = snapshot(crate::lexicon::decision());
        assert_eq!(value["version"], json!(crate::lexicon::VERSION));
        assert_eq!(value["required_languages"].as_array().unwrap().len(), 10);
        assert!(value["groups"]["periods"]["total"].as_u64().unwrap() > 0);
        assert!(value["groups"]["statuses"]["total"].as_u64().unwrap() > 0);
        assert_eq!(value["missing"], json!([]));
    }
}
