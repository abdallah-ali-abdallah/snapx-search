use super::*;
use snapx::crawler::Candidate;
use snapx::embed::{Embedding, WorkerError, WorkerInfo};
use snapx::model::Modality;

#[derive(Default)]
struct Calls {
    batches: Vec<Vec<String>>,
    closed: usize,
    fail: bool,
    empty: bool,
}

struct Encoder {
    calls: Arc<Mutex<Calls>>,
    info: WorkerInfo,
}

impl Embedder for Encoder {
    fn info(&self) -> &WorkerInfo {
        &self.info
    }
    fn embed_texts(&mut self, texts: &[String]) -> Result<Vec<Vec<f32>>, WorkerError> {
        let mut calls = self.calls.lock().unwrap();
        calls.batches.push(texts.to_vec());
        if calls.fail {
            return Err(WorkerError::Failed("fixture failure".into()));
        }
        if calls.empty {
            return Ok(Vec::new());
        }
        Ok(texts.iter().map(|_| vec![1.0, 0.0]).collect())
    }
    fn embed_images(&mut self, _: &[String], _: u32) -> Result<Vec<Embedding>, WorkerError> {
        unreachable!("text fixture")
    }
    fn embed_audio(&mut self, _: &[String]) -> Result<Vec<Embedding>, WorkerError> {
        unreachable!("text fixture")
    }
    fn close(&mut self) {
        self.calls.lock().unwrap().closed += 1;
    }
}

fn service(directory: &Path) -> (Service, Arc<Mutex<Calls>>) {
    let calls = Arc::new(Mutex::new(Calls::default()));
    let encoder = Encoder {
        calls: calls.clone(),
        info: WorkerInfo {
            model: "fixture".into(),
            revision: "1".into(),
            runtime: "test".into(),
            dtype: "f32".into(),
            dim: 2,
            text_only: true,
            load_seconds: None,
        },
    };
    let inbox = Arc::new((Mutex::new(Inbox::default()), Condvar::new()));
    let mut service = Service::new(directory.into(), 600.0, inbox);
    service.encoder = Some(Box::new(encoder));
    (service, calls)
}

fn next_request(service: &mut Service) -> Value {
    match service.next().unwrap() {
        Work::Request(request) => request,
        Work::Decision(_) => panic!("expected a foreground request"),
    }
}

fn add_file(service: &mut Service, path: &Path, kind: FileKind, state: &str) -> i64 {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, "needle passage").unwrap();
    let store = &service.main_searcher().unwrap().unwrap().store;
    let id = store
        .insert(&Candidate {
            path: path.to_str().unwrap().into(),
            kind,
            size: 14,
            mtime: 1.0,
            inode: 0,
            device: 0,
        })
        .unwrap();
    store
        .add_segment(
            id,
            snapx::model::SegmentKind::Chunk,
            Modality::None,
            Some(1.0),
            None,
            Some("needle passage"),
            Some("needle passage"),
            None,
        )
        .unwrap();
    store.finish(id, state, None, &Default::default()).unwrap();
    id
}

#[test]
fn configure_replaces_scope_and_normalizes_excluded_types() {
    let directory = tempfile::tempdir().unwrap();
    let (mut service, _) = service(directory.path());
    assert_eq!(
        service
            .handle(
                &json!({"op": "configure", "roots": ["/a"], "skipped": ["/a/private"],
        "types": ["PDF"], "code_roots": ["/repo"], "code_skipped": ["/repo/build"]})
            )
            .unwrap(),
        json!({"ok": true})
    );
    assert!(service.configured);
    assert_eq!(service.roots, ["/a"]);
    assert_eq!(service.skipped, ["/a/private"]);
    assert_eq!(service.types, HashSet::from(["pdf".into()]));
    assert_eq!(service.code_roots, ["/repo"]);
    assert_eq!(service.code_skipped, ["/repo/build"]);
    service.handle(&json!({"op": "configure"})).unwrap();
    assert!(service.roots.is_empty() && service.types.is_empty() && service.code_roots.is_empty());
}

