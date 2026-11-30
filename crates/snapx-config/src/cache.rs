//! Revision snapshots for small session-owned files. Metadata checks do not parse unchanged content.
use std::{
    fs::{self, File, Metadata},
    io::{self, Read},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
};

static REVISIONS: AtomicU64 = AtomicU64::new(1);
pub fn next_revision() -> u64 {
    REVISIONS.fetch_add(1, Ordering::Relaxed)
}
#[derive(Clone, Debug, PartialEq, Eq)]
struct Identity {
    device: u64,
    inode: u64,
    len: u64,
    modified: (i64, i64),
    changed: (i64, i64),
    mode: u32,
}
impl Identity {
    fn of(meta: &Metadata) -> Self {
        Self {
            device: meta.dev(),
            inode: meta.ino(),
            len: meta.len(),
            modified: (meta.mtime(), meta.mtime_nsec()),
            changed: (meta.ctime(), meta.ctime_nsec()),
            mode: meta.mode(),
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
enum Stamp {
    Missing,
    Present(Identity),
}
fn stamp(path: &Path) -> io::Result<Stamp> {
    match fs::metadata(path) {
        Ok(meta) if meta.is_file() => Ok(Stamp::Present(Identity::of(&meta))),
        Ok(_) => Err(io::Error::other("snapshot path is not a regular file")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Stamp::Missing),
        Err(error) => Err(error),
    }
}
#[derive(Clone)]
pub struct Snapshot<T> {
    pub value: Arc<T>,
    pub revision: u64,
    pub error: Option<Arc<str>>,
}
pub struct FileCache<T> {
    path: PathBuf,
    fallback: Arc<T>,
    stamp: Option<Stamp>,
    snapshot: Snapshot<T>,
    parse: fn(&[u8]) -> Result<T, String>,
    reads: u64,
}
impl<T: PartialEq> FileCache<T> {
    pub fn new(path: PathBuf, fallback: T, parse: fn(&[u8]) -> Result<T, String>) -> Self {
        let fallback = Arc::new(fallback);
        Self {
            path,
            fallback: fallback.clone(),
            stamp: None,
            snapshot: Snapshot {
                value: fallback,
                revision: next_revision(),
                error: None,
            },
            parse,
            reads: 0,
        }
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
    pub fn invalidate(&mut self) {
        self.stamp = None;
    }
    pub fn reads(&self) -> u64 {
        self.reads
    }
    fn update(&mut self, value: Arc<T>, error: Option<String>) {
        let error = error.map(Arc::<str>::from);
        if self.snapshot.value != value || self.snapshot.error != error {
            self.snapshot = Snapshot {
                value,
                revision: next_revision(),
                error,
            };
        }
    }
    pub fn snapshot(&mut self) -> Snapshot<T> {
        let observed = match stamp(&self.path) {
            Ok(stamp) => stamp,
            Err(error) => {
                self.stamp = None;
                self.update(self.fallback.clone(), Some(error.to_string()));
                return self.cloned();
            }
        };
        if self.stamp.as_ref() == Some(&observed) {
            return self.cloned();
        }
        if observed == Stamp::Missing {
            self.stamp = Some(observed);
            self.update(self.fallback.clone(), None);
            return self.cloned();
        }
        // Compare the opened descriptor and path both before and after reading. A rename cannot
        // leave an old expanded scope cached under the replacement file's identity.
        for _ in 0..2 {
            self.reads += 1;
            match self.read_stable() {
                Ok((value, identity)) => {
                    self.stamp = Some(Stamp::Present(identity));
                    match value {
                        Ok(value) => self.update(Arc::new(value), None),
                        Err(error) => self.update(self.fallback.clone(), Some(error)),
                    };
                    return self.cloned();
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => {
                    self.stamp = None;
                    self.update(self.fallback.clone(), Some(error.to_string()));
                    return self.cloned();
                }
            }
        }
        self.stamp = None;
        self.update(
            self.fallback.clone(),
            Some("snapshot changed while it was read".into()),
        );
        self.cloned()
    }
    fn cloned(&self) -> Snapshot<T> {
        Snapshot {
            value: self.snapshot.value.clone(),
            revision: self.snapshot.revision,
            error: self.snapshot.error.clone(),
        }
    }
    fn read_stable(&self) -> io::Result<(Result<T, String>, Identity)> {
        let mut file = File::open(&self.path)?;
        let before = file.metadata()?;
        if !before.is_file() {
            return Err(io::Error::other("snapshot path is not a regular file"));
        }
        let identity = Identity::of(&before);
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        if Identity::of(&file.metadata()?) != identity
            || stamp(&self.path)? != Stamp::Present(identity.clone())
        {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "snapshot replaced while reading",
            ));
        }
        let value = (self.parse)(&bytes);
        Ok((value, identity))
    }
}
