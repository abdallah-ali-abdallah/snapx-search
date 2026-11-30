use super::{emit, hit_row, Arguments};
use anyhow::{bail, Result};
use serde_json::{json, Value};
use snapx::{
    faces::{self, Index, Settings},
    model::FileKind,
    paths,
    searcher::SearchHit,
};
use std::path::Path;

fn result((hits, count): (Vec<SearchHit>, usize)) -> Value {
    json!({"hits":hits.iter().map(|hit|hit_row(hit,true)).collect::<Vec<_>>(),
        "face_count":count,"strong":hits.len(),"meaning":false,"code":false,"image":false})
}

pub(super) fn search(
    index: &Path,
    query: &str,
    limit: usize,
    accept: impl FnMut(&str, FileKind, i64, f64) -> bool,
) -> Result<Value> {
    let settings = Settings::read();
    if !settings.enabled {
        bail!("Face search is off. Enable it in Settings → Face indexing.");
    }
    let matches = match Index::read_only(index)? {
        Some(index) => index.search(&settings, query, limit, accept)?,
        None => (Vec::new(), 0),
    };
    Ok(result(matches))
}

pub(super) fn search_exact(
    index: &Path,
    query: &str,
    limit: usize,
    accept: impl FnMut(&str, FileKind, i64, f64) -> bool,
) -> Option<Value> {
    let query = query.trim();
    if query.is_empty() || query.len() > 160 {
        return None;
    }
    let settings = Settings::read();
    if !settings.enabled {
        return None;
    }
    let matches = Index::read_only(index).and_then(|database| match database {
        Some(database) => database.search_exact_name(&settings, query, limit, accept),
        None => Ok(None),
    });
    match matches {
        Ok(Some(matches)) if Settings::read() == settings => Some(result(matches)),
        Ok(_) => None,
        // Ordinary file search still works if the optional face database is unavailable.
        Err(error) => {
            eprintln!("Face name lookup: {error}");
            None
        }
    }
}

pub(super) fn match_photo(index: &Path, image: &Path) -> Result<Value> {
    let settings = Settings::read();
    if !settings.enabled {
        bail!("Face search is off. Enable it in Settings → Face indexing.");
    }
    let matches = faces::match_image(index, &settings, image)?;
    if Settings::read() != settings {
        bail!("Face indexing settings changed. Try the photo again.");
    }
    Ok(json!({"face_matches": matches}))
}


pub fn search_command(args: &Arguments, text: &str) -> Result<()> {
    if let Some(result) = search_command_result(args, text, false)? {
        print_search(args, result);
    }
    Ok(())
}

pub fn search_exact_command(args: &Arguments, text: &str) -> Result<bool> {
    let Some(result) = search_command_result(args, text, true)? else {
        return Ok(false);
    };
    print_search(args, result);
    Ok(true)
}

fn search_command_result(args: &Arguments, text: &str, exact: bool) -> Result<Option<Value>> {
    let kinds = args.kinds()?;
    let filters = args
        .metadata_filters()?
        .validate()
        .map_err(anyhow::Error::msg)?;
    let extensions = args.extensions()?;
    let accept = |path: &str, kind, size, modified| {
        kinds.as_ref().is_none_or(|set| set.contains(&kind))
            && filters.matches(path, size, modified)
            && extensions
                .as_ref()
                .is_none_or(|set| set.contains(&snapx::rules::extension(Path::new(path))))
    };
    let index = args.index_folder()?;
    let limit = args.number("-n").unwrap_or(40);
    if exact {
        Ok(search_exact(&index, text, limit, accept))
    } else {
        search(&index, text, limit, accept).map(Some)
    }
}

fn print_search(args: &Arguments, result: Value) {
    if args.flag("--json") {
        emit(result);
    } else {
        println!("{} matching files", result["face_count"]);
        for hit in result["hits"].as_array().into_iter().flatten() {
            if let Some(path) = hit["path"].as_str() {
                println!("{path}");
            }
        }
    }
}

pub fn run(args: &Arguments) -> Result<()> {
    let cmd = args
        .positional
        .first()
        .map(String::as_str)
        .unwrap_or("status");
    let index = args.index_folder()?;
    match cmd {
        "add" | "enable" | "disable" => {
            let path = paths::settings_file();
            if cmd != "add" {
                return faces::set_enabled(&path, cmd == "enable");
            }
            let raw: Value = match std::fs::read(&path) {
                Ok(bytes) => serde_json::from_slice(&bytes)?,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => json!({}),
                Err(error) => return Err(error.into()),
            };
            let mut settings = Settings::from_value(&raw);
            let target = args
                .positional
                .get(1)
                .ok_or_else(|| anyhow::anyhow!("Usage: snapx faces add FOLDER"))?;
            let target = paths::expand(target).canonicalize()?;
            if !target.is_dir() {
                bail!("Choose a directory");
            }
            if !settings.sources.iter().any(|source| source.path == target) {
                settings.sources.push(faces::Source {
                    path: target,
                    ..Default::default()
                });
            }
            faces::save(&path, &settings)?;
        }
        "scan" => {
            let settings = Settings::read();
            let stats = faces::scan(
                &index,
                settings.clone(),
                || Settings::read() == settings,
                |done, total, path| {
                    if args.flag("--json") && (done == total || done % 20 == 0) {
                        emit(json!({"progress":done,"total":total,"path":path}));
                    }
                },
            )?;
            emit(serde_json::to_value(stats)?);
        }
        "people" => emit(serde_json::to_value(match Index::existing(&index)? {
            Some(index) => index.people(&Settings::read())?,
            None => Vec::new(),
        })?),
        "status" => emit(serde_json::to_value(match Index::existing(&index)? {
            Some(index) => index.stats(&Settings::read())?,
            None => faces::Stats::default(),
        })?),
        "search" => search_command(args, &args.positional[1..].join(" "))?,
        "name" => {
            let id = args
                .positional
                .get(1)
                .and_then(|s| s.parse().ok())
                .ok_or_else(|| anyhow::anyhow!("Usage: snapx faces name ID NAME"))?;
            if !Settings::read().enabled {
                bail!("Face indexing is off");
            }
            Index::existing(&index)?
                .ok_or_else(|| anyhow::anyhow!("Scan a face folder first"))?
                .rename(id, &args.positional[2..].join(" "))?;
        }
        "merge" => {
            let ids = args
                .positional
                .iter()
                .skip(1)
                .map(|id| id.parse::<i64>())
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(|_| anyhow::anyhow!("Usage: snapx faces merge ID ID [ID ...] [--name=NAME]"))?;
            if ids.len() < 2 {
                bail!("Usage: snapx faces merge ID ID [ID ...] [--name=NAME]");
            }
            if !Settings::read().enabled {
                bail!("Face indexing is off");
            }
            let name = args
                .flags
                .iter()
                .find_map(|flag| flag.strip_prefix("--name="));
            let person = Index::existing(&index)?
                .ok_or_else(|| anyhow::anyhow!("Scan a face folder first"))?
                .merge(&ids, name)?;
            emit(json!({"merged": ids, "person": person}));
        }
        _ => bail!("Usage: snapx faces scan|people|status|search|name|merge|add|enable|disable"),
    }
    Ok(())
}
