//! Saved price history for the currency preview: a caption and a sparkline of the
//! last days the pair was recorded, drawn with cairo like the function graphs.

use gtk4 as gtk;
use gtk::prelude::*;

/// The number of saved days the preview shows.
pub const SHOWN_POINTS: usize = 10;

const CHART_HEIGHT: i32 = 124;

/// Caption plus sparkline for one pair, ready to sit under the converted amount.
pub fn widget(points: &[(String, f64)], from: &str, to: &str, dark: bool) -> gtk::Box {
    let series = points.to_vec();
    let card = gtk::Box::new(gtk::Orientation::Vertical, 4);
    card.set_hexpand(true);
    card.set_margin_start(18);
    card.set_margin_end(18);

    let caption = gtk::Label::new(Some(&summary(&series, from, to)));
    caption.add_css_class("preview-meta");
    caption.set_justify(gtk::Justification::Center);
    caption.set_halign(gtk::Align::Center);
    card.append(&caption);

    let area = gtk::DrawingArea::new();
    area.set_content_height(CHART_HEIGHT);
    area.set_hexpand(true);
    area.set_tooltip_text(Some("Daily ExchangeRate-API rates saved by Snapx"));
    let drawn = series;
    area.add_css_class("themed-drawing");
    area.set_draw_func(move |area, cr, width, height| {
        let line = super::theme::drawing_color(area, "sx_accent_text", (0.91, 0.53, 0.18));
        draw(cr, width, height, &drawn, super::theme::dark_appearance(area, dark), line);
    });
    card.append(&area);
    card
}

/// `Last 10 saved days · 53.20 → 53.45 EGP · ▲ 0.47%`, or the first day alone.
fn summary(points: &[(String, f64)], from: &str, to: &str) -> String {
    let (Some((_, first)), Some((_, last))) = (points.first(), points.last()) else {
        return String::new();
    };
    let period = match points.len() {
        1 => "First saved day".to_string(),
        count => format!("Last {count} saved days"),
    };
    match points.len() {
        1 => format!("{period} · 1 {from} = {} {to}", format_rate(*last)),
        _ => {
            let change = (last - first) / first * 100.0;
            let direction = if change > 0.005 { "▲" } else if change < -0.005 { "▼" } else { "•" };
            format!(
                "{period} · {} → {} {to} · {direction} {:.2}%",
                format_rate(*first),
                format_rate(*last),
                change.abs()
            )
        }
    }
}

/// A rate with enough decimals to see daily moves: three for unit-sized currencies,
/// two for the hundreds, five for the small ones.
pub fn format_rate(rate: f64) -> String {
    if !rate.is_finite() { return "—".to_string(); }
    let decimals = if rate >= 100.0 { 2 } else if rate >= 1.0 { 3 } else { 5 };
    let text = format!("{rate:.decimals$}");
    let trimmed = text.trim_end_matches('0').trim_end_matches('.');
    if trimmed.is_empty() { "0".to_string() } else { trimmed.to_string() }
}

/// `2026-11-13` → `Nov 13`.
fn short_date(date: &str) -> String {
    chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d")
        .map(|parsed| parsed.format("%b %-d").to_string())
        .unwrap_or_else(|_| date.to_string())
}