#[test]
fn empty_and_unavailable_code_searches_do_not_start_the_encoder() {
    let directory = tempfile::tempdir().unwrap();
    let (mut service, calls) = service(directory.path());
    for query in ["", "code: needle", "note:"] {
        let reply = service.search(&json!({"query": query})).unwrap();
        assert_eq!(reply["hits"], json!([]));
        assert_eq!(reply["meaning"], false);
    }
    assert!(calls.lock().unwrap().batches.is_empty());
    assert!(!directory.path().join(store::CODE_FILE).exists());
}

#[test]
fn keyword_search_enforces_scope_exclusions_and_file_existence() {
    let directory = tempfile::tempdir().unwrap();
    let (mut service, _) = service(directory.path());
    let visible = directory.path().join("root/a.txt");
    let skipped = directory.path().join("root/private/b.txt");
    let excluded = directory.path().join("root/c.pdf");
    let outside = directory.path().join("outside/d.txt");
    let deleted = directory.path().join("root/deleted.txt");
    for path in [&visible, &skipped, &excluded, &outside, &deleted] {
        add_file(&mut service, path, FileKind::Doc, "done");
    }
    std::fs::remove_file(deleted).unwrap();
    service.main_searcher().unwrap().unwrap().reload().unwrap();
    service
        .handle(
            &json!({"op": "configure", "roots": [directory.path().join("root")],
        "skipped": [directory.path().join("root/private")], "types": ["PDF"]}),
        )
        .unwrap();
    let reply = service
        .search(&json!({"query": "needle", "meaning": false}))
        .unwrap();
    let paths: Vec<_> = reply["hits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|hit| hit["path"].as_str().unwrap())
        .collect();
    assert_eq!(paths, [visible.to_str().unwrap()]);
}

#[test]
fn extension_facets_are_computed_before_the_selected_extension_filter() {
    let directory = tempfile::tempdir().unwrap();
    let (mut service, _) = service(directory.path());
    for name in ["a.txt", "b.md"] {
        add_file(
            &mut service,
            &directory.path().join(name),
            FileKind::Doc,
            "done",
        );
    }
    service.main_searcher().unwrap().unwrap().reload().unwrap();
    let reply = service.search(&json!({"query": "needle", "meaning": false, "extensions": [".TXT"], "extension_facets": true})).unwrap();
    assert_eq!(reply["hits"].as_array().unwrap().len(), 1);
    assert_eq!(reply["available_extensions"], json!(["md", "txt"]));
}

#[test]
fn indexed_extension_facets_scan_beyond_hits_empty_queries_and_metadata_limits_without_encoder() {
    let directory=tempfile::tempdir().unwrap();let(mut service,calls)=service(directory.path());
    for number in 0..45 {add_file(&mut service,&directory.path().join(format!("files/{number}.TXT")),FileKind::Doc,"done");}
    let rare=directory.path().join("files/not-searchable.CUSTOM");let id=add_file(&mut service,&rare,FileKind::Doc,"pending");
    service.main_searcher().unwrap().unwrap().store.db.execute("DELETE FROM fts WHERE rowid IN (SELECT id FROM segments WHERE file=?1)",[id]).unwrap();
    service.main_searcher().unwrap().unwrap().store.db.execute("DELETE FROM segments WHERE file=?1",[id]).unwrap();std::fs::remove_file(&rare).unwrap();
    add_file(&mut service,&directory.path().join("files/audio.FLAC"),FileKind::Audio,"done");
    let caps=service.handle(&json!({"op":"capabilities"})).unwrap();assert_eq!(caps["protocol"], json!(snapx::protocol::PROTOCOL_VERSION));assert!(caps["features"].as_array().unwrap().contains(&json!("indexed_extension_facets_v1")));
    let indexed=service.handle(&json!({"op":"extensions","query":"does not match anything","extensions":["txt"],"limit":1})).unwrap();assert_eq!(indexed,json!({"available_extensions":["custom","flac","txt"],"code":false,"notes":false}));
    let empty=service.handle(&json!({"op":"search","query":"","extension_facets":true,"extensions":["txt"]})).unwrap();assert_eq!(empty["hits"],json!([]));assert_eq!(empty["available_extensions"],indexed["available_extensions"]);
    let words=service.handle(&json!({"op":"search","query":"needle","meaning":false,"limit":1,"extension_facets":true,"extensions":["txt"]})).unwrap();assert_eq!(words["hits"].as_array().unwrap().len(),1);assert_eq!(words["available_extensions"],indexed["available_extensions"]);
    let metadata=service.handle(&json!({"op":"search","mode":"metadata","limit":1,"extension_facets":true,"extensions":["txt"]})).unwrap();assert_eq!(metadata["hits"].as_array().unwrap().len(),1);assert_eq!(metadata["available_extensions"],indexed["available_extensions"]);
    assert!(!service.main_searcher().unwrap().unwrap().vectors_loaded());assert!(calls.lock().unwrap().batches.is_empty());assert!(!service.want_encoder);
}

#[test]
fn extension_operation_uses_main_code_note_target_and_document_override_with_configured_scope() {
    let directory=tempfile::tempdir().unwrap();let(mut service,calls)=service(directory.path());
    let main=directory.path().join("main");let repo=directory.path().join("repo");
    add_file(&mut service,&main.join("report.PDF"),FileKind::Pdf,"done");add_file(&mut service,&main.join("note.MD"),FileKind::Note,"done");add_file(&mut service,&main.join("private/secret.HIDDEN"),FileKind::Doc,"done");
    let chosen=main.join("private/chosen/open.JSON");let chosen_id=add_file(&mut service,&chosen,FileKind::Doc,"done");
    let code=Store::open(directory.path(),store::CODE_FILE).unwrap();
    for (path,id) in [(repo.join("module.RS"),90),(repo.join("build/generated.O"),91)] {code.db.execute("INSERT INTO files(id,path,kind,size,mtime,inode,device,state) VALUES(?1,?2,'code',10,1,0,0,'done')",rusqlite::params![id,path.to_str().unwrap()]).unwrap();}drop(code);
    service.handle(&json!({"op":"configure","roots":[main,chosen.parent().unwrap()],"skipped":[main.join("private")],"types":["PDF"],"code_roots":[repo],"code_skipped":[repo.join("build")]})).unwrap();
    let normal=service.handle(&json!({"op":"extensions"})).unwrap();assert_eq!(normal["available_extensions"],json!(["json","md"]));
    let notes=service.handle(&json!({"op":"extensions","query":"note: unrelated text"})).unwrap();assert_eq!(notes,json!({"available_extensions":["md"],"code":false,"notes":true}));
    let code=service.handle(&json!({"op":"extensions","query":"code: unrelated text"})).unwrap();assert_eq!(code,json!({"available_extensions":["rs"],"code":true,"notes":false}));
    let overridden=service.handle(&json!({"op":"extensions","query":"code: unrelated text","document_scope":true,"kinds":["note"]})).unwrap();assert_eq!(overridden,json!({"available_extensions":["md"],"code":false,"notes":false}));
    service.main_searcher().unwrap().unwrap().store.db.execute("UPDATE files SET size=20,mtime=90000 WHERE id=?1",[chosen_id]).unwrap();
    let filtered=service.handle(&json!({"op":"extensions","filters":{"version":1,"folders":[chosen.parent().unwrap()],"size":{"min_bytes":20,"max_bytes":20},"modified":{"from":"1970-01-02T00:00:00Z","before":"1970-01-03T00:00:00Z"}}})).unwrap();assert_eq!(filtered["available_extensions"],json!(["json"]));
    service.handle(&json!({"op":"configure","roots":[],"code_roots":[]})).unwrap();for query in ["","code: unused"] {let reply=service.handle(&json!({"op":"extensions","query":query})).unwrap();assert_eq!(reply["available_extensions"],json!([]));}
    assert!(calls.lock().unwrap().batches.is_empty());assert!(service.code_searcher.as_ref().is_some_and(|searcher| !searcher.vectors_loaded()));
}

#[test]
fn extension_operation_validates_new_filters_before_opening_an_index_and_reports_missing_code_index() {
    let directory=tempfile::tempdir().unwrap();let(mut service,calls)=service(directory.path());
    for filters in [json!(null),json!({"version":2}),json!({"version":1,"size":{"min_bytes":null}}),json!({"version":1,"folders":null})] {assert!(service.handle(&json!({"op":"extensions","query":"code: unused","filters":filters})).is_err());}
    assert!(service.searcher.is_none());assert!(service.code_searcher.is_none());
    assert_eq!(service.handle(&json!({"op":"extensions","query":"code: unused"})).unwrap(),json!({"available_extensions":[],"code":true,"notes":false}));
    assert!(!directory.path().join(store::CODE_FILE).exists());assert!(calls.lock().unwrap().batches.is_empty());
}

#[test]
fn note_prefix_filters_notes_and_document_scope_treats_it_as_plain_text() {
    let directory = tempfile::tempdir().unwrap();
    let (mut service, _) = service(directory.path());
    add_file(
        &mut service,
        &directory.path().join("note.md"),
        FileKind::Note,
        "done",
    );
    add_file(
        &mut service,
        &directory.path().join("doc.txt"),
        FileKind::Doc,
        "done",
    );
    service.main_searcher().unwrap().unwrap().reload().unwrap();
    let reply = service
        .search(&json!({"query": "note: needle", "meaning": false}))
        .unwrap();
    assert_eq!(reply["notes"], true);
    assert_eq!(reply["hits"].as_array().unwrap().len(), 1);
    assert_eq!(reply["hits"][0]["kind"], "note");
    let reply = service
        .search(&json!({"query": "note: needle", "meaning": false, "document_scope": true}))
        .unwrap();
    assert_eq!(reply["notes"], false);
    assert_eq!(reply["hits"].as_array().unwrap().len(), 2);
}

#[test]
fn text_and_unknown_operations_return_precise_errors() {
    let directory = tempfile::tempdir().unwrap();
    let (mut service, _) = service(directory.path());
    assert!(service
        .handle(&json!({"op": "text"}))
        .unwrap_err()
        .to_string()
        .contains("which segment?"));
    assert_eq!(
        service
            .handle(&json!({"op": "text", "segment": 99, "code": true}))
            .unwrap(),
        json!({"text": null})
    );
    assert!(service
        .handle(&json!({"op": "mystery"}))
        .unwrap_err()
        .to_string()
        .contains("unknown op mystery"));
    assert!(service
        .handle(&json!({}))
        .unwrap_err()
        .to_string()
        .contains("unknown op nil"));
}

#[test]
fn rank_bounds_passage_count_and_unicode_length_before_embedding() {
    let directory = tempfile::tempdir().unwrap();
    let (mut service, calls) = service(directory.path());
    let texts = vec!["م".repeat(1200); 405];
    let reply = service
        .rank(&json!({"query": "code: retry", "texts": texts}))
        .unwrap();
    assert_eq!(reply["scores"].as_array().unwrap().len(), 400);
    let calls = calls.lock().unwrap();
    assert_eq!(calls.batches[0].len(), 401);
    assert_eq!(calls.batches[0][0], prompts::code_query("retry"));
    assert_eq!(
        calls.batches[0][1],
        prompts::document(None, &"م".repeat(1000))
    );
}

#[test]
fn rank_reuses_complete_requests_and_reembeds_changed_or_reordered_inputs() {
    let directory = tempfile::tempdir().unwrap();
    let (mut service, calls) = service(directory.path());
    let request = json!({"query":"needle","texts":["first","second","first"]});
    assert_eq!(service.rank(&request).unwrap(), json!({"scores":[1.0,1.0,1.0]}));
    assert_eq!(service.rank(&request).unwrap(), json!({"scores":[1.0,1.0,1.0]}));

    let reordered = json!({"query":"needle","texts":["second","first","first"]});
    service.rank(&reordered).unwrap();
    let new_query = json!({"query":"another needle","texts":["first","second","first"]});
    service.rank(&new_query).unwrap();
    let calls = calls.lock().unwrap();
    assert_eq!(calls.batches.len(), 3);
    assert_eq!(calls.batches[0], [
        prompts::query("needle"),
        prompts::document(None, "first"),
        prompts::document(None, "second"),
        prompts::document(None, "first"),
    ]);
    assert_eq!(calls.batches[1][1], prompts::document(None, "second"));
    assert_eq!(calls.batches[2][0], prompts::query("another needle"));
    drop(calls);

    service.release_all();
    assert!(service.preview_scores.entries.is_empty());
}

#[test]
fn preview_cache_evicts_to_stay_within_its_byte_budget() {
    let mut cache = PreviewScores::default();
    let size = PreviewScores::MAX_BYTES / 2;
    let old = vec!["a".repeat(size)];
    let new = vec!["b".repeat(size)];
    cache.insert(old.clone(), vec![1.0]);
    cache.insert(new.clone(), vec![1.0]);
    assert!(!cache.entries.contains_key(old.as_slice()));
    assert!(cache.entries.contains_key(new.as_slice()));
    assert!(cache.bytes <= PreviewScores::MAX_BYTES);
}

#[test]
fn newer_preview_skips_queued_ranks_and_preserves_legacy_and_scope_order() {
    let directory = tempfile::tempdir().unwrap();
    let (mut service, _) = service(directory.path());
    {
        let mut inbox = service.inbox.0.lock().unwrap();
        for request in [
            json!({"id":1,"op":"rank","preview_generation":6}),
            json!({"id":2,"op":"configure"}),
            json!({"op":"invalidate_preview","preview_generation":7}),
            json!({"id":3,"op":"rank"}),
            json!({"id":4,"op":"search","query":"fresh","meaning":false}),
            json!({"id":5,"op":"rank","preview_generation":7}),
            json!({"id":6,"op":"rank","preview_generation":6}),
        ] {
            enqueue(&mut inbox, request);
        }
        inbox.closed = true;
    }
    for id in 2..=5 {
        assert_eq!(next_request(&mut service)["id"], id);
    }
    assert!(service.next().is_none());
}

#[test]
fn empty_rank_inputs_do_not_embed_and_encoder_errors_propagate() {
    let directory = tempfile::tempdir().unwrap();
    let (mut service, calls) = service(directory.path());
    for request in [
        json!({"query": " ", "texts": ["passage"]}),
        json!({"query": "needle", "texts": []}),
    ] {
        assert_eq!(service.rank(&request).unwrap(), json!({"scores": []}));
    }
    assert!(calls.lock().unwrap().batches.is_empty());
    calls.lock().unwrap().fail = true;
    assert!(service
        .rank(&json!({"query": "needle", "texts": ["passage"]}))
        .unwrap_err()
        .to_string()
        .contains("fixture failure"));
}

#[test]
fn query_cache_reuses_vectors_and_evicts_the_oldest_after_256_entries() {
    let directory = tempfile::tempdir().unwrap();
    let (mut service, calls) = service(directory.path());
    service.main_searcher().unwrap();
    for index in 0..257 {
        assert_eq!(
            service
                .query_vector(&format!("query-{index}"), false)
                .unwrap(),
            Some(vec![1.0, 0.0])
        );
    }
    assert_eq!(service.cache.len(), 256);
    assert!(!service.cache.contains_key("query-0"));
    assert_eq!(
        service.query_vector("query-256", false).unwrap(),
        Some(vec![1.0, 0.0])
    );
    assert_eq!(calls.lock().unwrap().batches.len(), 257);
}

#[test]
fn incompatible_index_source_and_empty_embedding_do_not_enter_the_cache() {
    let directory = tempfile::tempdir().unwrap();
    let (mut service, calls) = service(directory.path());
    service.main_searcher().unwrap();
    let info = service.encoder.as_ref().unwrap().info().clone();
    // Simulate an index built by another model: the snapshot reads the meta row and refreshes.
    service.searcher.as_mut().unwrap().store.set_meta("vector_source", Some("other model")).unwrap();
    service.searcher.as_mut().unwrap().reload_if_changed().unwrap();
    assert_eq!(service.query_vector("needle", false).unwrap(), None);
    assert!(calls.lock().unwrap().batches.is_empty());
    service.searcher.as_mut().unwrap().store.set_meta("vector_source", None).unwrap();
    service.searcher.as_mut().unwrap().reload_if_changed().unwrap();
    calls.lock().unwrap().empty = true;
    assert_eq!(service.query_vector("needle", false).unwrap(), None);
    assert!(service.cache.is_empty());
    calls.lock().unwrap().empty = false;
    assert!(service.query_vector("previously cached", false).unwrap().is_some());
    service.searcher.as_mut().unwrap().store.set_meta("vector_source", Some("other model")).unwrap();
    service.handle(&json!({"op": "reload"})).unwrap();
    assert!(service.encoder.is_none());
    assert!(service.cache.is_empty());
    service.encoder = Some(Box::new(Encoder { calls, info }));
    assert_eq!(service.query_vector("previously cached", false).unwrap(), None);
}

#[test]
fn release_is_idempotent_and_reloads_vectors_only_when_requested() {
    let directory = tempfile::tempdir().unwrap();
    let (mut service, calls) = service(directory.path());
    service.main_searcher().unwrap().unwrap().reload().unwrap();
    service.release_all();
    service.release_all();
    assert_eq!(calls.lock().unwrap().closed, 1);
    assert!(service.encoder.is_none());
    assert!(!service.searcher.as_ref().unwrap().vectors_loaded());
    assert_eq!(
        service.handle(&json!({"op": "reload"})).unwrap(),
        json!({"ok": true})
    );
    assert!(!service.searcher.as_ref().unwrap().vectors_loaded());
}

#[test]
fn reload_reopens_a_replaced_index_and_drops_a_removed_code_index() {
    let directory = tempfile::tempdir().unwrap();
    let mut open = service(directory.path()).0;
    let old_path = directory.path().join("old.txt");
    add_file(&mut open, &old_path, FileKind::Doc, "done");
    open.main_searcher().unwrap().unwrap().reload().unwrap();
    let code = Store::open(directory.path(), store::CODE_FILE).unwrap();
    drop(code);
    assert!(open.code_searcher_if_any().unwrap().is_some());

    let replacement_dir = directory.path().join("replacement");
    let replacement_path = directory.path().join("new.txt");
    let mut replacement = service(&replacement_dir).0;
    add_file(&mut replacement, &replacement_path, FileKind::Doc, "done");
    drop(replacement);
    // A standalone database replacement requires the old WAL to be empty.
    open.searcher.as_ref().unwrap().store.db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)").unwrap();
    std::fs::rename(replacement_dir.join(store::MAIN_FILE), directory.path().join(store::MAIN_FILE)).unwrap();
    std::fs::remove_file(directory.path().join(store::CODE_FILE)).unwrap();
    assert_eq!(open.handle(&json!({"op": "reload"})).unwrap(), json!({"ok": true}));
    assert!(open.searcher.as_ref().unwrap().vectors_loaded());
    assert!(open.code_searcher_if_any().unwrap().is_none());
    let reply = open.handle(&json!({"op": "search", "query": "needle", "meaning": false})).unwrap();
    let paths: Vec<_> = reply["hits"].as_array().unwrap().iter().filter_map(|hit| hit["path"].as_str()).collect();
    assert_eq!(paths, [replacement_path.to_str().unwrap()]);
}

