//! `snapx backup`: export, inspect, extract and apply portable settings, index and offline-map backups.
//!
//! The desktop prepares a restore stage so the user can preview path corrections; `apply` publishes that stage with
//! the exclusive index lock held. `--wait --restart` is the same detached-maintenance convention as `snapx database`.

use std::path::PathBuf;

use anyhow::{bail, Context, Result};
use snapx::{backup, offline_maps, paths, storage};
use super::Arguments;

pub fn run(args: &Arguments) -> Result<()> {
    let Some(restart) = args.values.get("--restart") else {
        let message = perform(args)?;
        println!("{message}");
        return Ok(());
    };
    let outcome = perform(args);
    let message = match &outcome {
        Ok(message) => format!("Backup maintenance completed.\n{message}"),
        Err(error) => format!("Backup maintenance failed: {error:#}\nThe current index and settings were retained."),
    };
    if let Err(error) = snapx::index_access::write_result(&message) {
        eprintln!("Could not save maintenance result: {error:#}\n{message}");
    }
    if let Err(error) = std::process::Command::new(restart).arg("background").spawn() {
        let message = format!("{message}\nCould not restart Snapx: {error}. Please reopen it manually.");
        if let Err(write_error) = snapx::index_access::write_result(&message) {
            eprintln!("Could not save result: {write_error:#}");
        }
        bail!("{message}");
    }
    outcome.map(|_| ())
}

fn perform(args: &Arguments) -> Result<String> {
    if args.flag("--wait") != args.values.contains_key("--restart") {
        bail!("--wait and --restart must be used together");
    }
    let action = args.positional.first().map(String::as_str).unwrap_or("");
    match action {
        "export" => export(args),
        "inspect" => inspect(args),
        "extract" => extract(args),
        "apply" => apply(args),
        _ => bail!("usage: snapx backup export|inspect|extract|apply … (see snapx --help)"),
    }
}

fn export(args: &Arguments) -> Result<String> {
    expect_flags(args, &["--json", "--maps-dir"])?;
    let output = args.values.get("--output").context("export needs --output PATH")?;
    let destination = paths::expand(output);
    let index = args.index_folder()?;
    let settings = args.values.get("--settings").map(|path| paths::expand(path)).unwrap_or_else(paths::settings_file);
    let maps_directory = args.values.get("--maps-dir").map(|path| paths::expand(path)).unwrap_or_else(offline_maps::maps_dir);
    let include = args.values.get("--include").cloned().unwrap_or_else(|| "settings,main,code,faces".into());
    let mut stores = Vec::new();
    let mut include_settings = false;
    let mut include_maps = false;
    for name in include.split(',').map(str::trim).filter(|name| !name.is_empty()) {
        if name == "settings" {
            include_settings = true;
        } else if name == "maps" {
            include_maps = true;
        } else {
            stores.push(name.to_owned());
        }
    }
    let outcome = backup::export_with(
        &backup::ExportRequest {
            destination: destination.clone(),
            index_directory: index,
            settings_file: settings,
            stores,
            include_settings,
            include_maps,
            maps_directory: Some(maps_directory),
        },
        &mut |phase| eprintln!("{phase}"),
    )?;
    if args.flag("--json") {
        println!("{}", serde_json::to_string_pretty(&outcome.manifest)?);
    }
    let map_bytes: u64 = outcome.manifest.maps.iter().map(|map| map.bytes).sum();
    Ok(format!(
        "Backup written: {}\n{} ({} bytes) · {} index store(s) · {} map pack(s){} · settings {}",
        destination.display(),
        storage::format_bytes(outcome.bytes),
        outcome.bytes,
        outcome.manifest.stores.len(),
        outcome.manifest.maps.len(),
        if outcome.manifest.maps.is_empty() { String::new() } else { format!(" ({})", storage::format_bytes(map_bytes)) },
        if outcome.manifest.settings_included { "included" } else { "not included" }
    ))
}

fn inspect(args: &Arguments) -> Result<String> {
    expect_flags(args, &["--json"])?;
    let archive = args.values.get("--archive").context("inspect needs --archive FILE")?;
    let inspection = backup::inspect(&paths::expand(archive))?;
    if args.flag("--json") {
        println!("{}", serde_json::to_string_pretty(&inspection.manifest)?);
    }
    let mut message = format!(
        "Snapx backup · made {} by Snapx {}{}\nSettings: {}\n",
        inspection.manifest.created_at,
        inspection.manifest.app_version,
        if inspection.manifest.source_home.is_empty() { String::new() } else { format!(" · home {}", inspection.manifest.source_home) },
        if inspection.manifest.settings_included { "included" } else { "not included" },
    );
    for store in &inspection.manifest.stores {
        message.push_str(&format!(
            "  {}: schema {}, {}, {} rows\n",
            store.key, store.schema, storage::format_bytes(store.bytes), store.rows
        ));
    }
    if !inspection.manifest.maps.is_empty() {
        let bytes: u64 = inspection.manifest.maps.iter().map(|map| map.bytes).sum();
        message.push_str(&format!(
            "Offline maps: {} pack(s) · {}\n",
            inspection.manifest.maps.len(),
            storage::format_bytes(bytes)
        ));
        for map in &inspection.manifest.maps {
            message.push_str(&format!("  {}: {}\n", map.code, storage::format_bytes(map.bytes)));
        }
    }
    Ok(message)
}

