//! A global revision of the file metadata a search snapshot retains.
//!
//! `vector_revision` covers the inputs to the vector matrix; the snapshot also keeps every file's
//! kind and extension, so it needs a counter that changes on any file insert, update or delete.
//! Unlike `PRAGMA data_version`, this value is the same from every connection.

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension};

pub(crate) fn initialize(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS store_revision(id INTEGER PRIMARY KEY CHECK(id=1), revision INTEGER NOT NULL);
         INSERT OR IGNORE INTO store_revision VALUES(1,0);
         CREATE TRIGGER IF NOT EXISTS store_revision_file_insert AFTER INSERT ON files BEGIN
             UPDATE store_revision SET revision=revision+1 WHERE id=1;
         END;
         CREATE TRIGGER IF NOT EXISTS store_revision_file_delete AFTER DELETE ON files BEGIN
             UPDATE store_revision SET revision=revision+1 WHERE id=1;
         END;
         -- Only the columns the snapshot maps: state and size churn must not swap file maps.
         CREATE TRIGGER IF NOT EXISTS store_revision_file_update AFTER UPDATE OF id, path, kind ON files BEGIN
             UPDATE store_revision SET revision=revision+1 WHERE id=1;
         END;",
    )?;
    Ok(())
}

pub(crate) fn read(db: &Connection) -> Result<Option<i64>> {
    Ok(db
        .prepare_cached("SELECT revision FROM store_revision WHERE id=1")?
        .query_row([], |row| row.get(0))
        .optional()?)
}
