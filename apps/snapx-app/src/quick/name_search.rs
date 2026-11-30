//! Fast metadata-only name search for the desktop launcher.
//!
//! A snapshot is built off the UI thread and kept in memory; it is separate from
//! the content index so even an empty directory can be found. No file is opened.
use std::{collections::HashSet, path::PathBuf, sync::{Arc, mpsc, atomic::{AtomicU64, Ordering}}, time::{Duration, Instant}};
use crate::{folders, protocol::SearchScope, rules, text};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit { pub path: String, pub directory: bool }

struct Entry { hit: Hit, name: String, mask: u64, expected_path: PathBuf }
#[derive(Default)]
pub struct Index { entries: Vec<Entry>, files: usize, folders: usize }

fn normalize(value: &str) -> String { text::normalized(value).to_lowercase() }
/// Only a complete normalized basename is exact; prefixes and fuzzy matches do
/// not acquire the stronger ordering reserved for an explicit name lookup.
pub fn exact_basename(query: &str, path: &str) -> bool {
    let query=normalize(query.trim());
    !query.is_empty() && PathBuf::from(path).file_name().and_then(|name|name.to_str())
        .is_some_and(|name|normalize(name)==query)
}
fn character_mask(value: &str) -> u64 {
    value.chars().fold(0, |mask,c| mask | (1u64 << ((c as u32) % 64)))
}
struct Term<'a> { text: &'a str, chars: Vec<char>, mask: u64 }
impl<'a> Term<'a> {
    fn new(text: &'a str) -> Self { Self { text, chars: text.chars().collect(), mask: character_mask(text) } }
}

impl Index {
    /// Walk only configured roots; never follow symlinks, hidden entries, excluded
    /// directories or secret names. Files need not be supported by the content index.
    pub fn build(scope: &SearchScope) -> Self {
        Self::build_inner(scope,None)
    }
    fn build_inner(scope: &SearchScope, cancel: Option<(&AtomicU64,u64)>) -> Self {
        let mut entries = Vec::new();
        let mut paths = HashSet::new();
        let real_roots: Vec<String> = scope.roots.iter().map(|p| folders::real_path(p)).collect();
        let real_skips: Vec<String> = scope.skipped.iter().map(|p| folders::real_path(p)).collect();
        let excluded: HashSet<String> = scope.types.iter().flat_map(|s| s.split(','))
            .map(|s| s.trim().trim_start_matches('.').to_lowercase()).collect();
        for root in &scope.roots {
            if cancel.is_some_and(|(epoch,id)|epoch.load(Ordering::Relaxed)!=id) {return Self::default();}
            let root_path = PathBuf::from(root);
            if !root_path.is_absolute() || !root_path.is_dir() { continue; }
            let Ok(real_root) = std::fs::canonicalize(&root_path) else { continue };
            if let Some(name) = root_path.file_name().and_then(|name| name.to_str()) {
                if !name.starts_with('.') && !rules::is_secret(name) && paths.insert(root.clone()) {
                    let name=normalize(name);
                    entries.push(Entry { hit: Hit { path: root.clone(), directory: true }, mask: character_mask(&name), name, expected_path: real_root.clone() });
                }
            }
            let mut stack = vec![root_path.clone()];
            while let Some(dir) = stack.pop() {
                if cancel.is_some_and(|(epoch,id)|epoch.load(Ordering::Relaxed)!=id) {return Self::default();}
                let Ok(relative) = dir.strip_prefix(&root_path) else { continue };
                if std::fs::canonicalize(&dir).ok().as_deref()!=Some(real_root.join(relative).as_path()) { continue; }
                let Ok(children) = std::fs::read_dir(&dir) else { continue };
                for (n,child) in children.flatten().enumerate() {
                    if n%64==0 && cancel.is_some_and(|(epoch,id)|epoch.load(Ordering::Relaxed)!=id) {return Self::default();}
                    let Some(name) = child.file_name().to_str().map(str::to_string) else { continue };
                    if name.starts_with('.') || rules::is_secret(&name) { continue; }
                    let Ok(kind) = child.file_type() else { continue };
                    if !kind.is_dir() && !kind.is_file() { continue; }
                    let path = child.path();
                    let Some(path_text) = path.to_str() else { continue };
                    if !folders::is_searched(path_text, &scope.roots, &scope.skipped) { continue; }
                    let Ok(relative) = path.strip_prefix(&root_path) else { continue };
                    let expected_path = real_root.join(relative);
                    if !folders::is_searched(&expected_path.to_string_lossy(), &real_roots, &real_skips) { continue; }
                    if kind.is_dir() {
                        if rules::skip_reason(&path, &[]).is_some() { continue; }
                        stack.push(path.clone());
                    } else if excluded.contains(&rules::extension(&path)) { continue; }
                    if paths.insert(path_text.to_owned()) {
                        let name=normalize(&name);
                        entries.push(Entry { hit: Hit { path: path_text.to_owned(), directory: kind.is_dir() }, mask: character_mask(&name), name, expected_path });
                    }
                }
            }
        }
        let folders = entries.iter().filter(|entry| entry.hit.directory).count();
        let files = entries.len() - folders;
        Self { entries, files, folders }
    }