fn draw(cr: &gtk::cairo::Context, width: i32, height: i32, points: &[(String, f64)], dark: bool, line: (f64, f64, f64)) {
    let (width, height) = (f64::from(width), f64::from(height));
    if width <= 0.0 || height <= 0.0 || points.is_empty() { return; }
    let (grid, text) = if dark {
        ((0.20, 0.20, 0.22), (0.64, 0.64, 0.67))
    } else {
        ((0.82, 0.80, 0.77), (0.36, 0.34, 0.32))
    };

    cr.set_font_size(10.0);
    let widest = points
        .iter()
        .map(|(_, rate)| format_rate(*rate))
        .map(|label| cr.text_extents(&label).map(|extents| extents.width()).unwrap_or(0.0))
        .fold(0.0, f64::max);
    let left = 8.0 + widest + 8.0;
    let right = 10.0;
    let top = 8.0;
    let bottom = 18.0;
    let plot_w = (width - left - right).max(1.0);
    let plot_h = (height - top - bottom).max(1.0);

    let (mut min, mut max) = points.iter().fold((f64::MAX, f64::MIN), |(lo, hi), (_, rate)| (lo.min(*rate), hi.max(*rate)));
    if !min.is_finite() || !max.is_finite() { return; }
    if max - min < max.abs() * 1e-9 {
        let pad = (max.abs() * 0.001).max(0.0001);
        min -= pad;
        max += pad;
    } else {
        let pad = (max - min) * 0.12;
        min -= pad;
        max += pad;
    }

    let x_at = |index: usize| -> f64 {
        if points.len() <= 1 {
            left + plot_w / 2.0
        } else {
            left + plot_w * index as f64 / (points.len() - 1) as f64
        }
    };
    let y_at = |value: f64| -> f64 {
        top + (1.0 - (value - min) / (max - min)) * plot_h
    };

    cr.set_line_width(1.0);
    for step in 0..3 {
        let fraction = f64::from(step) / 2.0;
        let y = top + (1.0 - fraction) * plot_h;
        cr.set_source_rgb(grid.0, grid.1, grid.2);
        cr.move_to(left, y);
        cr.line_to(left + plot_w, y);
        cr.stroke().ok();
        let label = format_rate(min + (max - min) * fraction);
        let label_w = cr.text_extents(&label).map(|extents| extents.width()).unwrap_or(0.0);
        cr.set_source_rgb(text.0, text.1, text.2);
        cr.move_to(left - 8.0 - label_w, y + 3.5);
        cr.show_text(&label).ok();
    }

    if points.len() >= 2 {
        cr.set_source_rgba(line.0, line.1, line.2, 0.16);
        cr.move_to(x_at(0), top + plot_h);
        for (index, (_, rate)) in points.iter().enumerate() {
            cr.line_to(x_at(index), y_at(*rate));
        }
        cr.line_to(x_at(points.len() - 1), top + plot_h);
        cr.close_path();
        cr.fill().ok();
    }

    cr.set_source_rgb(line.0, line.1, line.2);
    cr.set_line_width(2.0);
    cr.set_line_join(gtk::cairo::LineJoin::Round);
    for (index, (_, rate)) in points.iter().enumerate() {
        let (x, y) = (x_at(index), y_at(*rate));
        if index == 0 { cr.move_to(x, y); } else { cr.line_to(x, y); }
    }
    cr.stroke().ok();

    let last = points.len() - 1;
    cr.arc(x_at(last), y_at(points[last].1), 3.5, 0.0, std::f64::consts::TAU);
    cr.fill().ok();

    cr.set_source_rgb(text.0, text.1, text.2);
    let first_label = short_date(&points[0].0);
    cr.move_to(left, height - 5.0);
    cr.show_text(&first_label).ok();
    if points.len() > 1 {
        let last_label = short_date(&points[last].0);
        let label_w = cr.text_extents(&last_label).map(|extents| extents.width()).unwrap_or(0.0);
        cr.move_to(left + plot_w - label_w, height - 5.0);
        cr.show_text(&last_label).ok();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn series(values: &[f64]) -> Vec<(String, f64)> {
        values
            .iter()
            .enumerate()
            .map(|(index, rate)| (format!("2026-11-{:02}", index + 1), *rate))
            .collect()
    }

    #[test]
    fn summary_states_period_range_and_direction() {
        let points = series(&[53.20, 53.45]);
        let text = summary(&points, "USD", "EGP");
        assert!(text.contains("Last 2 saved days"), "{text}");
        assert!(text.contains("53.2 → 53.45 EGP"), "{text}");
        assert!(text.contains("▲ 0.47%"), "{text}");
        let falling = summary(&series(&[54.0, 53.0]), "USD", "EGP");
        assert!(falling.contains("▼ 1.85%"), "{falling}");
    }

    #[test]
    fn single_saved_day_has_no_change() {
        let text = summary(&series(&[53.45]), "USD", "EGP");
        assert_eq!(text, "First saved day · 1 USD = 53.45 EGP");
    }

    #[test]
    fn rate_formatting_keeps_daily_moves_visible() {
        assert_eq!(format_rate(53.448759), "53.449");
        assert_eq!(format_rate(0.903491), "0.90349");
        assert_eq!(format_rate(1234.5), "1234.5");
        assert_eq!(format_rate(1.0), "1");
        assert_eq!(format_rate(f64::NAN), "—");
    }

    #[test]
    fn dates_render_as_month_and_day() {
        assert_eq!(short_date("2026-11-13"), "Nov 13");
        assert_eq!(short_date("2026-01-05"), "Jan 5");
        assert_eq!(short_date("unknown"), "unknown");
    }
}