#[test]
fn root_summaries_count_partial_failed_pending_and_skipped_files_separately() {
    let directory = tempfile::tempdir().unwrap();
    let (mut service, _) = service(directory.path());
    service.roots = vec![directory.path().to_str().unwrap().into()];
    for state in ["done", "partial", "failed", "pending", "skipped"] {
        add_file(
            &mut service,
            &directory.path().join(format!("{state}.txt")),
            FileKind::Doc,
            state,
        );
    }
    let summary = service.root_summaries(false).unwrap().remove(0);
    for (key, count) in [
        ("files", 5),
        ("indexed", 2),
        ("unfinished", 1),
        ("pending", 1),
        ("failed", 1),
        ("skipped", 1),
    ] {
        assert_eq!(summary[key], count, "{key}");
    }
    assert_eq!(summary["kinds"]["doc"], 5);
    assert_eq!(summary["missing"], false);
}

#[test]
fn answer_validates_question_and_model_before_retrieval() {
    let directory = tempfile::tempdir().unwrap();
    let (mut service, calls) = service(directory.path());
    assert_eq!(
        service
            .answer(&json!({"query": " "}))
            .unwrap_err()
            .to_string(),
        "enter a question"
    );
    assert_eq!(
        service
            .answer(&json!({"query": "needle", "endpoint": "http://127.0.0.1:1"}))
            .unwrap_err()
            .to_string(),
        "choose a model"
    );
    assert!(calls.lock().unwrap().batches.is_empty());
    let reply = service.answer(&json!({"query": "needle", "model": "fixture", "meaning": false, "endpoint": "http://127.0.0.1:1"})).unwrap();
    assert_eq!(reply["sources"], json!([]));
    assert!(reply["answer"]
        .as_str()
        .unwrap()
        .contains("couldn't find indexed passages"));
}

