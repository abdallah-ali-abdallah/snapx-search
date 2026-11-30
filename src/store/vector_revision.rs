//! Transactional revision of the inputs to Searcher's vector matrix, independent of metadata caches.
use anyhow::Result;
use rusqlite::{Connection, Transaction, TransactionBehavior};

pub(crate) fn initialize(db: &Connection) -> Result<()> {
    fn installed(db: &Connection) -> rusqlite::Result<bool> {
        db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='vector_revision')",
            [], |row| row.get(0),
        )
    }
    if installed(db)? {
        // An index from before append tracking gets the column and the counting insert trigger once.
        if !has_appended(db)? || !insert_trigger_counts(db)? {
            let tx = Transaction::new_unchecked(db, TransactionBehavior::Immediate)?;
            if !has_appended(&tx)? {
                tx.execute_batch(
                    "ALTER TABLE vector_revision ADD COLUMN appended INTEGER NOT NULL DEFAULT 0",
                )?;
            }
            tx.execute_batch(
                "DROP TRIGGER IF EXISTS vector_revision_segment_insert;
                 CREATE TRIGGER vector_revision_segment_insert AFTER INSERT ON segments
                 WHEN NEW.vec IS NOT NULL BEGIN
                     UPDATE vector_revision SET revision=revision+1, appended=appended+1 WHERE id=1;
                 END;",
            )?;
            tx.commit()?;
        }
        return Ok(());
    }
    let tx = Transaction::new_unchecked(db, TransactionBehavior::Immediate)?;
    if !installed(&tx)? {
        tx.execute_batch(
            "CREATE TABLE vector_revision(id INTEGER PRIMARY KEY CHECK(id=1), revision INTEGER NOT NULL,
                                          appended INTEGER NOT NULL DEFAULT 0);
             INSERT INTO vector_revision VALUES(1,0,0);
             CREATE TRIGGER vector_revision_segment_insert AFTER INSERT ON segments
             WHEN NEW.vec IS NOT NULL BEGIN
                 UPDATE vector_revision SET revision=revision+1, appended=appended+1 WHERE id=1;
             END;
             -- REPLACE can remove the old row without firing DELETE triggers.
             CREATE TRIGGER vector_revision_segment_replace BEFORE INSERT ON segments
             WHEN NEW.vec IS NULL AND EXISTS(SELECT 1 FROM segments WHERE id=NEW.id AND vec IS NOT NULL) BEGIN
                 UPDATE vector_revision SET revision=revision+1 WHERE id=1;
             END;
             CREATE TRIGGER vector_revision_segment_delete AFTER DELETE ON segments
             WHEN OLD.vec IS NOT NULL BEGIN
                 UPDATE vector_revision SET revision=revision+1 WHERE id=1;
             END;
             CREATE TRIGGER vector_revision_segment_update AFTER UPDATE ON segments
             WHEN (OLD.vec IS NOT NULL OR NEW.vec IS NOT NULL) AND (
                 OLD.id IS NOT NEW.id OR OLD.file IS NOT NEW.file OR OLD.kind IS NOT NEW.kind OR
                 OLD.modality IS NOT NEW.modality OR OLD.loc IS NOT NEW.loc OR OLD.vec IS NOT NEW.vec
             ) BEGIN
                 UPDATE vector_revision SET revision=revision+1 WHERE id=1;
             END;
             CREATE TRIGGER vector_revision_segment_replace_update BEFORE UPDATE ON segments
             WHEN OLD.id IS NOT NEW.id AND NEW.vec IS NULL AND OLD.vec IS NULL
                  AND EXISTS(SELECT 1 FROM segments WHERE id=NEW.id AND vec IS NOT NULL) BEGIN
                 UPDATE vector_revision SET revision=revision+1 WHERE id=1;
             END;
             CREATE TRIGGER vector_revision_file_update AFTER UPDATE ON files
             WHEN (OLD.id IS NOT NEW.id OR (OLD.kind IS NOT NEW.kind AND (OLD.kind='pdf' OR NEW.kind='pdf')) OR
                   (OLD.kind='pdf' AND NEW.kind='pdf' AND OLD.info IS NOT NEW.info AND
                    (CASE WHEN json_valid(OLD.info) THEN COALESCE(CAST(json_extract(OLD.info,'$.pages') AS INTEGER),0) ELSE 0 END)
                    IS NOT
                    (CASE WHEN json_valid(NEW.info) THEN COALESCE(CAST(json_extract(NEW.info,'$.pages') AS INTEGER),0) ELSE 0 END)))
                   AND EXISTS(SELECT 1 FROM segments WHERE file IN (OLD.id, NEW.id) AND vec IS NOT NULL) BEGIN
                 UPDATE vector_revision SET revision=revision+1 WHERE id=1;
             END;
             -- A direct connection can have foreign keys disabled; the matrix still joins files.
             CREATE TRIGGER vector_revision_file_insert AFTER INSERT ON files
             WHEN EXISTS(SELECT 1 FROM segments WHERE file=NEW.id AND vec IS NOT NULL) BEGIN
                 UPDATE vector_revision SET revision=revision+1 WHERE id=1;
             END;
             CREATE TRIGGER vector_revision_file_delete BEFORE DELETE ON files
             WHEN EXISTS(SELECT 1 FROM segments WHERE file=OLD.id AND vec IS NOT NULL) BEGIN
                 UPDATE vector_revision SET revision=revision+1 WHERE id=1;
             END;
             CREATE TRIGGER vector_revision_file_replace BEFORE INSERT ON files
             WHEN EXISTS(SELECT 1 FROM files f JOIN segments s ON s.file=f.id
                         WHERE f.path=NEW.path AND f.id IS NOT NEW.id AND s.vec IS NOT NULL) BEGIN
                 UPDATE vector_revision SET revision=revision+1 WHERE id=1;
             END;
             CREATE TRIGGER vector_revision_file_replace_update BEFORE UPDATE OF path ON files
             WHEN OLD.path IS NOT NEW.path AND EXISTS(SELECT 1 FROM files f JOIN segments s ON s.file=f.id
                         WHERE f.path=NEW.path AND s.vec IS NOT NULL) BEGIN
                 UPDATE vector_revision SET revision=revision+1 WHERE id=1;
             END;
             CREATE TRIGGER vector_revision_meta_insert AFTER INSERT ON meta
             WHEN NEW.key IN ('vector_source','fingerprint') BEGIN
                 UPDATE vector_revision SET revision=revision+1 WHERE id=1;
             END;
             CREATE TRIGGER vector_revision_meta_delete AFTER DELETE ON meta
             WHEN OLD.key IN ('vector_source','fingerprint') BEGIN
                 UPDATE vector_revision SET revision=revision+1 WHERE id=1;
             END;
             CREATE TRIGGER vector_revision_meta_update AFTER UPDATE OF key,value ON meta
             WHEN (OLD.key IN ('vector_source','fingerprint') OR NEW.key IN ('vector_source','fingerprint'))
                  AND (OLD.key IS NOT NEW.key OR OLD.value IS NOT NEW.value) BEGIN
                 UPDATE vector_revision SET revision=revision+1 WHERE id=1;
             END;",
        )?;
    }
    tx.commit()?;
    Ok(())
}

pub(crate) fn read(db: &Connection) -> Result<i64> {
    Ok(db.prepare_cached("SELECT revision FROM vector_revision WHERE id=1")?.query_row([], |row| row.get(0))?)
}

/// How many vector rows were appended since the counter was installed. A snapshot only uses this
/// to append when the whole revision delta is explained by new rows.
pub(crate) fn read_appended(db: &Connection) -> Result<i64> {
    Ok(db.prepare_cached("SELECT appended FROM vector_revision WHERE id=1")?.query_row([], |row| row.get(0))?)
}

pub(crate) fn has_appended(db: &Connection) -> Result<bool> {
    let mut statement = db.prepare("PRAGMA table_info(vector_revision)")?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        if row.get::<_, String>(1)? == "appended" {
            return Ok(true);
        }
    }
    Ok(false)
}

fn insert_trigger_counts(db: &Connection) -> Result<bool> {
    let sql: String = db.query_row(
        "SELECT COALESCE((SELECT sql FROM sqlite_schema WHERE type='trigger' AND name='vector_revision_segment_insert'), '')",
        [], |row| row.get(0),
    )?;
    Ok(sql.contains("appended"))
}
