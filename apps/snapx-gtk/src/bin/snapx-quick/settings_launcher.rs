//! Launcher providers, action permissions and market privacy controls.
use gtk4 as gtk;
use gtk::prelude::*;
use serde_json::Value;
use snapx_app::quick::launcher::settings::{Config, NetworkPolicy, CATEGORIES};
use std::rc::Rc;

pub struct Page {
    pub root: gtk::Box,
    pub snapshot: Rc<dyn Fn() -> Vec<String>>,
    pub config: Rc<dyn Fn() -> Result<Config, String>>,
}

#[derive(Clone)]
struct PolicyFields { startup: gtk::Switch, query: gtk::Switch, manual: gtk::Switch, cache_only: gtk::Switch }
impl PolicyFields {
    fn read(&self) -> NetworkPolicy { NetworkPolicy { startup: self.startup.is_active(), query: self.query.is_active(), manual: self.manual.is_active(), cache_only: self.cache_only.is_active() } }
}
fn switch(active: bool, name: &str) -> gtk::Switch {
    let switch = gtk::Switch::new(); switch.set_active(active); switch.set_valign(gtk::Align::Center); switch.set_widget_name(name); switch
}
fn policy_page(root: &gtk::Box, title: &str, value: NetworkPolicy, id: &str) -> PolicyFields {
    let heading = gtk::Label::new(Some(crate::localization::text(title))); heading.set_xalign(0.0); heading.add_css_class("heading"); root.append(&heading);
    let group = crate::settings_group(root);
    let startup = switch(value.startup, &format!("launcher-{id}-startup", id = id));
    let query = switch(value.query, &format!("launcher-{id}-query", id = id));
    let manual = switch(value.manual, &format!("launcher-{id}-manual", id = id));
    let cache_only = switch(value.cache_only, &format!("launcher-{id}-cache-only", id = id));
    crate::settings_control(&group, "Update at startup", &startup);
    crate::settings_control(&group, "Update on search and preview", &query);
    crate::settings_control(&group, "Allow manual update", &manual);
    crate::settings_control(&group, "Cache only (no new requests)", &cache_only);
    PolicyFields { startup, query, manual, cache_only }
}