#[test]
fn closed_inbox_drains_pending_requests_and_then_returns_none() {
    let directory = tempfile::tempdir().unwrap();
    let (mut service, _) = service(directory.path());
    {
        let mut inbox = service.inbox.0.lock().unwrap();
        inbox.closed = true;
        inbox.queue.extend([
            json!({"op": "search", "query": "first", "meaning": false}),
            json!({"op": "search", "query": "first", "meaning": true}),
            json!({"op": "quit"}),
        ]);
    }
    // The immediate keyword pass must survive the later semantic pass for the same query.
    assert_eq!(next_request(&mut service)["meaning"], false);
    assert_eq!(next_request(&mut service)["meaning"], true);
    assert_eq!(next_request(&mut service)["op"], "quit");
    assert!(service.next().is_none());
}

#[test]
fn metadata_filter_capabilities_strict_ingress_and_no_encoder_browse() {
    let directory=tempfile::tempdir().unwrap();
    let (mut service,calls)=service(directory.path());
    let caps=service.handle(&json!({"op":"capabilities"})).unwrap();
    assert!(caps["features"].as_array().unwrap().contains(&json!("metadata_filters_v1")));
    for request in [json!({"op":"search","filters":null}),json!({"op":"search","filters":{"version":2}}),
        json!({"op":"search","filters":{"version":1,"size":{"min_bytes":null}}}),json!({"op":"search","mode":"typo"}),
        json!({"op":"search","mode":"metadata","query":"needle"}),json!({"op":"search","mode":"metadata","image":"x.png"})] {
        assert!(service.handle(&request).is_err(),"{request}");
    }
    assert!(service.searcher.is_none());
    let path=directory.path().join("files/report.pdf");
    add_file(&mut service,&path,FileKind::Pdf,"done");
    let reply=service.handle(&json!({"op":"search","query":"","mode":"metadata","filters":{"version":1,"folders":[path.parent().unwrap()]}})).unwrap();
    assert_eq!(reply["hits"].as_array().unwrap().len(),1);
    assert!(reply["hits"][0]["segment_id"].is_null());assert_eq!(reply["meaning"],false);
    assert!(calls.lock().unwrap().batches.is_empty());
    service.handle(&json!({"op":"configure","roots":[]})).unwrap();
    let reply=service.handle(&json!({"op":"search","mode":"metadata"})).unwrap();assert_eq!(reply["hits"],json!([]));
}

#[test]
fn filter_generation_changes_supersede_old_meaning_work_but_preserve_two_pass_delivery() {
    let directory=tempfile::tempdir().unwrap();let (mut service,_)=service(directory.path());
    let words=json!({"id":1,"op":"search","query":"needle","meaning":false,"filters":{"version":1,"folders":["/A"]}});
    let meaning=json!({"id":2,"op":"search","query":"needle","meaning":true,"filters":{"version":1,"folders":["/A"]}});
    {let mut inbox=service.inbox.0.lock().unwrap();inbox.queue=VecDeque::from([words.clone(),meaning.clone()]);inbox.closed=true;}
    assert_eq!(next_request(&mut service),words);assert_eq!(next_request(&mut service),meaning);
    let changed=json!({"id":3,"op":"search","query":"needle","meaning":false,"filters":{"version":1,"folders":["/B"]}});
    {let mut inbox=service.inbox.0.lock().unwrap();inbox.queue=VecDeque::from([meaning,changed.clone()]);}
    assert_eq!(next_request(&mut service),changed);assert!(service.next().is_none());
}
