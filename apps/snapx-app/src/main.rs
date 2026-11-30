//! Snapx's engine as a command. Every command can work on an explicit index folder (--index), so tests never touch
//! the real one.

mod cli;
#[allow(dead_code)]
mod location_query;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Instant;

use anyhow::{anyhow, bail, Result};
use serde::Deserialize;
use serde_json::json;

use cli::{bytes, duration, emit, file_name, folder_path, is_folder, is_readable, location, lpad, number, pad,
          parent_folder, skipped_line, states_line, tilde, Arguments};
use snapx::crawler;
use snapx::estimator::{self, Costs, Estimate};
use snapx::indexer::Indexer;
use snapx::model::{code_query, note_query, prompts, FileKind, SegmentKind};
use snapx::model_files;
use snapx::paths;
use snapx_app::quick;
use snapx::searcher::{self, SearchHit, Searcher};
use snapx::store::{self, Store};
use snapx::text;

fn usage() -> String {
    format!(
        "snapx: search your files by what's in them (the engine as a command)

  snapx estimate <folder>... [--json]    what would be indexed, and how long the first pass takes
  snapx index <folder>... [--limit N]    sync the index with these folders, embed what's new, then the rest
                                          of long PDFs and documents
  snapx index <folder>... --scoped       only process the queue under the selected folders
  snapx index <folder>... --pdf-text     recover and publish native PDF pages in these folders before enrichment
  snapx index <folder>... --pdf-sentences  build cross-language search from already extracted Chinese PDF text
  snapx search <words>... [--kind K,K] [-n 10] [--json]
                                          \"code: <words>\" searches the code index; \"note:\", \"notes:\" or \"nt:\"
                                          searches Obsidian and Joplin notes only. --image PICTURE searches by a
                                          picture instead of words (words, if any, narrow the pictures found)
  snapx doctor [--json] [--deep]         read-only diagnostics; explicit --probe-embedding/--probe-tools\n  snapx faces scan|status|people          scan and manage the optional local face index
  snapx faces search NAME                find files by a person or group ID (#123)
  snapx faces merge ID ID [ID ...] [--name=NAME]
                                          merge split face groups; the first ID is kept
  snapx status                           what's in the index
  snapx eval <queries.json> [-n 10]      how many known answers are found (see evals/; \"code: …\" queries search code)
  snapx index-service <folder>... [--code-root DIR]... [--code-exclude DIR]...
                       [--obsidian-vault DIR]... [--joplin-db FILE] [--backfill] [--prune]
                                          the app's indexing helper (JSON lines)
  snapx worker [--text-only]             the model as a process (JSON lines)
  snapx database move DEST --confirm      move the index offline; preserve the original
  snapx database clear main|code|faces --confirm [--pause-indexing]
  snapx database rebuild --confirm       recreate derived indexes after restart
  snapx database clean-missing --confirm remove index rows whose files no longer exist
  snapx backup export --output FILE     back up settings, index stores and offline maps to one zip
  snapx backup inspect|extract --archive FILE [--stage DIR] [--no-maps]
                                          read or stage a backup for restore
  snapx backup apply --stage DIR --confirm [--no-maps]
                                          publish a staged restore (keeps the previous index and maps)
  snapx serve [--idle 600]               search as a process, for the app (JSON lines)
  snapx mcp [--idle 600]                 the same, as a Model Context Protocol server on stdin/stdout, for
                                          coding agents (OMP, Claude Code, Codex): search, read a passage,
                                          list the folders searched
  snapx quick <query...> [--json]        calculator, conversion, web shortcut or system command
  snapx launcher <query...> [--json] [--run]
                                          quick rows plus apps, clipboard, snippets and emoji

Options:
  --index DIR          index folder (default: saved setting, otherwise {})
  --code               estimate, index or show the code index of these folders (code.sqlite in the index
                       folder): source files, their repos' docs and notebooks, minus what git ignores
  --kind K,K           screenshot, image, pdf, doc, note, audio, video, code\n  --extension EXT      exact filename extensions, any file kind (repeatable or comma-separated)\n  --in DIR             search within this folder (repeatable)\n  --min-size SIZE      minimum indexed size (MB is decimal, MiB is binary)\n  --max-size SIZE      maximum indexed size, inclusive\n  --modified-from DATE inclusive date or RFC3339 timestamp\n  --modified-before DATE exclusive date or RFC3339 timestamp\n  --timezone ZONE      IANA zone for dates (default system zone)\n  --browse             explicit metadata-only browsing, without words or images
  --obsidian-vault DIR read this vault's Markdown as notes (repeatable; also pass it as a folder)
  --joplin-db FILE     read notes from Joplin's database.sqlite (read-only, in place)
  --no-joplin-ocr      leave out text Joplin already OCR'd from note attachments
  --rebuild-notes SRC  delete the indexed notes of SRC (joplin or obsidian) and read them again
  --clear-notes SRC    clear SRC's indexed notes (joplin or obsidian), then exit without indexing
  --include-code       also index loose source code and data files as documents (outside code projects)
  --include-datasets   don't skip folders that look like datasets
  --exclude DIR        don't index this folder (repeatable)
  --exclude-ext EXT    don't index files with this extension (repeatable, or comma-separated: \"heic,txt\")
  --reindex            drop vectors and embed everything again (after changing settings or model)
  --zgate Z            how far a meaning match must stand out (default 2.0)
  --word-weight W      bonus for containing all of the query's words (default 2.0, 1.0 for code)
  --shot-tokens N      vision tokens per screenshot (default 280)
  --code-stretch N     characters a stretch of code holds at most (default 1800)

The model: EmbeddingGemma 2 on llama.cpp, from $SNAPX_MODELS (only there, when set), else
{} or the Hugging Face cache.
SNAPX_DEVICE=cpu|cuda|vulkan picks where it runs (default: CUDA, else Vulkan, else the CPU).",
        paths::tilde(&paths::default_index()),
        paths::tilde(&model_files::installed())
    )
}

// MARK: Estimate

fn files_json(estimate: &Estimate) -> serde_json::Value {
    estimate.files.iter().map(|(kind, count)| (kind.as_str().to_string(), json!(count))).collect()
}

fn estimate(args: &Arguments) -> Result<()> {
    if args.positional.is_empty() {
        bail!("which folders? e.g. snapx estimate ~/Documents");
    }
    let options = args.options();
    let costs = Costs::default();
    let as_json = args.flag("--json");
    let mut total = 0.0;
    for folder in args.positional.iter().map(|path| folder_path(path)) {
        let folder_text = folder.to_string_lossy().into_owned();
        // One folder that isn't there or can't be read mustn't sink the others.
        if !is_folder(&folder) || !is_readable(&folder) {
            if as_json {
                emit(json!({"folder": folder_text, "readable": false, "seconds": 0, "files": {}, "pdf_pages": 0,
                            "audio_seconds": 0, "video_seconds": 0}));
            } else {
                println!("{}    can't read it (not there, or no permission)", tilde(&folder_text));
            }
            continue;
        }
        let started = Instant::now();
        let crawl = crawler::crawl(std::slice::from_ref(&folder), &options);
        let parts = estimator::estimates_by_subfolder(&crawl.candidates, &folder_text, &options, &costs);
        let estimate = parts.values().cloned().fold(Estimate::default(), |sum, part| sum + part);
        // Biggest first; the app lists them under the folder, so that a long first pass can be cut down.
        let mut subfolders: Vec<(&String, &Estimate)> = parts.iter().filter(|(key, _)| **key != folder_text).collect();
        subfolders.sort_by(|a, b| b.1.seconds.total_cmp(&a.1.seconds).then(a.0.cmp(b.0)));
        total += estimate.seconds;
        if as_json {
            // One line per folder, as soon as it's done (the app's onboarding shows them as they come).
            let rows: Vec<serde_json::Value> = subfolders
                .iter()
                .take(500)
                .map(|(path, part)| {
                    json!({"folder": path, "seconds": part.seconds, "files": files_json(part),
                           "long_files": part.long_files, "later_seconds": part.later_seconds, "bytes": part.bytes})
                })
                .collect();
            emit(json!({
                "folder": folder_text, "seconds": estimate.seconds, "readable": true, "files": files_json(&estimate),
                "pdf_pages": estimate.pdf_pages, "pdf_pages_total": estimate.pdf_pages_total,
                "audio_seconds": estimate.audio_seconds, "video_seconds": estimate.video_seconds,
                "long_files": estimate.long_files, "later_seconds": estimate.later_seconds,
                "code_stretches": estimate.code_stretches, "bytes": estimate.bytes, "subfolders": rows,
                "skipped": crawl.skipped.values().sum::<usize>(), "datasets": crawl.datasets.len(),
                "ms": started.elapsed().as_millis() as u64,
            }));
            continue;
        }
        let mut kinds = Vec::new();
        for kind in FileKind::ALL {
            let Some(&count) = estimate.files.get(&kind).filter(|count| **count > 0) else { continue };
            kinds.push(match kind {
                FileKind::Pdf => format!("{} PDFs ({} pages; {} in the first pass)", number(count),
                                         number(estimate.pdf_pages_total), number(estimate.pdf_pages)),
                FileKind::Audio => format!("{} audio ({})", number(count), duration(estimate.audio_seconds)),
                FileKind::Video => format!("{} video ({})", number(count), duration(estimate.video_seconds)),
                FileKind::Code => format!("{} code {} ({} stretches)", number(count),
                                          if count == 1 { "file" } else { "files" }, number(estimate.code_stretches)),
                _ => format!("{} {}{}", number(count), kind.as_str(), if count == 1 { "" } else { "s" }),
            });
        }
        println!("{}    first index ≈ {}{}", tilde(&folder_text), duration(estimate.seconds),
                 if args.code() { format!(", index ≈ {}", bytes(estimate.bytes)) } else { String::new() });
        println!("  {}", if kinds.is_empty() { "nothing to index".to_string() } else { kinds.join(" · ") });
        if estimate.long_files > 0 {
            println!("  then the rest of {} long {} ≈ {}", number(estimate.long_files),
                     if estimate.long_files == 1 { "file" } else { "files" }, duration(estimate.later_seconds));
        }
        if !subfolders.is_empty() {
            let names: Vec<String> = subfolders
                .iter()
                .take(5)
                .map(|(path, part)| format!("{} ≈ {}", file_name(path), duration(part.seconds)))
                .collect();
            let more = if subfolders.len() > 5 { format!(" · {} more", subfolders.len() - 5) } else { String::new() };
            println!("  biggest subfolders: {}{more}", names.join(" · "));
        }
        if !crawl.skipped.is_empty() {
            println!("  skipped: {}", skipped_line(&crawl.skipped));
        }
        if !crawl.skipped_folders.is_empty() {
            println!("  folders not walked: {}", skipped_line(&crawl.skipped_folders));
        }
        let mut datasets: Vec<(&String, &usize)> = crawl.datasets.iter().collect();
        datasets.sort_by(|a, b| b.1.cmp(a.1));
        for (folder, count) in datasets {
            println!("  looks like a dataset (skipped): {} ({} files)", tilde(folder), number(*count));
        }
        println!("  (looked at it in {:.2} s)", started.elapsed().as_secs_f64());
    }
    if args.positional.len() > 1 && !as_json {
        println!("all together ≈ {}", duration(total));
    }
    Ok(())
}

// MARK: Index

fn index(args: &Arguments) -> Result<()> {
    if (args.flag("--pdf-text") || args.flag("--pdf-sentences")) && (args.code() || args.flag("--reindex")) {
        bail!("PDF indexing options require the main index and cannot be combined with --reindex");
    }
    let directory = args.index_folder()?;
    let _index_lock = cli::index_service::acquire_index_lock(&directory)?;
    let store = Store::open(&directory, if args.code() { store::CODE_FILE } else { store::MAIN_FILE })?;
    let file = store.file.to_string_lossy().into_owned();
    let log = store.directory.join("worker.log");
    let mut indexer = Indexer::new(store, args.options(), Box::new(move || cli::make_embedder(false, &log)))?;
    indexer.embedder_source = cli::embedder_source();
    let limit: Option<usize> = args.number("--limit");
    if args.flag("--reindex") {
        indexer.rebuild_embeddings()?;
    } else if limit != Some(0) && !args.flag("--pdf-text") {
        indexer.check_model()?;
    }
    let folders = args.folders()?;
    let sync = indexer.sync(&folders)?;
    // GPS is searchable without running the embedding model, including `index --limit 0`.
    indexer.store.set_scope(Some(folders.iter().map(|folder| paths::standardize(folder).to_string_lossy().into_owned()).collect()));
    if args.flag("--pdf-text") || args.flag("--pdf-sentences") {
        let queue = indexer.store.pending(None, None)?;
        let pages = indexer.publish_pdf_text(&queue, &mut || false)?;
        println!("{pages} PDF pages published for keyword search ({} recovered files)", sync.changed);
        let roots: Vec<_> = folders.iter().map(|p| paths::standardize(p).to_string_lossy().into_owned()).collect();
        let mut coverage = indexer.store.db.prepare_cached(
            "SELECT count(DISTINCT s.loc) FROM segments s JOIN fts ON fts.rowid=s.id
             WHERE s.file=? AND s.kind IN ('page','page_image','ocr') AND length(fts.body)>0")?;
        let files = indexer.store.files_under(&roots)?.into_iter().filter(|f| f.kind == FileKind::Pdf).collect::<Vec<_>>();
        for file in &files {
            let indexed: usize = coverage.query_row([file.id], |row| row.get(0))?;
            let info = indexer.store.info(file.id)?;
            let total = info.get("pages").map(String::as_str).unwrap_or("?");
            println!("  {indexed}/{total} pages with searchable text · {} · {}", file.state, file.path);
        }
        drop(coverage);
        if args.flag("--pdf-sentences") {
            let ids = files.iter().map(|f| f.id).collect::<Vec<_>>();
            let count = indexer.index_pdf_sentences(&ids, &mut || false)?;
            println!("{count} new Chinese sentence embeddings");
        }
        return Ok(());
    }
    let mut cursor = 0_i64;
    while indexer.backfill_locations(&mut cursor, 32, None, &mut || false)? != 0 {}
    if !args.flag("--scoped") { indexer.store.set_scope(None); }
    println!("index: {}", tilde(&file));
    println!("sync: {} new · {} changed · {} moved · {} removed · {} unchanged", sync.added, sync.changed, sync.moved,
             sync.removed, sync.unchanged);
    for (path, error) in &sync.crawl.inaccessible {
        eprintln!("Incomplete scan at {path}: {error}. Existing index entries kept.");
    }
    if !sync.crawl.skipped.is_empty() {
        println!("skipped: {}", skipped_line(&sync.crawl.skipped));
    }
    for (folder, count) in &sync.crawl.datasets {
        println!("looks like a dataset (skipped): {} ({} files)", tilde(folder), number(*count));
    }
    let started = Instant::now();
    let states = indexer.run(limit, None, &mut || false, &mut |event| {
        let note = event.note.as_ref().map(|note| format!("  ({note})")).unwrap_or_default();
        println!("[{}/{}] {} {} {:5.2}s  {}{note}", lpad(&event.done.to_string(), 4), event.total,
                 pad(event.kind.as_str(), 10), pad(&event.state, 7), event.seconds, file_name(&event.path));
    })?;
    if states.is_empty() {
        println!("nothing pending");
    } else {
        println!("done in {}: {}", duration(started.elapsed().as_secs_f64()), states_line(&states));
    }
    // The rest of long files, as the app does once nothing is pending (not after a --limit run: things still are).
    if limit.is_some() || indexer.store.unfinished_count()?.0 == 0 {
        return Ok(());
    }
    let started = Instant::now();
    let finished = indexer.finish_long_files(&mut || false, &mut |step| {
        let note = step.note.as_ref().map(|note| format!("  ({note})")).unwrap_or_default();
        println!("[rest {}/{}] {} {} {:5.2}s  {}{note}", lpad(&step.done.to_string(), 5), step.total,
                 pad(step.kind.as_str(), 4), pad(&step.state, 7), step.seconds, file_name(&step.path));
    })?;
    println!("the rest of long files in {}: {}", duration(started.elapsed().as_secs_f64()),
             if finished.is_empty() { "none finished".to_string() } else { states_line(&finished) });
    Ok(())
}

// MARK: Search

/// Embeds queries with the text model alone (~0.25 GB): the query encoder. `code`: the code index's prompt.
fn query_vectors(queries: &[String], store: &Store, searcher: &Searcher, code: bool) -> Result<Option<Vec<Vec<f32>>>> {
    if searcher.vector_count() == 0 || queries.is_empty() {
        return Ok(None);
    }
    let mut worker = cli::make_query_embedder(true, &store.directory.join("worker-query.log"))?;
    let source = worker.vector_source()?;
    if let Some(indexed) = searcher.vector_source() {
        if !snapx::embed::compatible_sources(&indexed, &source) {
            worker.close();
            bail!("the query encoder is incompatible with this index");
        }
    }
    let prompted: Vec<String> =
        queries.iter().map(|query| if code { prompts::code_query(query) } else { prompts::query(query) }).collect();
    let vectors = worker.embed_texts(&prompted);
    worker.close();
    Ok(Some(vectors?))
}

/// The vector of a picture query. The full model is needed (the query encoder is text-only), so this costs its
/// start-up; it is a one-shot command, unlike the app's `serve`.
fn image_vector(path: &std::path::Path, store: &Store, searcher: &Searcher) -> Result<Vec<f32>> {
    if searcher.vector_count() == 0 {
        bail!("the index has no vectors to compare a picture with");
    }
    let mut worker = cli::make_query_embedder(false, &store.directory.join("worker-query.log"))?;
    let source = worker.vector_source()?;
    if let Some(indexed) = searcher.vector_source() {
        if indexed != source {
            worker.close();
            bail!("index vectors come from {indexed} but the picture encoder is {source}");
        }
    }
    let vector = snapx::query_image::embed(worker.as_mut(), path);
    worker.close();
    vector.map_err(|error| anyhow::anyhow!("{error}"))
}

fn open_searcher(args: &Arguments, code: bool, load_vectors: bool) -> Result<Searcher> {
    let store = Store::open_read_only(&args.index_folder()?, if code { store::CODE_FILE } else { store::MAIN_FILE })?;
    Searcher::new(store, load_vectors)
}

fn search(args: &Arguments) -> Result<()> {
    let text = args.positional.join(" ");
    if let Some(person) = snapx::faces::query(&text) {
        return cli::faces::search_command(args, person);
    }
    let mut filters=args.metadata_filters()?;
    let mut extensions=args.extensions()?;
    let mut browse=args.flag("--browse");
    let image = args.values.get("--image").map(|path| folder_path(path));
    let mut query = args.positional.join(" ");
    if query.is_empty() && image.is_none() && !browse {
        bail!("search for what?");
    }
    let code = code_query::text(&query);
    if let Some(code) = &code {
        query = code.clone();
    }
    let notes = if code.is_some() { None } else { note_query::text(&query) };
    if let Some(notes) = &notes {
        query = notes.clone();
    }
    if query.is_empty() && image.is_none() && !browse {
        bail!("search the notes for what?");
    }
    if browse && (!query.is_empty() || image.is_some()) {bail!("--browse requires an empty query and no --image");}
    if code.is_none() && notes.is_none() && image.is_none() && !browse
        && cli::faces::search_exact_command(args, &text)?
    {
        return Ok(());
    }
    let mut searcher = open_searcher(args, code.is_some(), false)?;
    let mut kinds = if notes.is_some() {
        Some(std::collections::HashSet::from([FileKind::Note]))
    } else {
        args.kinds()?
    };
    let saved = snapx::settings::SearchSettings::load();
    let scope = if !args.values.contains_key("--index") && paths::settings_file().is_file() {
        let config = saved.as_ref().map_err(|error| anyhow::anyhow!("{error:#}"))?;
        let mut scope = snapx::protocol::SearchScope::from_request(&config.configure_request().into_value());
        if code.is_some() {
            scope.roots = std::mem::take(&mut scope.code_roots);
            scope.skipped = std::mem::take(&mut scope.code_skipped);
            scope.types.clear();
        }
        Some(scope)
    } else { None };
    let context = cli::serve::decision_context(&json!({}));
    let plan = if !browse && image.is_none() && code.is_none() && notes.is_none() {
        let first_hit = if std::env::var_os("SNAPX_DECISION_SETTINGS").is_some() || std::env::var_os("SNAPX_SEARCH_PROFILE").is_some() {
            snapx::decision::semantic_filters_enabled()
        } else {
            saved.as_ref().ok().and_then(|s| s.search_profile.as_deref()) == Some("first_hit")
        };
        Some(cli::natural::FolderCatalog::default().interpret(&query, &context, &searcher, scope.as_ref())?)
            .filter(|plan| plan.applies(first_hit))
    } else { None };
    if let Some(plan) = &plan {
        if let Some(clarification) = cli::natural::clarification(plan, &filters) {
            if args.flag("--json") { println!("[]"); }
            eprintln!("{}", clarification["message"].as_str().unwrap_or_default());
            return Ok(());
        }
        cli::natural::merge_filters(&mut filters, plan);
        query = plan.residual.clone();
        browse = query.is_empty() && (plan.target.is_some() || filters.has_constraints());
    }
    let eligibility=snapx::searcher::SearchEligibility {filters, scope};
    if let Some(plan) = plan.as_ref().filter(|_| kinds.is_none() && extensions.is_none()) {
        cli::natural::apply_type(plan, &mut searcher, &eligibility, &mut kinds, &mut extensions)?;
    }
    if browse {
        let (hits,more_available)=searcher.browse_metadata(kinds.as_ref(),extensions.as_ref(),args.number("-n").unwrap_or(10),&eligibility)?;
        if args.flag("--json") {
            let mut rows:Vec<_>=hits.iter().map(|hit|cli::hit_row(hit,true)).collect();
            for row in &mut rows {row["segment_id"]=serde_json::Value::Null;}
            // Preserve the ordinary CLI search JSON array for callers that supply a query.
            let output = if args.flag("--browse") { json!({"mode":"metadata","hits":rows,"more_available":more_available}) } else { json!(rows) };
            println!("{}", serde_json::to_string_pretty(&output)?);
        } else {
            for hit in &hits {println!("{}  {}  {}",hit.kind.as_str(),bytes(hit.size.max(0) as f64),tilde(&hit.path));}
            if more_available {println!("More files available; increase -n or narrow the filters.");}
        }
        return Ok(());
    }
    let started = Instant::now();
    searcher.load_vectors()?;
    let image_only = image.is_some() && query.trim().is_empty();
    let source = searcher.vector_source();
    let query_vector = || {
        query_vectors(std::slice::from_ref(&query), &searcher.store, &searcher, code.is_some())
            .map(|vectors| vectors.and_then(|vectors| vectors.into_iter().next()))
    };
    let vector = match image.as_deref() {
        Some(path) => match image_vector(path, &searcher.store, &searcher) {
            Ok(vector) => Ok(Some(vector)),
            Err(error) if image_only => return Err(error),
            Err(error) => {
                eprintln!("Picture search unavailable: {error}");
                query_vector()
            }
        },
        None => query_vector(),
    }.unwrap_or_else(|error| {
        eprintln!("Keyword-only search: {error}");
        None
    });
    let encoded = started.elapsed();
    let hits = match (image_only, vector.as_deref()) {
        (true, Some(vector)) => {
            let hits = searcher.search_filtered(
                &query, Some(vector), kinds.as_ref(), extensions.as_ref(), args.number("-n").unwrap_or(10), 1.0, None, false, true, &eligibility,
            )?;
            // One or two pictures have no spread to stand out against; show the closest anyway.
            if hits.is_empty() {
                searcher.search_filtered(
                    &query, Some(vector), kinds.as_ref(), extensions.as_ref(), args.number("-n").unwrap_or(10), 0.0, None, false, true, &eligibility,
                )?
            } else { hits }
        }
        _ => searcher.search_filtered(snapx::searcher::SearchText::new(&query, plan.as_ref().is_some_and(|p| p.target.is_some())), vector.as_deref(), kinds.as_ref(), extensions.as_ref(), args.number("-n").unwrap_or(10),
                             args.z_gate(), args.word_weight(), false, false, &eligibility)?,
    };
    if vector.is_some() && searcher.vector_source() != source {
        bail!("The index changed embedding sources during the search. Try again.");
    }
    let searched = started.elapsed() - encoded;
    if args.flag("--json") {
        let rows: Vec<serde_json::Value> = hits.iter().map(|hit| cli::hit_row(hit, false)).collect();
        println!("{}", serde_json::to_string_pretty(&rows)?);
        return Ok(());
    }
    if hits.is_empty() {
        println!("{}", if image_only { "no similar pictures" } else { "no good matches" });
    }
    for (rank, hit) in hits.iter().enumerate() {
        let why: Vec<String> = [hit.z.map(|z| format!("z {z:.1}")), hit.keyword_rank.map(|rank| format!("words #{rank}"))]
            .into_iter()
            .flatten()
            .collect();
        let place = location(hit);
        let name = hit.info.get("title").filter(|title| !title.trim().is_empty()).cloned()
            .unwrap_or_else(|| file_name(&hit.path));
        let where_from = hit.info.get("notebook").filter(|place| !place.trim().is_empty()).cloned()
            .unwrap_or_else(|| tilde(&parent_folder(&hit.path)));
        println!("{}. {} {}{}   ({})", lpad(&(rank + 1).to_string(), 2), pad(hit.kind.as_str(), 10), name,
                 if place.is_empty() { String::new() } else { format!("  [{place}]") }, why.join(", "));
        println!("      {where_from}");
        if let Some(excerpt) = hit.excerpt.as_ref().filter(|excerpt| !excerpt.is_empty()) {
            println!("      “{}”", text::prefix(excerpt, 160));
        }
    }
    println!("({} vectors · {} encoder {:.2} s incl. start-up · search {:.0} ms)", searcher.vector_count(),
             if image.is_some() { "picture" } else { "query" }, encoded.as_secs_f64(),
             searched.as_secs_f64() * 1000.0);
    Ok(())
}

// MARK: Status

fn status(args: &Arguments) -> Result<()> {
    let store = args.store()?;
    let counts = store.counts()?;
    println!("index: {}", tilde(&store.file.to_string_lossy()));
    println!("vectors: {} in {} segments", number(counts.vectors), number(counts.segments));
    for kind in FileKind::ALL {
        let Some(states) = counts.by_kind_and_state.get(kind.as_str()) else { continue };
        let total: usize = states.values().sum();
        println!("  {} {}   {}", pad(kind.as_str(), 11), lpad(&number(total), 6), states_line(states));
    }
    if counts.unfinished > 0 {
        println!("long files still being read: {} ({} pages and chunks left)", number(counts.unfinished),
                 number(counts.left));
    }
    if let Some(fingerprint) = store.meta("fingerprint")? {
        println!("built with: {fingerprint}");
    }
    println!("{}", cli::engine_line());
    println!("size: {}", bytes(Store::size_of(&store.file) as f64));
    Ok(())
}

// MARK: Eval

#[derive(Deserialize)]
struct EvalFile {
    base: String,
    queries: Vec<EvalQuery>,
}

#[derive(Deserialize)]
struct EvalQuery {
    q: String,
    /// Paths relative to `base`; "path@6-12" also requires the hit to start in [6, 12] s.
    expect: Vec<String>,
    tag: Option<String>,
    kind: Option<String>,
}

#[derive(Default, Clone, Copy)]
struct Row {
    n: usize,
    at1: usize,
    at5: usize,
    at10: usize,
    mrr: f64,
}

fn evaluate(args: &Arguments) -> Result<()> {
    let file = args.positional.first().ok_or_else(|| anyhow!("which eval file?"))?;
    let eval: EvalFile = serde_json::from_slice(&std::fs::read(paths::expand(file))?)?;
    let base = paths::expand(&eval.base).to_string_lossy().into_owned();
    // "code: …" queries search the code index (with its prompt), the others the main one.
    let is_code: Vec<bool> = eval.queries.iter().map(|query| code_query::text(&query.q).is_some()).collect();
    let texts: Vec<String> = eval.queries.iter().map(|query| code_query::text(&query.q).unwrap_or(query.q.clone())).collect();
    let mut searchers: HashMap<bool, (Option<String>, Searcher)> = HashMap::new();
    let mut vectors: Vec<Option<Vec<f32>>> = vec![None; texts.len()];
    for code in is_code.iter().copied().collect::<HashSet<_>>() {
        let searcher = open_searcher(args, code, true)?;
        let indices: Vec<usize> = (0..texts.len()).filter(|index| is_code[*index] == code).collect();
        let queries: Vec<String> = indices.iter().map(|index| texts[*index].clone()).collect();
        if let Some(embedded) = query_vectors(&queries, &searcher.store, &searcher, code)? {
            for (index, vector) in indices.into_iter().zip(embedded) {
                vectors[index] = Some(vector);
            }
        }
        searchers.insert(code, (searcher.vector_source(), searcher));
    }
    let depth = args.number("-n").unwrap_or(10);
    let mut by_tag: BTreeMap<String, Row> = BTreeMap::new();
    let (mut shown, mut listed, mut folded) = (0, 0, 0); // the app's weaker-matches fold, over all queries
    for (index, query) in eval.queries.iter().enumerate() {
        let kinds = query.kind.as_deref().and_then(FileKind::parse).map(|kind| HashSet::from([kind]));
        let (source, searcher) = searchers.get_mut(&is_code[index]).expect("opened");
        let hits = searcher.search(&texts[index], vectors[index].as_deref(), kinds.as_ref(), depth, args.z_gate(),
                                   args.word_weight(), false)?;
        if vectors[index].is_some() && searcher.vector_source() != *source {
            bail!("The index changed embedding sources during evaluation. Try again.");
        }
        let strong = searcher::strong_count(&hits, 0.5);
        shown += strong;
        listed += hits.len();
        let targets: Vec<(String, Option<(f64, f64)>)> = query
            .expect
            .iter()
            .map(|entry| {
                let (path, range) = entry.split_once('@').map_or((entry.as_str(), None), |(path, range)| (path, Some(range)));
                let range = range.and_then(|range| {
                    let bounds: Vec<f64> = range.split('-').filter_map(|bound| bound.parse().ok()).collect();
                    (bounds.len() == 2).then(|| (bounds[0], bounds[1]))
                });
                (format!("{base}/{path}"), range)
            })
            .collect();
        // A place to be at: a page or moment starts in the range; a stretch of code overlaps it (its lines or cells).
        let at = |hit: &SearchHit, (low, high): (f64, f64)| -> bool {
            let Some(loc) = hit.loc else { return false };
            if matches!(hit.segment, SegmentKind::Lines | SegmentKind::Cells) {
                return loc <= high && hit.loc_end.unwrap_or(loc) >= low;
            }
            (low..=high).contains(&loc)
        };
        let rank = hits
            .iter()
            .position(|hit| {
                targets.iter().any(|(path, range)| hit.path == *path && range.map_or(true, |range| at(hit, range)))
            })
            .map(|position| position + 1);
        if rank.is_some_and(|rank| rank > strong) {
            folded += 1;
        }
        let tag = query.tag.clone().unwrap_or_else(|| "all".into());
        for key in [tag.clone(), "ALL".to_string()].into_iter().collect::<HashSet<_>>() {
            let row = by_tag.entry(key).or_default();
            row.n += 1;
            if let Some(rank) = rank {
                row.at1 += usize::from(rank <= 1);
                row.at5 += usize::from(rank <= 5);
                row.at10 += usize::from(rank <= 10);
                row.mrr += 1.0 / rank as f64;
            }
        }
        let top = hits
            .first()
            .map(|hit| {
                let place = location(hit);
                let mut name = file_name(&hit.path);
                if !place.is_empty() {
                    use std::fmt::Write as _;
                    write!(&mut name, " [{place}]").unwrap();
                }
                name
            })
            .unwrap_or_else(|| "-".into());
        let rank_text = rank.map(|rank| lpad(&format!("#{rank}"), 4)).unwrap_or_else(|| "miss".into());
        println!("{rank_text}  {} {} top: {top}", pad(&tag, 11), pad(&format!("“{}”", query.q), 42));
    }
    println!();
    println!("{} {}  {}  {}  {}  {}", pad("tag", 12), lpad("n", 3), lpad("R@1", 5), lpad("R@5", 5), lpad("R@10", 5),
             lpad("MRR", 5));
    let mut rows: Vec<(&String, &Row)> = by_tag.iter().collect();
    rows.sort_by_key(|(tag, _)| if *tag == "ALL" { "~".to_string() } else { (*tag).clone() });
    for (tag, row) in rows {
        let n = row.n as f64;
        println!("{} {}  {:5.2}  {:5.2}  {:5.2}  {:5.2}", pad(tag, 12), lpad(&row.n.to_string(), 3), row.at1 as f64 / n,
                 row.at5 as f64 / n, row.at10 as f64 / n, row.mrr / n);
    }
    let count = eval.queries.len().max(1) as f64;
    println!("weaker-matches fold (below 0.5× the top score): {:.1} of {:.1} results shown per query; {folded} \
              expected {} folded", shown as f64 / count, listed as f64 / count,
             if folded == 1 { "answer" } else { "answers" });
    Ok(())
}

// MARK: Quick

fn quick_command(args: &Arguments) -> Result<()> {
    let query = args.positional.join(" ");
    let rates = quick::rates::Rates::load_or_fetch(&quick::rates::default_path());
    let reply = quick::reply(
        &query,
        rates.as_ref().map(|rates| &rates.rates),
        &std::collections::HashMap::new(),
    );
    if args.flag("--json") {
        println!("{}", serde_json::to_string(&reply)?);
    } else if let Some(suggestion) = reply.suggestions.first() {
        println!("{}", suggestion.title);
        println!("{}", suggestion.subtitle);
    } else {
        println!("no quick command");
    }
    Ok(())
}

// MARK: Launcher

fn launcher_command(args: &Arguments) -> Result<()> {
    let query = args.positional.join(" ");
    let launcher = quick::launcher::Launcher::from_environment();
    let reply = launcher.suggest_headless(&query);
    if args.flag("--json") {
        println!("{}", serde_json::to_string(&reply)?);
    } else {
        for (index, row) in reply.rows.iter().enumerate() {
            println!("{}\t{}\t{}", index + 1, row.title, row.subtitle);
        }
        if reply.rows.is_empty() {
            println!("no matches");
        }
    }
    if args.flag("--run") && quick::resource::parse_query(&query).is_none() {
        if let Some(row) = reply.rows.first() {
            if let quick::launcher::Action::OmarchyMenu { id, .. } = &row.action {
                anyhow::ensure!(quick::omarchy::confirmation(id).is_none(),
                    "This Omarchy action requires confirmation in the launcher");
            }
            launcher.execute(&row.action)?;
        }
    }
    Ok(())
}

// MARK: Main

fn main() {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let Some(command) = raw.first().filter(|command| !["-h", "--help", "help"].contains(&command.as_str())) else {
        println!("{}", usage());
        return;
    };
    let result = Arguments::parse(&raw[1..]).and_then(|args| {
        // Each process that opens the index holds its own shared
        // lock. Maintenance uses an exclusive nonblocking lock in its command.
        let _access = if ["index", "faces", "search", "status", "eval", "index-service", "serve"].contains(&command.as_str()) {
            Some(snapx::index_access::shared()?)
        } else { None };
        match command.as_str() {
        "estimate" => estimate(&args).map(|_| 0),
        "index" => index(&args).map(|_| 0),
        "faces" => cli::faces::run(&args).map(|_| 0),
        "search" => search(&args).map(|_| 0),
        "status" => status(&args).map(|_| 0),
        "doctor" => cli::doctor::run(&args),
        "eval" => evaluate(&args).map(|_| 0),
        "database" => cli::database::run(&args).map(|_| 0),
        "backup" => cli::backup::run(&args).map(|_| 0),
        "index-service" => cli::index_service::serve(&args),
        "worker" => Ok(cli::worker::serve(&args)),
        "emoji-worker" => Ok(cli::emoji::serve()),
        "serve" => Ok(cli::serve::serve(&args)),
        "mcp" => Ok(cli::mcp::serve(&args)),
        "quick" => quick_command(&args).map(|_| 0),
        "launcher" => launcher_command(&args).map(|_| 0),
        _ => {
            println!("{}", usage());
            Ok(2)
        }
        }
    });
    match result {
        Ok(code) => std::process::exit(code),
        Err(error) => {
            if command == "doctor" {
                if raw.iter().any(|arg| arg == "--json") {
                    println!("{}", serde_json::to_string(&snapx::diagnostics::DiagnosticReport::invalid_arguments("cli",error.to_string())).expect("diagnostic report serializes"));
                } else {eprintln!("error: {error}");}
                std::process::exit(2);
            }
            eprintln!("error: {error}");
            std::process::exit(1);
        }
    }
}
