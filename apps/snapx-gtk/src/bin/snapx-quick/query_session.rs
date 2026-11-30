//! A session-owned settings cache and immutable settings for each keystroke.
//! Metadata is checked at request boundaries; failed reads replace the scope with an empty one.
use super::{paths, Ui};
use snapx::settings::{SettingsCache, SettingsSnapshot};
use std::{cell::RefCell, path::PathBuf, rc::Rc};

#[cfg(test)]
thread_local! {static TEST_PATH:RefCell<Option<PathBuf>>=const{RefCell::new(None)};}
thread_local! {static SETTINGS:RefCell<Option<(PathBuf,SettingsCache)>>=const{RefCell::new(None)};}

pub(super) fn snapshot() -> SettingsSnapshot {
    let path = paths::settings_file();
    #[cfg(test)]
    let path = TEST_PATH.with(|slot| slot.borrow().clone()).unwrap_or(path);
    SETTINGS.with(|slot| {
        let mut slot = slot.borrow_mut();
        if slot.as_ref().is_none_or(|(current, _)| current != &path) {
            *slot = Some((path.clone(), SettingsCache::new(path)));
        }
        slot.as_mut().unwrap().1.snapshot()
    })
}
/// Re-read the settings file after a panel action changed it outside the save dialog.
pub(super) fn invalidate() {
    SETTINGS.with(|slot| {
        if let Some((_, cache)) = slot.borrow_mut().as_mut() {
            cache.invalidate();
        }
    });
}
pub(super) fn capture(ui: &Rc<Ui>) -> SettingsSnapshot {
    let current = snapshot();
    ui.settings_snapshot.replace(current.clone());
    current
}
pub(super) fn same(a: &SettingsSnapshot, b: &SettingsSnapshot) -> bool {
    a.path() == b.path() && a.revision() == b.revision()
}
/// Work delayed by the GUI must not retain an earlier, broader folder selection.
pub(super) fn current(ui: &Rc<Ui>) -> Option<SettingsSnapshot> {
    let current = snapshot();
    let query = ui.settings_snapshot.borrow();
    same(&query, &current).then(|| query.clone())
}
pub(super) fn changed(ui: &Rc<Ui>) -> bool {
    !same(&ui.settings_snapshot.borrow(), &snapshot())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pinned_query_does_not_change_and_a_replacement_revokes_it() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        std::fs::write(&path, r#"{"roots":["/broad"]}"#).unwrap();
        let mut cache = SettingsCache::new(&path);
        let query = cache.snapshot();
        assert!(same(&query, &cache.snapshot()));
        let replacement = directory.path().join("replacement");
        std::fs::write(&replacement, r#"{"roots":["/small"]}"#).unwrap();
        std::fs::rename(replacement, &path).unwrap();
        let next = cache.snapshot();
        assert!(!same(&query, &next));
        assert_eq!(query.value()["roots"], serde_json::json!(["/broad"]));
        assert_eq!(next.value()["roots"], serde_json::json!(["/small"]));
        std::fs::write(&path, "{broken").unwrap();
        let invalid = cache.snapshot();
        assert!(!same(&next, &invalid));
        assert!(invalid.scope().roots.is_empty());
        std::fs::remove_file(path).unwrap();
        assert!(cache.snapshot().scope().roots.is_empty());
    }
}

#[cfg(test)]
pub(super) fn with_file<T>(path: PathBuf, run: impl FnOnce() -> T) -> T {
    struct Restore(Option<PathBuf>);
    impl Drop for Restore {
        fn drop(&mut self) {
            TEST_PATH.with(|slot| *slot.borrow_mut() = self.0.take());
            SETTINGS.with(|slot| slot.borrow_mut().take());
        }
    }
    let previous = TEST_PATH.with(|slot| slot.replace(Some(path)));
    SETTINGS.with(|slot| slot.borrow_mut().take());
    let _restore = Restore(previous);
    run()
}
