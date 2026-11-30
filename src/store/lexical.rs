use anyhow::Result;
use rusqlite::{params, Connection};

use crate::text;

const SCHEMA: &str = r#"
    CREATE VIRTUAL TABLE lexical_fts USING fts5(
        name, body, content = '', contentless_delete = 1, tokenize = 'unicode61 remove_diacritics 0'
    );
    CREATE TRIGGER lexical_segment_delete AFTER DELETE ON segments BEGIN
        DELETE FROM lexical_fts WHERE rowid = old.id;
    END;
    CREATE TRIGGER lexical_path_update AFTER UPDATE OF path ON files
    WHEN new.path IS NOT old.path BEGIN
        DELETE FROM lexical_fts WHERE rowid IN (SELECT id FROM segments WHERE file = old.id AND kind = 'name');
    END;"#;

pub(super) fn install(
    db: &Connection,
    existing: bool,
    cancelled: &impl Fn() -> bool,
) -> Result<()> {
    db.execute_batch(SCHEMA)?;
    if existing {
        // Reuse extracted passages and normalized filename/folder text. No file access
        // or embedding is needed, and the original keyword table remains readable.
        let has_fts: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = 'fts')",
            [],
            |row| row.get(0),
        )?;
        if has_fts {
            let mut statement = db.prepare("SELECT rowid,name,body FROM fts")?;
            let mut rows = statement.query([])?;
            while let Some(row) = rows.next()? {
                anyhow::ensure!(!cancelled(), "index migration cancelled");
                let name: Option<&str> = row.get_ref(1)?.as_str_or_null()?;
                let body: Option<&str> = row.get_ref(2)?.as_str_or_null()?;
                let name = text::lexical::index_text(name.unwrap_or_default());
                let body = text::lexical::index_text(body.unwrap_or_default());
                write(db, row.get(0)?, &name, &body)?;
            }
        }
    }
    Ok(())
}

pub(super) fn write(db: &Connection, segment: i64, name: &str, body: &str) -> Result<()> {
    if !name.is_empty() || !body.is_empty() {
        db.prepare_cached(
            "INSERT OR REPLACE INTO lexical_fts(rowid, name, body) VALUES(?1,?2,?3)",
        )?
        .execute(params![segment, name, body])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::{Store, MAIN_FILE, SCHEMA_VERSION};
    use std::cell::Cell;
    use std::time::Duration;

    #[test]
    fn migration_recovers_after_a_busy_writer_and_rolls_back_if_cancelled() {
        let dir = tempfile::tempdir().unwrap();
        let writer = Store::open(dir.path(), MAIN_FILE).unwrap();
        let mut migration = Store::open(dir.path(), MAIN_FILE).unwrap();
        migration.db.busy_timeout(Duration::ZERO).unwrap();
        writer.db.execute_batch(
            "DROP TRIGGER lexical_segment_delete;
             DROP TRIGGER lexical_path_update;
             DROP TABLE lexical_fts;
             PRAGMA user_version = 6;
             DELETE FROM schema_migrations WHERE version = 7;
             INSERT INTO files(id,path,kind,size,mtime,inode,device) VALUES(1,'/example.pdf','pdf',1,1,0,0);
             INSERT INTO segments(id,file,kind,modality) VALUES(1,1,'page','none');
             INSERT INTO fts(rowid,name,body) VALUES(1,'','项目预算需要审批');
             BEGIN IMMEDIATE;",
        ).unwrap();
        let busy = migration.migrate(&|| false).unwrap_err();
        assert!(super::super::contended(busy.downcast_ref().unwrap()));
        writer.db.execute_batch("COMMIT;").unwrap();

        let checks = Cell::new(0);
        let cancelled = || {
            checks.set(checks.get() + 1);
            checks.get() >= 3
        };
        assert!(migration.migrate(&cancelled).is_err());
        assert!(migration.needs_searchable_migration().unwrap());
        let retained: i64 = migration
            .db
            .query_row("SELECT count(*) FROM fts", [], |row| row.get(0))
            .unwrap();
        assert_eq!(retained, 1);

        migration.migrate(&|| false).unwrap();
        assert_eq!(
            migration
                .db
                .query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))
                .unwrap(),
            SCHEMA_VERSION
        );
        assert_eq!(
            migration
                .db
                .query_row("SELECT count(*) FROM lexical_fts", [], |row| row
                    .get::<_, i64>(0))
                .unwrap(),
            1
        );
    }
}
