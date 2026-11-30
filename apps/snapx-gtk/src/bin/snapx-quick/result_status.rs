//! Index coverage belongs to the file, independently of whether this hit matched its filename.
pub(super) fn label(state: Option<&str>, detail: Option<&str>, searchable: Option<bool>) -> String {
    let message = match (state, searchable) {
        (Some("done"), Some(true)) if detail.is_none_or(str::is_empty) => "Content indexed",
        (Some("pending" | "partial"), Some(true)) => "Content partially indexed · more pending",
        (Some(_), Some(true)) => "Content partially indexed · incomplete",
        (Some("pending"), Some(false)) => "Name only · awaiting indexing",
        (Some("partial"), Some(false)) => "Name only · indexing in progress",
        (Some("failed"), Some(false)) => "Name only · indexing failed",
        (Some("skipped"), Some(false)) => "Name only · content skipped",
        (Some("done"), Some(false)) => "Name only · no searchable content",
        _ => "Content status unavailable",
    };
    match detail.filter(|detail| !detail.is_empty() && state != Some("partial")) {
        Some(detail) => format!("{message} — {detail}"),
        None => message.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn filename_hits_do_not_hide_existing_content_coverage() {
        assert_eq!(label(Some("done"), None, Some(true)), "Content indexed");
        assert_eq!(label(Some("pending"), None, Some(false)), "Name only · awaiting indexing");
    }
    #[test]
    fn pending_partial_failed_and_skipped_states_keep_their_meaning() {
        for (state, searchable, expected) in [
            ("pending", true, "Content partially indexed · more pending"),
            ("partial", true, "Content partially indexed · more pending"),
            ("partial", false, "Name only · indexing in progress"),
            ("failed", false, "Name only · indexing failed"),
            ("skipped", false, "Name only · content skipped"),
            ("done", false, "Name only · no searchable content"),
            ("failed", true, "Content partially indexed · incomplete"),
        ] { assert_eq!(label(Some(state), None, Some(searchable)), expected); }
    }
    #[test]
    fn limits_are_explicit_and_unknown_data_is_never_claimed_as_indexed() {
        assert_eq!(label(Some("done"), Some("first 5 chunks"), Some(true)), "Content partially indexed · incomplete — first 5 chunks");
        assert_eq!(label(Some("partial"), Some("progress detail"), Some(true)), "Content partially indexed · more pending");
        assert_eq!(label(None, None, None), "Content status unavailable");
        assert_eq!(label(Some("done"), None, None), "Content status unavailable");
        assert_eq!(label(Some("unknown"), None, Some(false)), "Content status unavailable");
        assert_eq!(label(Some("done"), Some(""), Some(true)), "Content indexed");
    }
}
