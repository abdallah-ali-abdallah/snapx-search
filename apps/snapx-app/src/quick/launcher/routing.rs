//! Pure routing policy shared by native settings adapters and application catalogs.
//! File intent is resolved before catalog matching, independently of model availability.
use super::{apps, QueryContext};

pub(crate) fn requests_files(query: &str) -> bool {
    snapx::query_target::explicit_target(query).is_some()
}

pub(super) struct CatalogPolicy {
    pub applications: bool,
    pub settings: bool,
}

impl CatalogPolicy {
    pub fn for_context(context: &QueryContext) -> Self {
        let general = context.mode == "all"
            && context.file_filters.is_none()
            && !requests_files(&context.query);
        Self {
            applications: context.mode == "apps"
                || (general
                    && (apps::is_app_request(&context.query)
                        || (!context.intent.media && !context.intent.question))),
            settings: general,
        }
    }
}
