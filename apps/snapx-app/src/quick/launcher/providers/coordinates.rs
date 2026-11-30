use super::*;

/// Parsing is deliberately bounded to the input: geographic descriptions are resolved
/// asynchronously by the preview, not during query planning.
pub fn coordinate_row(query: &str) -> Option<Row> {
    let coordinates = crate::geo_location::parse_coordinates(query)?;
    let text = format!("{}, {}", coordinates.latitude, coordinates.longitude);
    Some(Row {
        kind: "coordinates".into(),
        title: text.clone(),
        subtitle: "Location · Enter copies coordinates".into(),
        icon: "mark-location-symbolic".into(),
        action: Action::Copy { text },
        score: 1000.0,
    })
}

pub(super) fn query(ctx: &QueryContext, _data: &ProviderSnapshots<'_>) -> Option<Reply> {
    let row = coordinate_row(&ctx.query)?;
    Some(Reply { exclusive: false, rows: vec![row], intent: ctx.intent.clone() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coordinates_contribute_a_copyable_row_without_claiming_the_query() {
        let row = coordinate_row("30.05, 31.25").expect("valid coordinates");
        assert_eq!(row.kind, "coordinates");
        assert!(matches!(row.action, Action::Copy { ref text } if text == "30.05, 31.25"));
        let (_temp, launcher) = crate::quick::launcher::contracts::fixture();
        let context = QueryContext::new("30.05, 31.25", 1, false);
        let data = ProviderSnapshots { launcher: &launcher, quick: None };
        let reply = query(&context, &data).unwrap();
        assert!(!reply.exclusive);
        assert_eq!(reply.rows.len(), 1);
        assert!(coordinate_row("91, 31").is_none());
        assert!(coordinate_row("Cairo").is_none());
    }
}