pub fn build(settings: &Value) -> Page {
    let current = Config::from_settings(settings);
    let root = crate::settings_page();
    crate::settings_heading(&root, "Launcher providers and privacy", "Choose result sources and budgets. Clipboard result visibility does not change clipboard capture.");
    let heading = gtk::Label::new(Some(crate::localization::text("Result sources"))); heading.set_xalign(0.0); heading.add_css_class("heading"); root.append(&heading);
    let note = gtk::Label::new(Some(crate::localization::text("Each row has position, limit and enable controls, in that order. For non-exclusive results, lower positions appear first. A limit of 0 keeps the existing default for that source. Explicit command results retain their precedence.")));
    note.set_wrap(true); note.set_xalign(0.0); note.add_css_class("dim-label"); root.append(&note);
    let group = crate::settings_group(&root);
    let mut enabled = Vec::new(); let mut limits = Vec::new(); let mut positions = Vec::new();
    for (index, (id, label, _)) in CATEGORIES.iter().enumerate() {
        let controls = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let order = gtk::SpinButton::with_range(1.0, CATEGORIES.len() as f64, 1.0);
        order.set_value((current.order.iter().position(|entry| entry.as_str() == *id).unwrap_or(index) + 1) as f64);
        order.set_numeric(true); order.set_widget_name(&format!("launcher-{id}-order", id = id)); order.set_tooltip_text(Some(crate::localization::text("Non-exclusive result position")));
        let limit = gtk::SpinButton::with_range(0.0, 100.0, 1.0);
        limit.set_value(current.limits[index] as f64); limit.set_numeric(true); limit.set_widget_name(&format!("launcher-{id}-limit", id = id)); limit.set_tooltip_text(Some(crate::localization::text("Maximum results (0 = existing default)")));
        let toggle = switch(current.enabled[index], &format!("launcher-{id}-enabled", id = id));
        controls.append(&order); controls.append(&limit); controls.append(&toggle);
        crate::settings_control(&group, label, &controls);
        enabled.push(toggle); limits.push(limit); positions.push(order);
    }
    // Moving one position shifts intervening rows, so every position remains unique.
    let adjusting = Rc::new(std::cell::Cell::new(false));
    let prior: Vec<_> = positions.iter().map(|spin| Rc::new(std::cell::Cell::new(spin.value_as_int()))).collect();
    let weak_positions: Vec<_> = positions.iter().map(|spin| spin.downgrade()).collect();
    for (index, spin) in positions.iter().enumerate() {
        let adjusting = adjusting.clone(); let prior = prior.clone(); let weak_positions = weak_positions.clone();
        spin.connect_value_changed(move |spin| {
            if adjusting.get() { return; }
            let old = prior[index].get(); let new = spin.value_as_int();
            if old == new { return; }
            adjusting.set(true);
            for (other, weak) in weak_positions.iter().enumerate() {
                if other == index { continue; }
                let position = prior[other].get();
                let shifted = if old < new && position > old && position <= new { position - 1 }
                    else if old > new && position >= new && position < old { position + 1 } else { position };
                if shifted != position {
                    prior[other].set(shifted);
                    if let Some(other_spin) = weak.upgrade() { other_spin.set_value(shifted as f64); }
                }
            }
            prior[index].set(new); adjusting.set(false);
        });
    }
    let actions_group = crate::settings_group(&root);
    let commands = switch(current.commands, "launcher-commands-enabled");
    let actions = switch(current.actions, "launcher-actions-enabled");
    crate::settings_control(&actions_group, "Show command providers", &commands);
    crate::settings_control(&actions_group, "Allow command and system actions", &actions);
    let description = gtk::Label::new(Some(crate::localization::text("Actions are checked again when selected, including after a confirmation. Calculator and conversion answers remain available independently.")));
    description.set_wrap(true); description.set_xalign(0.0); description.add_css_class("dim-label"); root.append(&description);
    let stock_fields = policy_page(&root, "Stocks and commodities", current.stocks, "stocks");
    let markets: Vec<&snapx_app::quick::stocks::Market> = snapx_app::quick::stocks::MARKETS
        .iter()
        .filter(|market| market.kind == snapx_app::quick::stocks::VenueKind::Exchange)
        .collect();
    let market_names: Vec<String> = markets
        .iter()
        .map(|market| format!("{} · {}", market.name, market.country))
        .collect();
    let market_labels: Vec<&str> = market_names.iter().map(String::as_str).collect();
    let home_dropdown = gtk::DropDown::from_strings(&market_labels);
    let home_index = markets
        .iter()
        .position(|market| market.id == current.home_market)
        .unwrap_or(0);
    home_dropdown.set_selected(home_index as u32);
    home_dropdown.set_widget_name("launcher-stocks-home-market");
    let home_group = crate::settings_group(&root);
    crate::settings_control(
        &home_group,
        "Home market for bare tickers",
        &home_dropdown,
    );
    let currency_fields = policy_page(&root, "Currency rates and history", current.currency, "currency");
    let privacy = gtk::Label::new(Some(crate::localization::text("Cache only overrides all three update switches for that source. Saved results may be stale. Requests already in flight cannot be cancelled and may finish after a change. These controls do not make other Snapx services offline.")));
    privacy.set_wrap(true); privacy.set_xalign(0.0); privacy.add_css_class("dim-label"); root.append(&privacy);
    let config = Rc::new(move || {
        let mut config = Config::default();
        config.enabled = enabled.iter().map(|toggle| toggle.is_active()).collect();
        config.limits = limits.iter().map(|spin| spin.value_as_int() as usize).collect();
        let mut indices: Vec<usize> = (0..CATEGORIES.len()).collect();
        indices.sort_by_key(|index| positions[*index].value_as_int());
        config.order = indices.into_iter().map(|index| CATEGORIES[index].0.to_string()).collect();
        config.commands = commands.is_active(); config.actions = actions.is_active();
        config.stocks = stock_fields.read(); config.currency = currency_fields.read();
        config.home_market = markets
            .get(home_dropdown.selected() as usize)
            .map(|market| market.id.to_string())
            .unwrap_or_else(|| "EGX".into());
        Ok(config)
    });
    let snapshot = {
        let config = config.clone();
        Rc::new(move || config().map(|value| vec![serde_json::to_string(&value.changes()).unwrap_or_default()]).unwrap_or_default())
    };
    Page { root, snapshot, config }
}
