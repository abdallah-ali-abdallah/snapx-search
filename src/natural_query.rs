//! Source-backed natural-language constraints for ordinary file search.
mod folders;
mod sizes;

pub use folders::{folder_name_key, folder_name_matches};

use crate::decision::router::natural_modified;
use crate::query_target::{self, ExplicitTarget, SourceSpan, MAX_QUERY_CHARS};
use crate::search_filters::FilterSpec;
use serde::Serialize;
use serde_json::Value;

#[derive(Clone, Debug, Serialize)]
pub struct IntentEvidence {
    pub field: &'static str,
    pub span: SourceSpan,
}

#[derive(Clone, Debug, Serialize)]
pub struct UnresolvedIntent {
    pub field: &'static str,
    pub span: SourceSpan,
    pub reason: String,
    pub requires_clarification: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct NaturalQuery {
    pub target: Option<ExplicitTarget>,
    pub filters: FilterSpec,
    pub residual: String,
    pub metadata_only: bool,
    pub evidence: Vec<IntentEvidence>,
    pub unresolved: Vec<UnresolvedIntent>,
}

impl NaturalQuery {
    pub fn applies(&self, first_hit: bool) -> bool {
        !self.evidence.is_empty()
            && (first_hit
                || self.target.as_ref().is_some_and(|target| {
                    target.extensions.is_some() || !target.excluded_extensions.is_empty()
                })
                || self
                    .evidence
                    .iter()
                    .any(|e| matches!(e.field, "size" | "folders")))
    }

    fn record(&mut self, field: &'static str, span: SourceSpan, error: Option<(String, bool)>) {
        self.evidence.push(IntentEvidence {
            field,
            span: span.clone(),
        });
        if let Some((reason, requires_clarification)) = error {
            self.unresolved.push(UnresolvedIntent {
                field,
                span,
                reason,
                requires_clarification,
            });
        }
    }
}

/// Interpret with the product calendar context and a resolver for exact folder
/// names or paths. The resolver supplies only indexed, authorized paths.
pub fn interpret(
    query: &str,
    context: &Value,
    mut resolve_folder: impl FnMut(&str) -> Vec<String>,
) -> NaturalQuery {
    let mut intent = NaturalQuery {
        target: None,
        filters: FilterSpec::default(),
        residual: query.into(),
        metadata_only: false,
        evidence: Vec::new(),
        unresolved: Vec::new(),
    };
    if query.chars().take(MAX_QUERY_CHARS + 1).count() > MAX_QUERY_CHARS {
        return intent;
    }

    let mut removed = Vec::new();
    if let Some((span, date, removable)) = natural_modified(query, context) {
        if removable {
            removed.push(span.clone());
        }
        match date {
            Ok(date) => {
                intent.filters.modified = Some(date);
                intent.record("modified", span, None);
            }
            Err(reason) => intent.record("modified", span, Some((reason, removable))),
        }
    }
    if let Some((spans, size)) = sizes::identify(query) {
        let size_error = size.as_ref().err().cloned();
        for span in spans {
            removed.push(span.clone());
            intent.record(
                "size",
                span,
                size_error.clone().map(|reason| (reason, true)),
            );
        }
        intent.filters.size = size.ok();
    }
    let projected = Projection::new(query, &removed);
    if let Some((span, folders)) = folders::identify(&projected.text, &mut resolve_folder) {
        let span = projected.original(&span);
        removed.push(span.clone());
        match folders {
            Ok(folders) => {
                intent.filters.folders = Some(folders);
                intent.record("folders", span, None);
            }
            Err(reason) => intent.record("folders", span, Some((reason, true))),
        }
    }

    let projected = Projection::new(query, &removed);
    if let Some(mut target) = query_target::explicit_target(&projected.text) {
        target.noun_span = projected.original(&target.noun_span);
        target.request_span = projected.original(&target.request_span);
        for span in &mut target.removal_spans {
            *span = projected.original(span);
        }
        removed.extend(target.removal_spans.iter().cloned());
        intent.record("type", target.request_span.clone(), None);
        intent.target = Some(target);
    } else if !removed.is_empty() {
        if let Some(span) = query_target::command_prefix(&projected.text) {
            removed.push(projected.original(&span));
        }
        let remaining = Projection::new(query, &removed);
        let n = query_target::normalized(&remaining.text);
        let noun = n
            .text
            .trim()
            .trim_end_matches(['.', '!', '?', '。', '！', '？', '؟']);
        if [
            "file",
            "files",
            "my files",
            "dateien",
            "fichier",
            "fichiers",
            "mes fichiers",
            "ملف",
            "ملفات",
            "الملفات",
            "文件",
            "檔案",
        ]
        .contains(&noun)
        {
            removed.push(remaining.original(&SourceSpan {
                start: 0,
                end: remaining.text.len(),
            }));
        }
    }
    if !removed.is_empty() {
        intent.residual = Projection::new(query, &removed).text.trim().to_owned();
        if intent.residual.chars().all(|c| {
            c.is_whitespace()
                || matches!(
                    c,
                    ',' | '،' | '，' | ';' | '；' | '?' | '？' | '؟' | '!' | '！' | '.' | '。'
                )
        }) {
            intent.residual.clear();
        }
    }
    if let Some(target) = &mut intent.target {
        target.residual.clone_from(&intent.residual);
    }
    intent.metadata_only = intent.residual.is_empty()
        && (intent.target.is_some() || intent.filters.has_constraints())
        && intent.unresolved.is_empty();
    intent
}

/// The other clauses can precede, follow, or interrupt a type request. Parse
/// the surviving text and retain the original byte offset for every byte.
struct Projection {
    text: String,
    offsets: Vec<usize>,
}

impl Projection {
    fn new(query: &str, removed: &[SourceSpan]) -> Self {
        let mut text = String::with_capacity(query.len());
        let mut offsets = Vec::with_capacity(query.len());
        for (at, c) in query.char_indices() {
            if !removed.iter().any(|span| span.start <= at && at < span.end) {
                text.push(c);
                offsets.extend(at..at + c.len_utf8());
            }
        }
        Self { text, offsets }
    }

    fn original(&self, span: &SourceSpan) -> SourceSpan {
        let start = self.offsets[span.start];
        let end = self.offsets[span.end - 1] + 1;
        SourceSpan { start, end }
    }
}