fn extract(args: &Arguments) -> Result<String> {
    expect_flags(args, &["--no-maps"])?;
    let archive = args.values.get("--archive").context("extract needs --archive FILE")?;
    let stage = args.values.get("--stage").context("extract needs --stage DIR")?;
    let include_maps = !args.flag("--no-maps");
    let manifest = backup::extract_with(&paths::expand(archive), &paths::expand(stage), include_maps)?;
    Ok(format!(
        "Extracted {} index store(s) and {} map pack(s) into {}\nNext: snapx backup apply --stage {} --confirm",
        manifest.stores.len(),
        if include_maps { manifest.maps.len() } else { 0 },
        stage,
        stage
    ))
}

fn apply(args: &Arguments) -> Result<String> {
    expect_flags(args, &["--confirm", "--no-settings", "--replace-settings", "--no-index", "--no-maps", "--wait"])?;
    if !args.flag("--confirm") {
        bail!("confirmation required: quit Snapx and other index users, then pass --confirm");
    }
    let stage = paths::expand(args.values.get("--stage").context("apply needs --stage DIR")?);
    let index = args.index_folder()?;
    let settings = args.values.get("--settings").map(|path| paths::expand(path)).unwrap_or_else(paths::settings_file);
    let maps_directory = args.values.get("--maps-dir").map(|path| paths::expand(path)).unwrap_or_else(offline_maps::maps_dir);
    let restore_maps = !args.flag("--no-maps");
    let mappings = match args.values.get("--mapping") {
        Some(path) => {
            let bytes = std::fs::read(paths::expand(path)).with_context(|| format!("cannot read mapping file {path}"))?;
            serde_json::from_slice::<Vec<backup::PathMapping>>(&bytes).context("mapping file must be a JSON array of {from,to}")?
        }
        None => Vec::new(),
    };
    let bytes = std::fs::read(stage.join(backup::MANIFEST_FILE)).context("restore stage has no manifest")?;
    let manifest: backup::Manifest = serde_json::from_slice(&bytes).context("invalid restore manifest")?;
    let stores = if args.flag("--no-index") {
        Vec::new()
    } else {
        match args.values.get("--stores") {
            Some(list) => list.split(',').map(str::trim).filter(|key| !key.is_empty()).map(str::to_owned).collect(),
            None => manifest.stores.iter().map(|store| store.key.clone()).collect(),
        }
    };
    if stores.is_empty() && args.flag("--no-settings") && (!restore_maps || manifest.maps.is_empty()) {
        bail!("choose at least one index store, restore settings, or restore offline maps");
    }
    apply_with(args, stage, index, settings, mappings, stores, maps_directory, restore_maps)
}

fn apply_with(
    args: &Arguments,
    stage: PathBuf,
    index: PathBuf,
    settings: PathBuf,
    mappings: Vec<backup::PathMapping>,
    stores: Vec<String>,
    maps_directory: PathBuf,
    restore_maps: bool,
) -> Result<String> {
    let index_for_message = index.clone();
    let _access = if args.flag("--wait") {
        snapx::index_access::exclusive_wait(std::time::Duration::from_secs(45))?
    } else {
        snapx::index_access::exclusive()?
    };
    let outcome = backup::apply(&backup::RestoreRequest {
        stage,
        index_directory: index,
        settings_file: settings,
        mappings,
        stores,
        restore_settings: !args.flag("--no-settings"),
        merge_settings: !args.flag("--replace-settings"),
        restore_maps,
        maps_directory: Some(maps_directory),
        marker: Some(backup::restore_marker_path()),
    })?;
    let mut message = format!(
        "Restored {} index store(s){} and {} map pack(s)\n",
        outcome.stores.len(),
        if outcome.settings_restored { ", settings" } else { "" },
        outcome.maps.len()
    );
    if let Some(backup) = &outcome.backup_directory {
        message.push_str(&format!("Previous index stores kept in {backup}\n"));
    }
    if let Some(backup) = &outcome.map_backup_directory {
        message.push_str(&format!("Previous map packs kept in {backup}\n"));
    }
    if outcome.mappings > 0 {
        message.push_str(&format!("Applied {} path correction(s).\n", outcome.mappings));
    }
    if !outcome.settings_restored {
        if let Ok(configured) = snapx::settings::SearchSettings::load() {
            if configured.index() != index_for_message {
                message.push_str(&format!(
                    "Settings still point to {}; update index_directory to use the restored index.\n",
                    configured.index().display()
                ));
            }
        }
    }
    for warning in &outcome.warnings {
        message.push_str(&format!("Warning: {warning}\n"));
    }
    Ok(message)
}

fn expect_flags(args: &Arguments, allowed: &[&str]) -> Result<()> {
    for flag in &args.flags {
        if !allowed.contains(&flag.as_str()) {
            bail!("unknown option {flag}");
        }
    }
    Ok(())
}