    /// Match the basename of both files and directories, not ancestor path text.
    /// Exact/prefix/substring matches rank above a single typo and subsequences.
    pub fn search(&self, query: &str, limit: usize) -> Vec<Hit> {
        self.search_inner(query, limit, false, None)
    }
    /// Folder-only search filters before ranking, so files never crowd folders
    /// out of the requested page. A blank query lists directories by name.
    pub fn search_folders(&self, query: &str, limit: usize) -> Vec<Hit> {
        self.search_inner(query, limit, true, None)
    }
    fn search_inner(&self, query: &str, limit: usize, folders_only: bool, cancel: Option<(&AtomicU64,u64)>) -> Vec<Hit> {
        if limit == 0 { return Vec::new(); }
        let normalized = normalize(query);
        let terms: Vec<Term<'_>> = normalized.split_whitespace().map(Term::new).collect();
        let query_chars=normalized.chars().count();
        if (terms.is_empty() && !folders_only) || query_chars>1024 {return Vec::new();}
        // Long names still deserve an exact lookup; do not run a large fuzzy
        // comparison for a pasted paragraph or a many-word file name.
        let exact_only=terms.len()>8 || query_chars>100;
        let mut scored = Vec::new();
        for (i, entry) in self.entries.iter().enumerate() {
            if i % 64 == 0 && cancel.is_some_and(|(epoch,id)| epoch.load(Ordering::Relaxed)!=id) { return Vec::new(); }
            if folders_only && !entry.hit.directory {continue;}
            if exact_only {
                if entry.name==normalized.trim() {scored.push((10_000,entry));}
                continue;
            }
            let mut score = 0;
            let mut matched = true;
            for term in &terms {
                // Any match can lack at most one distinct query character:
                // one-edit matches can replace/delete one, subsequences none.
                // Hash collisions only admit extra work; they cannot hide a hit.
                if (term.mask & !entry.mask).count_ones()>1 {matched=false;break;}
                if let Some(value)=match_prepared(&entry.name, term) {score+=value;} else {matched=false;break;}
            }
            if matched {
                // Preserve exact full-basename candidates under top-k even
                // for multiword names and large collision-heavy collections.
                if !terms.is_empty() && entry.name==normalized.trim() {score+=10_000;}
                scored.push((score,entry));
            }
        }
        let compare = |a: &(u32,&Entry), b: &(u32,&Entry)| b.0.cmp(&a.0).then_with(|| a.1.name.cmp(&b.1.name)).then_with(|| a.1.hit.path.cmp(&b.1.hit.path));
        // Top candidates are enough for a UI page; never sort a whole disk.
        let budget = limit.saturating_mul(4).saturating_add(32);
        if scored.len() > budget { scored.select_nth_unstable_by(budget, compare); scored.truncate(budget); }
        scored.sort_unstable_by(compare);
        scored.into_iter().filter_map(|(_,entry)| {
            // A delete/rename since the snapshot must not produce an actionable stale hit.
            // Check the entire resolved path: symlink_metadata alone follows parent
            // components and would permit a directory replaced by a symlink.
            if std::fs::canonicalize(&entry.hit.path).ok()? != entry.expected_path { return None; }
            let metadata = std::fs::symlink_metadata(&entry.hit.path).ok()?;
            if (entry.hit.directory && metadata.is_dir()) || (!entry.hit.directory && metadata.is_file()) { Some(entry.hit.clone()) } else { None }
        }).take(limit).collect()
    }
}

/// A saved folder may be shown only if it is still in an allowed root and none
/// of its descendants on that path became hidden, excluded, secret or a link.
pub fn live_folder_in_scope(path: &str, scope: &SearchScope) -> bool {
    live_path_in_scope(path, scope, true)
}
pub fn live_path_in_scope(path: &str, scope: &SearchScope, directory: bool) -> bool {
    let target=PathBuf::from(path);
    if !target.is_absolute() || !folders::is_searched(path,&scope.roots,&scope.skipped) { return false; }
    if !directory && scope.types.iter().flat_map(|s|s.split(',')).any(|s|s.trim().trim_start_matches('.').eq_ignore_ascii_case(&rules::extension(&target))) {return false;}
    let real_roots: Vec<String>=scope.roots.iter().map(|p|folders::real_path(p)).collect();
    let real_skips: Vec<String>=scope.skipped.iter().map(|p|folders::real_path(p)).collect();
    scope.roots.iter().any(|root| {
        let root=PathBuf::from(root);
        let Ok(rel)=target.strip_prefix(&root) else {return false};
        let Ok(real_root)=std::fs::canonicalize(&root) else {return false};
        let expected=real_root.join(rel);
        if !folders::is_searched(&expected.to_string_lossy(),&real_roots,&real_skips) {return false;}
        let mut component=root;
        let parts:Vec<_>=rel.components().collect();
        for (index,part) in parts.iter().enumerate() {
            let name=part.as_os_str().to_string_lossy();
            if name.starts_with('.') || rules::is_secret(&name) {return false;}
            component.push(part.as_os_str());
            let last=index+1==parts.len();
            if !last || directory {
                if rules::skip_reason(&component,&[]).is_some() || !std::fs::symlink_metadata(&component).is_ok_and(|m|m.is_dir()) {return false;}
            } else if !std::fs::symlink_metadata(&component).is_ok_and(|m|m.is_file()) {return false;}
        }
        std::fs::canonicalize(&target).is_ok_and(|resolved|resolved==expected)
            && if directory {target.is_dir()} else {target.is_file()}
    })
}

#[cfg(test)]
fn match_term(name: &str, term: &str) -> Option<u32> {match_prepared(name,&Term::new(term))}
fn match_prepared(name: &str, term: &Term<'_>) -> Option<u32> {
    let query=term.text;
    if query.is_empty() { return None; }
    if name == query { return Some(120); }
    if name.starts_with(query) { return Some(100); }
    if name.contains(query) { return Some(80); }
    let count = term.chars.len();
    if count < 3 { return None; }
    // One adjacent transposition, insertion, deletion, or replacement on a
    // complete name token. This avoids matching arbitrary substrings as typos.
    if name.split(|c: char| if c.is_ascii() {!c.is_ascii_alphanumeric()} else {!text::is_word_char(c)}).any(|word| text::within_one_edit(&term.chars, word)) { return Some(60); }
    if count >= 4 {
        let mut wanted = query.chars();
        let mut next = wanted.next();
        let mut start = None;
        let mut end = 0;
        for (i, c) in name.chars().enumerate() {
            if next == Some(c) { start.get_or_insert(i); end=i; next=wanted.next(); if next.is_none() { break; } }
        }
        if next.is_none() && end - start.unwrap_or(0) < count * 2 { return Some(40); }
    }
    None
}

/// Keeps a single in-flight walk; scope changes invalidate the visible snapshot
/// immediately and stale results are never accepted.
#[derive(Default)]
pub struct Cache {
    desired: Option<(SearchScope,u64)>, loaded: Option<(SearchScope,u64,Instant,Arc<Index>)>,
    pending: Option<(SearchScope,u64,mpsc::Receiver<Index>)>,
    worker: Option<mpsc::Sender<Job>>, epoch: Arc<AtomicU64>,
    walk_epoch: Arc<AtomicU64>,
    refresh_requested: bool,
    walk_failed: bool,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CatalogState { NotBuilt, Building, Ready, Refreshing, NeedsRefresh, Failed }
#[derive(Debug, Clone, Copy)]
pub struct CatalogStatus { pub state: CatalogState, pub files: Option<usize>, pub folders: Option<usize>, pub age: Option<Duration> }
struct Job { index: Arc<Index>, query: String, folders_only: bool, id: u64, send: mpsc::Sender<Vec<Hit>> }
impl Cache {
    /// Read-only status for the current scope; never starts or polls a walk.
    pub fn status(&self, scope: &SearchScope, generation: u64) -> CatalogStatus {
        let loaded = self.loaded.as_ref().filter(|(s, _, _, _)| s == scope);
        let pending = self.pending.as_ref().is_some_and(|(s, g, _)| s == scope && *g == generation);
        let state = match (loaded, pending) {
            (Some(_), true) => CatalogState::Refreshing,
            (None, true) => CatalogState::Building,
            (_, false) if self.walk_failed && self.desired.as_ref() == Some(&(scope.clone(), generation)) => CatalogState::Failed,
            (Some((_, g, at, _)), false) if *g != generation || self.refresh_requested || at.elapsed() >= Duration::from_secs(300) => CatalogState::NeedsRefresh,
            (Some(_), false) => CatalogState::Ready,
            (None, false) => CatalogState::NotBuilt,
        };
        CatalogStatus { state, files: loaded.map(|(_,_,_,i)| i.files), folders: loaded.map(|(_,_,_,i)| i.folders), age: loaded.map(|(_,_,at,_)| at.elapsed()) }
    }
    /// Prewarm when opening the panel; refresh a snapshot at most once every
    /// 30 seconds even when content auto-indexing is disabled.
    pub fn on_open(&mut self, scope: &SearchScope, generation:u64) {
        if self.loaded.as_ref().is_some_and(|(_,_,at,_)|at.elapsed()>=Duration::from_secs(30)) {
            self.refresh_requested=true;
        }
        let _=self.get(scope,generation);
    }
    /// Supersede the current query even when the new one has no name lane.
    pub fn cancel_search(&self) { self.epoch.fetch_add(1,Ordering::Relaxed); }
    /// A single worker coalesces keystrokes and cancels a stale scan promptly.
    pub fn search(&mut self, index: Arc<Index>, query: String) -> mpsc::Receiver<Vec<Hit>> {
        self.submit(index,query,false)
    }
    pub fn search_folders(&mut self, index: Arc<Index>, query: String) -> mpsc::Receiver<Vec<Hit>> {
        self.submit(index,query,true)
    }
    fn submit(&mut self, index: Arc<Index>, query: String, folders_only:bool) -> mpsc::Receiver<Vec<Hit>> {
        let id=self.epoch.fetch_add(1,Ordering::Relaxed)+1;
        let epoch=self.epoch.clone();
        let worker=self.worker.get_or_insert_with(|| {
            let (send,recv)=mpsc::channel::<Job>();
            std::thread::spawn(move || while let Ok(mut job)=recv.recv() {
                while let Ok(newer)=recv.try_recv() {job=newer;}
                if epoch.load(Ordering::Relaxed)!=job.id {continue;}
                let limit=if job.folders_only {50} else {8};
                let hits=job.index.search_inner(&job.query,limit,job.folders_only,Some((&epoch,job.id)));
                if epoch.load(Ordering::Relaxed)==job.id {let _=job.send.send(hits);}
            });
            send
        });
        let (send,recv)=mpsc::channel(); let _=worker.send(Job{index,query,folders_only,id,send}); recv
    }
    pub fn get(&mut self, scope: &SearchScope, generation: u64) -> Option<Arc<Index>> {
        let key=(scope.clone(),generation);
        if self.desired.as_ref()!=Some(&key) {self.walk_epoch.fetch_add(1,Ordering::Relaxed);}
        self.desired=Some(key.clone());
        let _ = self.poll();
        if self.loaded.as_ref().is_some_and(|(s,_,_,_)| s != scope) { self.loaded=None; }
        let fresh=!self.refresh_requested && self.loaded.as_ref().is_some_and(|(s,g,t,_)| s==scope && *g==generation && t.elapsed()<Duration::from_secs(300));
        if !fresh && self.pending.is_none() {
            self.refresh_requested=false;
            self.walk_failed=false;
            let (send,recv)=mpsc::channel(); let scope=scope.clone(); let walk_scope=scope.clone();
            let epoch=self.walk_epoch.clone(); let id=epoch.load(Ordering::Relaxed);
            std::thread::spawn(move || { let _=send.send(Index::build_inner(&walk_scope,Some((&epoch,id)))); });
            self.pending=Some((scope,generation,recv));
        }
        self.loaded.as_ref().filter(|(s,_,_,_)| s==scope).map(|(_,_,_,i)|i.clone())
    }
    /// Returns true only when a snapshot for the current request was accepted.
    pub fn poll(&mut self) -> bool {
        let Some((_,_,recv))=&self.pending else { return false };
        match recv.try_recv() {
            Ok(index) => {
                let (scope,generation,_)=self.pending.take().unwrap();
                if self.desired.as_ref()==Some(&(scope.clone(),generation)) {
                    self.loaded=Some((scope,generation,Instant::now(),Arc::new(index)));
                }
                true // also lets the caller start a newer walk after rejecting a stale one
            }
            Err(mpsc::TryRecvError::Empty)=>false,
            Err(mpsc::TryRecvError::Disconnected)=>{let pending=self.pending.take().unwrap(); if self.desired.as_ref()==Some(&(pending.0,pending.1)) {self.walk_failed=true;} true}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn catalog_status_tracks_scope_counts_and_refresh_without_starting_work() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("root");
        std::fs::create_dir_all(root.join("folder")).unwrap();
        std::fs::write(root.join("file.txt"), "").unwrap();
        let scope = SearchScope { roots: vec![root.to_str().unwrap().into()], ..Default::default() };
        let other = SearchScope::default();
        let mut cache = Cache::default();
        assert_eq!(cache.status(&scope, 0).state, CatalogState::NotBuilt);
        let index = Index::build(&scope);
        assert_eq!((index.files, index.folders), (1, 2)); // the configured root is searchable too
        cache.loaded = Some((scope.clone(), 0, Instant::now(), Arc::new(index)));
        let status = cache.status(&scope, 0);
        assert_eq!(status.state, CatalogState::Ready);
        assert_eq!((status.files, status.folders), (Some(1), Some(2)));
        assert_eq!(cache.status(&other, 0).files, None);
        assert_eq!(cache.status(&scope, 1).state, CatalogState::NeedsRefresh);
        let (sender, receiver) = mpsc::channel();
        cache.desired = Some((scope.clone(), 1));
        cache.pending = Some((scope.clone(), 1, receiver));
        assert_eq!(cache.status(&scope, 1).state, CatalogState::Refreshing);
        drop(sender); cache.poll();
        assert_eq!(cache.status(&scope, 1).state, CatalogState::Failed);
        assert_eq!(cache.status(&scope, 1).files, Some(1));
    }
    #[test]
    fn matches_files_and_empty_folders_without_exposing_excluded_or_hidden() {
        let tmp=tempfile::tempdir().unwrap(); let root=tmp.path();
        for dir in ["Finance Records", "empty summer", "hidden-out", ".private", "node_modules"] { std::fs::create_dir(root.join(dir)).unwrap(); }
        for file in ["Finance-report.pdf", "credentials.txt", "skip.png", ".hidden"] { std::fs::write(root.join(file), "").unwrap(); }
        let scope=SearchScope{roots:vec![root.to_str().unwrap().into()],skipped:vec![root.join("hidden-out").to_str().unwrap().into()],types:vec!["png".into()],..Default::default()};
        let idx=Index::build(&scope);
        assert_eq!(idx.search("finacne",10).len(),2);
        assert!(idx.search("summer",10).iter().any(|h|h.directory && h.path.ends_with("empty summer")));
        for q in ["credentials","hidden","node_modules","skip.png"] { assert!(idx.search(q,10).is_empty(),"{q}"); }
        std::fs::remove_file(root.join("Finance-report.pdf")).unwrap();
        assert_eq!(idx.search("finance",10).len(),1);
    }
    #[test]
    fn arabic_normalization_and_typo_matching_are_bounded() {
        assert!(match_term("الاردن", "الأُردن").is_none()); // normalization happens at the entry point
        assert!(match_term(&normalize("الأُردن"), &normalize("الاردن")).is_some());
        assert!(match_term("report", "reprot").is_some());
        assert!(match_term("unrelated", "zzzz").is_none());
    }
    #[test]
    fn a_directory_replaced_by_a_symlink_cannot_reveal_other_paths() {
        use std::os::unix::fs::symlink;
        let root=tempfile::tempdir().unwrap(); let outside=tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("sub")).unwrap();
        std::fs::write(root.path().join("sub/report.txt"), "old").unwrap();
        std::fs::write(outside.path().join("report.txt"), "outside").unwrap();
        let scope=SearchScope{roots:vec![root.path().to_str().unwrap().into()],..Default::default()};
        let idx=Index::build(&scope);
        assert_eq!(idx.search("report",10).len(),1);
        std::fs::rename(root.path().join("sub"), root.path().join("moved")).unwrap();
        symlink(outside.path(),root.path().join("sub")).unwrap();
        assert!(idx.search("report",10).is_empty());
    }
    #[test]
    fn a_chosen_symlink_root_respects_exclusions_written_using_its_real_path() {
        use std::os::unix::fs::symlink;
        let tmp=tempfile::tempdir().unwrap(); let real=tmp.path().join("real");
        std::fs::create_dir_all(real.join("private")).unwrap();
        std::fs::write(real.join("private/report.txt"),"x").unwrap();
        let alias=tmp.path().join("alias"); symlink(&real,&alias).unwrap();
        let scope=SearchScope{roots:vec![alias.to_str().unwrap().into()],skipped:vec![real.join("private").to_str().unwrap().into()],..Default::default()};
        assert!(Index::build(&scope).search("report",10).is_empty());
        assert!(!live_folder_in_scope(alias.join("private").to_str().unwrap(),&scope));
    }
    #[test]
    fn stale_walk_is_discarded_and_newest_query_is_answered() {
        let old=SearchScope{roots:vec!["/old".into()],..Default::default()};
        let new=SearchScope{roots:vec!["/new".into()],..Default::default()};
        let (send,recv)=mpsc::channel(); send.send(Index::default()).unwrap();
        let mut cache=Cache{desired:Some((new,1)), pending:Some((old,0,recv)),..Default::default()};
        assert!(cache.poll()); assert!(cache.loaded.is_none());
        let idx=Arc::new(Index::default());
        let _old=cache.search(idx.clone(),"old".into());
        let latest=cache.search(idx,"new".into());
        assert!(latest.recv_timeout(Duration::from_secs(3)).unwrap().is_empty());
    }
    #[test]
    fn folder_search_filters_before_top_k_and_lists_empty_directories() {
        let tmp=tempfile::tempdir().unwrap(); let root=tmp.path();
        for i in 0..25 {std::fs::write(root.join(format!("report{i:02}.txt")),"x").unwrap();}
        std::fs::create_dir(root.join("report folder")).unwrap();
        std::fs::create_dir(root.join("empty folder")).unwrap();
        let scope=SearchScope{roots:vec![root.to_str().unwrap().into()],..Default::default()};
        let idx=Index::build(&scope);
        let results=idx.search_folders("report",1);
        assert_eq!(results.len(),1);assert!(results[0].directory && results[0].path.ends_with("report folder"));
        assert!(idx.search_folders("",10).iter().any(|hit|hit.path.ends_with("empty folder")));
        let excluded=SearchScope{skipped:vec![root.join("empty folder").to_str().unwrap().into()],..scope};
        assert!(!Index::build(&excluded).search_folders("",10).iter().any(|hit|hit.path.ends_with("empty folder")));
    }
    #[test]
    fn folder_tab_cache_returns_more_than_general_name_lane() {
        let tmp=tempfile::tempdir().unwrap();
        for i in 0..16 {std::fs::create_dir(tmp.path().join(format!("folder{i:02}"))).unwrap();}
        let scope=SearchScope{roots:vec![tmp.path().to_str().unwrap().into()],..Default::default()};
        let idx=Arc::new(Index::build(&scope));let mut cache=Cache::default();
        let results=cache.search_folders(idx,"folder".into()).recv_timeout(Duration::from_secs(3)).unwrap();
        assert_eq!(results.len(),16);
    }
    #[test]
    fn exact_full_basename_beats_many_multiword_partial_names() {
        let tmp=tempfile::tempdir().unwrap();let root=tmp.path();
        for n in 0..20 {std::fs::write(root.join(format!("Quarterly Financial Report 2025 {n:02}.txt")),"x").unwrap();}
        std::fs::create_dir(root.join("Quarterly Financial Report 2025")).unwrap();
        std::fs::create_dir(root.join("الأُردن")).unwrap();
        let long="one two three four five six seven eight nine ten";
        std::fs::create_dir(root.join(long)).unwrap();
        let scope=SearchScope{roots:vec![root.to_str().unwrap().into()],..Default::default()};
        let idx=Index::build(&scope);
        let hit=idx.search("quarterly financial report 2025",1).pop().unwrap();
        assert!(hit.directory && hit.path.ends_with("Quarterly Financial Report 2025"));
        assert!(exact_basename("الاردن",root.join("الأُردن").to_str().unwrap()));
        assert!(!exact_basename("report",root.join("report.pdf").to_str().unwrap()));
        assert!(!exact_basename("",root.join("report.pdf").to_str().unwrap()));
        assert!(idx.search(long,1)[0].path.ends_with(long));
    }
    #[test]
    fn allocation_free_edits_match_reference_for_unicode() {
        fn reference(a:&str,b:&str)->bool {
            let a:Vec<char>=a.chars().collect();let b:Vec<char>=b.chars().collect();
            if a.len()<3 || a.len().abs_diff(b.len())>1 {return false;}
            let (mut i,mut j,mut edits)=(0,0,0);
            while i<a.len() && j<b.len() {
                if a[i]==b[j] {i+=1;j+=1;continue;}
                edits+=1;if edits>1 {return false;}
                if a.len()==b.len() {
                    if i+1<a.len() && j+1<b.len() && a[i]==b[j+1] && a[i+1]==b[j] {i+=2;j+=2;} else {i+=1;j+=1;}
                } else if a.len()>b.len() {i+=1;} else {j+=1;}
            }
            edits+usize::from(i<a.len() || j<b.len())<=1
        }
        fn words(prefix:String,remaining:usize,out:&mut Vec<String>) {
            out.push(prefix.clone());
            if remaining>0 {for c in ['a','b','ن'] {let mut next=prefix.clone();next.push(c);words(next,remaining-1,out);}}
        }
        let mut all=Vec::new();words(String::new(),4,&mut all);
        for a in &all {let chars:Vec<_>=a.chars().collect(); for b in &all {
            assert_eq!(text::within_one_edit(&chars,b),reference(a,b),"{a:?} vs {b:?}");
        }}
    }
}
