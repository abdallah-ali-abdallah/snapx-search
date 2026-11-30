//! The stock preview: price, range tabs, cairo chart and update control.
//!
//! All formatting decisions live in `snapx_app::quick::stock_view`; this module only
//! maps those strings and points onto GTK widgets.

use std::rc::Rc;

use gtk4 as gtk;
use gtk::prelude::*;

use snapx_app::quick::stock_view;
use snapx_app::quick::stocks::{Point, StockQuery, View};

use super::Ui;

pub fn card(ui: &Rc<Ui>, query: &StockQuery, dark: bool) -> gtk::Box {
    let card = gtk::Box::new(gtk::Orientation::Vertical, 5);
    card.set_hexpand(true);
    card.set_margin_start(18);
    card.set_margin_end(18);
    card.set_margin_top(8);

    let quote = ui.launcher.stock_quote(&query.instrument.id);
    let view = ui.stock_view.get();
    let day_points = ui.launcher.stock_series(&query.instrument.id, View::Day);
    let week_points = ui.launcher.stock_series(&query.instrument.id, View::Week);
    let month_points = ui.launcher.stock_series(&query.instrument.id, View::Month);
    let mut points = match view {
        View::Day => day_points.clone(),
        View::Week => week_points.clone(),
        View::Month => month_points.clone(),
    };

    let name = quote
        .as_ref()
        .map(|quote| quote.name.as_str())
        .filter(|name| !name.trim().is_empty())
        .unwrap_or(query.instrument.name.as_str());
    let name_label = super::label(name, "preview-meta");
    name_label.set_justify(gtk::Justification::Center);
    name_label.set_halign(gtk::Align::Center);
    card.append(&name_label);

    let unit = stock_view::price_unit(query, quote.as_ref());
    let fallback_price = points.last().or_else(|| day_points.last()).map(|point| point.close);
    let price = quote
        .as_ref()
        .map(|quote| quote.price)
        .or(fallback_price)
        .map(|price| format!("{} {unit}", stock_view::format_price(price)))
        .unwrap_or_else(|| "—".to_string());
    let price_label = super::label(&price, "preview-equation");
    price_label.set_halign(gtk::Align::Center);
    card.append(&price_label);

    let change = match quote.as_ref() {
        Some(quote) => {
            let percent = stock_view::format_percent(quote.change_percent);
            let absolute = quote
                .day_change_absolute()
                .map(|value| format!(" ({})", stock_view::format_change(Some(value))))
                .unwrap_or_default();
            format!(
                "{percent}{absolute} · {}",
                stock_view::session_label(
                    Some(quote),
                    stock_view::current_time(),
                    query.instrument.venue()
                )
            )
        }
        None => match stock_view::range_percent(&day_points) {
            Some(percent) => format!("{} · Saved history", stock_view::format_percent(Some(percent))),
            None => "Waiting for a quote…".to_string(),
        },
    };
    let change_label = super::label(&change, "preview-meta");
    change_label.set_justify(gtk::Justification::Center);
    change_label.set_halign(gtk::Align::Center);
    card.append(&change_label);

    let tabs = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    tabs.set_halign(gtk::Align::Center);
    tabs.set_margin_top(4);
    let first = gtk::ToggleButton::with_label(View::Day.label());
    let second = gtk::ToggleButton::with_label(View::Week.label());
    let third = gtk::ToggleButton::with_label(View::Month.label());
    second.set_group(Some(&first));
    third.set_group(Some(&first));
    for (candidate, button, binding) in [
        (View::Day, &first, super::shortcuts::STOCK_DAY),
        (View::Week, &second, super::shortcuts::STOCK_WEEK),
        (View::Month, &third, super::shortcuts::STOCK_MONTH),
    ] {
        button.set_active(candidate == view);
        super::shortcuts::decorate(button, candidate.label(), None, binding, None, false);
        ui.preview_shortcuts.add(button, binding);
        let panel = ui.clone();
        let instrument = query.instrument.clone();
        button.connect_clicked(move |_| {
            if panel.stock_view.get() == candidate {
                return;
            }
            panel.stock_view.set(candidate);
            panel.launcher.ensure_stock_series(&instrument, candidate);
            panel.preview_key.borrow_mut().clear();
            super::show_preview(&panel);
        });
        tabs.append(button);
    }
    card.append(&tabs);

    let stats = stock_view::change_stats(quote.as_ref(), &day_points, &week_points, &month_points);
    let stats_label = super::label(
        &format!("{} {}    {} {}    {} {}", stats[0].0, stats[0].1, stats[1].0, stats[1].1, stats[2].0, stats[2].1),
        "preview-meta",
    );
    stats_label.set_halign(gtk::Align::Center);
    card.append(&stats_label);

    if query.instrument.kind == snapx_app::quick::stocks::InstrumentKind::Commodity {
        let rates = ui.launcher.currency_rates();
        if rates.is_none() {
            ui.launcher.ensure_currency_rates();
        }
        let grams = stock_view::gram_prices(quote.as_ref(), rates.as_ref());
        let gram_label = super::label(
            &format!(
                "1 g  USD {} · EUR {} · EGP {} · CNY {}",
                grams[0].1, grams[1].1, grams[2].1, grams[3].1
            ),
            "preview-meta",
        );
        gram_label.set_halign(gtk::Align::Center);
        gram_label.set_justify(gtk::Justification::Center);
        card.append(&gram_label);
    }

    if points.len() >= 2 {
        points.sort_by_key(|point| point.ts);
        let labels = stock_view::chart_labels(&points, view, query.instrument.venue());
        let (role, fallback) = match stock_view::points_direction(&points) {
            stock_view::Direction::Up => ("sx_success", (0.18, 0.68, 0.38)),
            stock_view::Direction::Down => ("sx_error", (0.86, 0.27, 0.27)),
            stock_view::Direction::Flat => ("sx_muted", (0.55, 0.55, 0.58)),
        };
        let area = gtk::DrawingArea::new();
        area.set_content_height(168);
        area.set_hexpand(true);
        let drawn = points.clone();
        area.add_css_class("themed-drawing");
        area.set_draw_func(move |area, cr, width, height| {
            let color = super::theme::drawing_color(area, role, fallback);
            draw(cr, width, height, &drawn, &labels, color, super::theme::dark_appearance(area, dark));
        });
        card.append(&area);
    } else {
        let message = if quote.is_some() || fallback_price.is_some() {
            format!("Collecting {} history…", view.label())
        } else {
            "History unavailable".to_string()
        };
        let loading = super::label(&message, "preview-meta");
        loading.set_halign(gtk::Align::Center);
        loading.set_margin_top(18);
        loading.set_margin_bottom(18);
        card.append(&loading);
    }

    let summary = super::label(
        &stock_view::range_summary(view, &points, quote.as_ref(), query.instrument.venue()),
        "preview-meta",
    );
    summary.set_halign(gtk::Align::Center);
    card.append(&summary);

    let footer = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    footer.set_halign(gtk::Align::Center);
    footer.set_margin_top(2);
    let source = match quote.as_ref() {
        Some(quote) => stock_view::source_line(Some(quote), query.instrument.venue()),
        None => "Saved history · delayed".to_string(),
    };
    let source = match ui.launcher.stock_refresh_failed() {
        Some(true) => format!("{source} · refresh failed"),
        _ => source,
    };
    let source = if ui.launcher.stock_stale(&query.instrument.id) {
        format!("{source} · cached / stale")
    } else { source };
    let source_label = super::label(&source, "preview-meta");
    source_label.set_halign(gtk::Align::Center);
    footer.append(&source_label);

    let update = super::preview_button(
        ui, "Update", false, super::shortcuts::Binding::alt(gtk::gdk::Key::u),
    );
    update.set_sensitive(ui.launcher.market_policy(true).allows(snapx_app::quick::launcher::settings::Request::Manual));
    let panel = ui.clone();
    let symbol = query.instrument.id.clone();
    update.connect_clicked(move |button| {
        if panel.launcher.force_refresh_stock(&symbol, panel.stock_view.get()) || panel.launcher.stock_refresh_pending() {
            super::shortcuts::set_label(button, "Updating…");
            button.set_sensitive(false);
        } else {
            super::shortcuts::set_label(button, "Update disabled");
        }
    });
    footer.append(&update);
    card.append(&footer);
    card
}

