//! Read a bounded indexed EPUB passage without opening the book archive.
use std::path::Path;
use rusqlite::OptionalExtension;

pub fn passage(index: &Path, path: &str, segment: i64) -> rusqlite::Result<Option<String>> {
    let db = snapx::store::open_read_only_connection(index, std::time::Duration::from_secs(2))?;
    db.query_row(
        "SELECT substr(coalesce(fts.original, fts.body), 1, 16000) FROM fts \
         JOIN segments s ON s.id = fts.rowid JOIN files f ON f.id = s.file \
         WHERE s.id = ?1 AND f.path = ?2 AND s.kind = 'chunk' AND s.modality = 'text'",
        rusqlite::params![segment, path], |row| row.get::<_, Option<String>>(0),
    ).optional().map(Option::flatten)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;
    #[test]
    fn reads_only_matching_text_segment_and_caps_result() {
        let dir = tempfile::tempdir().unwrap(); let index=dir.path().join("index.sqlite");
        let db=Connection::open(&index).unwrap();
        db.execute_batch("CREATE TABLE files(id INTEGER PRIMARY KEY, path TEXT); CREATE TABLE segments(id INTEGER PRIMARY KEY, file INTEGER, kind TEXT, modality TEXT); CREATE VIRTUAL TABLE fts USING fts5(name, body, original UNINDEXED); INSERT INTO files VALUES(1,'/book.epub'); INSERT INTO segments VALUES(5,1,'chunk','text'); INSERT INTO segments VALUES(6,1,'chunk','image');").unwrap();
        let text="ع".repeat(20_000); db.execute("INSERT INTO fts(rowid,body,original) VALUES(5,'ignored',?1)",[&text]).unwrap();
        db.execute("INSERT INTO fts(rowid,body,original) VALUES(6,'image','image')",[]).unwrap(); drop(db);
        assert_eq!(passage(&index,"/book.epub",5).unwrap().unwrap().chars().count(),16_000);
        assert!(passage(&index,"/other.epub",5).unwrap().is_none());
        assert!(passage(&index,"/book.epub",6).unwrap().is_none());
        assert!(passage(&index,"/book.epub",999).unwrap().is_none());
        assert!(passage(&dir.path().join("missing.sqlite"),"/book.epub",5).is_err());
        assert!(!dir.path().join("missing.sqlite").exists());
    }
}
