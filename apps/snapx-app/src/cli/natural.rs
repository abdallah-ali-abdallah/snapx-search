//! Translate source-backed query constraints into the existing search inputs.
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::Path;
use std::sync::{Arc, Weak};

use anyhow::Result;
use serde_json::Value;
use snapx::model::FileKind;
use snapx::natural_query::{self, NaturalQuery};
use snapx::protocol::SearchScope;
use snapx::search_filters::FilterSpec;
use snapx::searcher::{IndexSnapshot, SearchEligibility, Searcher};

/// Load only when the query actually contains a folder clause. An index swap
/// or scope change invalidates the names, including on a service reconnect.
#[derive(Default)]
pub(crate) struct FolderCatalog {
    snapshot: Weak<IndexSnapshot>,
    scope: Option<SearchScope>,
    paths: BTreeSet<String>,
    names: BTreeMap<String, Vec<String>>,
}

impl FolderCatalog {
    fn matching(
        &mut self,
        searcher: &Searcher,
        scope: Option<&SearchScope>,
        name: &str,
    ) -> Result<Vec<String>> {
        let snapshot = searcher.snapshot();
        if self.scope.as_ref() != scope || !self.snapshot.ptr_eq(&Arc::downgrade(&snapshot)) {
            let mut paths = BTreeSet::new();
            let mut statement = searcher
                .store
                .db
                .prepare("SELECT path FROM files ORDER BY path")?;
            let mut rows = statement.query([])?;
            while let Some(row) = rows.next()? {
                let file: String = row.get(0)?;
                if let Some(scope) = scope {
                    let extension = snapx::rules::extension(Path::new(&file));
                    if !snapx::folders::is_searched(&file, &scope.roots, &scope.skipped)
                        || scope
                            .types
                            .iter()
                            .any(|ext| ext.eq_ignore_ascii_case(&extension))
                    {
                        continue;
                    }
                }
                for dir in Path::new(&file).ancestors().skip(1) {
                    let Some(dir) = dir.to_str() else { continue };
                    if scope
                        .is_some_and(|s| !snapx::folders::is_searched(dir, &s.roots, &s.skipped))
                    {
                        break;
                    }
                    if !paths.insert(dir.to_owned()) {
                        break;
                    }
                }
            }
            if let Some(scope) = scope {
                paths.extend(scope.roots.iter().cloned());
            }
            self.names.clear();
            for path in &paths {
                if let Some(base) = Path::new(path).file_name().and_then(|name| name.to_str()) {
                    let matches = self
                        .names
                        .entry(natural_query::folder_name_key(base))
                        .or_default();
                    if matches.len() < 2 {
                        matches.push(path.clone());
                    }
                }
            }
            self.paths = paths;
            self.snapshot = Arc::downgrade(&snapshot);
            self.scope = scope.cloned();
        }
        if name.starts_with('/') || name.starts_with("~/") {
            let path = snapx_config::paths::expand(name);
            return Ok(path
                .to_str()
                .and_then(|path| {
                    self.paths.get(if path == "/" {
                        path
                    } else {
                        path.trim_end_matches('/')
                    })
                })
                .cloned()
                .into_iter()
                .collect());
        }
        Ok(self
            .names
            .get(&natural_query::folder_name_key(name))
            .cloned()
            .unwrap_or_default())
    }

    pub(crate) fn interpret(
        &mut self,
        query: &str,
        context: &Value,
        searcher: &Searcher,
        scope: Option<&SearchScope>,
    ) -> Result<NaturalQuery> {
        let mut error = None;
        let plan = natural_query::interpret(query, context, |name| {
            match self.matching(searcher, scope, name) {
                Ok(matches) => matches,
                Err(e) => {
                    error = Some(e);
                    Vec::new()
                }
            }
        });
        error.map_or(Ok(plan), Err)
    }
}

pub(crate) fn merge_filters(selected: &mut FilterSpec, plan: &NaturalQuery) {
    if selected.folders.is_none() {
        selected.folders = if plan.unresolved.iter().any(|field| field.field == "folders") {
            // A named folder with zero or several matches has no definite scope.
            Some(Vec::new())
        } else {
            plan.filters.folders.clone()
        };
    }
    if selected.modified.is_none() {
        selected.modified = plan.filters.modified.clone();
    }
    if selected.size.is_none() {
        selected.size = plan.filters.size.clone();
    }
}

pub(crate) fn apply_type(
    plan: &NaturalQuery,
    searcher: &mut Searcher,
    eligibility: &SearchEligibility,
    kinds: &mut Option<HashSet<FileKind>>,
    extensions: &mut Option<HashSet<String>>,
) -> Result<()> {
    let Some(target) = &plan.target else {
        return Ok(());
    };
    if let Some(formats) = &target.extensions {
        *extensions = Some(formats.iter().cloned().collect());
    } else if !target.kinds.is_empty() {
        *kinds = Some(
            target
                .kinds
                .iter()
                .filter_map(|k| FileKind::parse(k))
                .collect(),
        );
    }
    if !target.excluded_extensions.is_empty() {
        let mut allowed = match extensions.take() {
            Some(formats) => formats,
            None => {
                let mut formats: HashSet<_> = searcher
                    .available_extensions(kinds.as_ref(), eligibility)?
                    .into_iter()
                    .collect();
                formats.insert(String::new()); // extensionless files also survive an exclusion
                formats
            }
        };
        for ext in &target.excluded_extensions {
            allowed.remove(ext);
        }
        *extensions = Some(allowed);
    }
    Ok(())
}

/// An explicit but ambiguous constraint needs clarification unless the same field
/// was already selected manually. Keep its original span for the filter chip.
pub(crate) fn clarification(plan: &NaturalQuery, manual: &FilterSpec) -> Option<Value> {
    let issues: Vec<_> = plan
        .unresolved
        .iter()
        .filter(|issue| {
            issue.requires_clarification
                && match issue.field {
                    "folders" => manual.folders.is_none(),
                    "modified" => manual.modified.is_none(),
                    "size" => manual.size.is_none(),
                    _ => true,
                }
        })
        .collect();
    let first = issues.first()?;
    let prompt = match first.field {
        "folders" => "Enter the full indexed folder path or choose a folder in the filters.",
        "size" => "Choose a file size range or specify the minimum and maximum sizes.",
        "modified" => "Choose a modification date range or specify when the file was edited.",
        _ => "Specify which files to search.",
    };
    Some(serde_json::json!({"message":format!("{} — {prompt}", first.reason), "fields":issues}))
}