fn draw(
    cr: &gtk::cairo::Context,
    width: i32,
    height: i32,
    points: &[Point],
    labels: &(String, String),
    color: (f64, f64, f64),
    dark: bool,
) {
    let (width, height) = (f64::from(width), f64::from(height));
    if width <= 0.0 || height <= 0.0 || points.is_empty() {
        return;
    }
    let (grid, text) = if dark {
        ((0.20, 0.20, 0.22), (0.64, 0.64, 0.67))
    } else {
        ((0.82, 0.80, 0.77), (0.36, 0.34, 0.32))
    };

    cr.set_font_size(10.0);
    let widest = points
        .iter()
        .map(|point| stock_view::format_price(point.close))
        .map(|label| cr.text_extents(&label).map(|extents| extents.width()).unwrap_or(0.0))
        .fold(0.0, f64::max);
    let left = 8.0 + widest + 8.0;
    let right = 10.0;
    let top = 8.0;
    let bottom = 18.0;
    let plot_w = (width - left - right).max(1.0);
    let plot_h = (height - top - bottom).max(1.0);

    let (mut min, mut max) = points.iter().fold((f64::MAX, f64::MIN), |(low, high), point| {
        (low.min(point.close), high.max(point.close))
    });
    if !min.is_finite() || !max.is_finite() {
        return;
    }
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
    let y_at = |value: f64| -> f64 { top + (1.0 - (value - min) / (max - min)) * plot_h };

    cr.set_line_width(1.0);
    for step in 0..3 {
        let fraction = f64::from(step) / 2.0;
        let y = top + (1.0 - fraction) * plot_h;
        cr.set_source_rgb(grid.0, grid.1, grid.2);
        cr.move_to(left, y);
        cr.line_to(left + plot_w, y);
        cr.stroke().ok();
        let label = stock_view::format_price(min + (max - min) * fraction);
        let label_w = cr.text_extents(&label).map(|extents| extents.width()).unwrap_or(0.0);
        cr.set_source_rgb(text.0, text.1, text.2);
        cr.move_to(left - 8.0 - label_w, y + 3.5);
        cr.show_text(&label).ok();
    }

    if points.len() >= 2 {
        cr.set_source_rgba(color.0, color.1, color.2, 0.16);
        cr.move_to(x_at(0), top + plot_h);
        for (index, point) in points.iter().enumerate() {
            cr.line_to(x_at(index), y_at(point.close));
        }
        cr.line_to(x_at(points.len() - 1), top + plot_h);
        cr.close_path();
        cr.fill().ok();
    }

    cr.set_source_rgb(color.0, color.1, color.2);
    cr.set_line_width(2.0);
    cr.set_line_join(gtk::cairo::LineJoin::Round);
    for (index, point) in points.iter().enumerate() {
        let (x, y) = (x_at(index), y_at(point.close));
        if index == 0 {
            cr.move_to(x, y);
        } else {
            cr.line_to(x, y);
        }
    }
    cr.stroke().ok();

    let last = points.len() - 1;
    cr.arc(x_at(last), y_at(points[last].close), 3.5, 0.0, std::f64::consts::TAU);
    cr.fill().ok();

    cr.set_source_rgb(text.0, text.1, text.2);
    cr.move_to(left, height - 5.0);
    cr.show_text(&labels.0).ok();
    if points.len() > 1 {
        let label_w = cr.text_extents(&labels.1).map(|extents| extents.width()).unwrap_or(0.0);
        cr.move_to(left + plot_w - label_w, height - 5.0);
        cr.show_text(&labels.1).ok();
    }
}
