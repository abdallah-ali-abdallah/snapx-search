//! Test the search process and CLI with an isolated face index and worker.

use rusqlite::params;
use serde_json::{json, Value};
use snapx::faces::Index;
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::mpsc::{self, Receiver},
    time::Duration,
};

struct Fixture {
    root: tempfile::TempDir,
    index: PathBuf,
    photos: PathBuf,
    reference: PathBuf,
}

fn direction(position: usize) -> Vec<f32> {
    let mut values = vec![0.; 128];
    values[position] = 1.;
    values
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let index = root.path().join("custom-index");
        let photos = root.path().join("photos");
        let reference = root.path().join("pasted.png");
        fs::create_dir_all(photos.join("private")).unwrap();
        ::image::RgbImage::new(240, 180).save(&reference).unwrap();
        let people = Index::open(&index).unwrap();
        let db = rusqlite::Connection::open(index.join("faces.sqlite")).unwrap();
        for (person, name, position, files) in [
            (1, "Jane, Doe", 0, &["a.jpg", "b.jpg"][..]),
            (2, "Private Person", 1, &["private/hidden.jpg"][..]),
        ] {
            let embedding: Vec<_> = direction(position)
                .into_iter()
                .flat_map(f32::to_le_bytes)
                .collect();
            db.execute(
                "INSERT INTO face_people(id,prototype) VALUES (?1,?2)",
                params![person, embedding],
            )
            .unwrap();
            people.rename(person, name).unwrap();
            for file in files {
                let path = photos.join(file);
                fs::write(&path, b"indexed face fixture").unwrap();
                let path = path.to_str().unwrap();
                db.execute(
                    "INSERT INTO face_files(path,kind,size,stamp,modified,policy)
                    VALUES (?1,'image',20,'test',0,'test')",
                    [path],
                )
                .unwrap();
                db.execute(
                    "INSERT INTO face_appearances(file,person,bounds,confidence,embedding)
                    VALUES (?1,?2,?3,0.95,?4)",
                    params![path, person, [0u8; 16].as_slice(), embedding],
                )
                .unwrap();
            }
        }
        let detection = |position, x| json!({"box":[x,0.16,0.28,0.5],"score":0.95,"vector":direction(position)});
        let reply = json!({"faces":[detection(0, 0.05), detection(1, 0.55)]});
        let worker = root.path().join("fake-worker");
        fs::write(&worker, format!("#!/bin/sh\nprintf '%s\\n' '{{\"ready\":true}}'\nwhile IFS= read -r request; do\n  printf '%s\\n' '{reply}'\ndone\n")).unwrap();
        fs::set_permissions(worker, fs::Permissions::from_mode(0o700)).unwrap();
        let fixture = Self {
            root,
            index,
            photos,
            reference,
        };
        fixture.configure(true);
        fixture
    }

    fn config(&self) -> PathBuf {
        self.root.path().join("config")
    }

    fn configure(&self, enabled: bool) {
        let folder = self.config();
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("settings.json"), json!({"index_directory":self.index,"faces":{
            "enabled":enabled,"sources":[{"path":self.photos}],"excluded":[self.photos.join("private")]
        }}).to_string()).unwrap();
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_snapx"));
        command
            .env("SNAPX_ROOT", self.root.path())
            .env("SNAPX_DECISION_SETTINGS", r#"{"enabled":false}"#)
            .env("SNAPX_FACE_PYTHON", self.root.path().join("fake-worker"));
        command
    }

    fn serve(&self) -> Host {
        Host::new(self.command(), &self.index)
    }
}

struct Host {
    child: Child,
    input: ChildStdin,
    replies: Receiver<String>,
}

impl Host {
    fn new(mut command: Command, index: &Path) -> Self {
        let mut child = command
            .args(["serve", "--index"])
            .arg(index)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let input = child.stdin.take().unwrap();
        let output = child.stdout.take().unwrap();
        let (sender, replies) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(output).lines().map_while(Result::ok) {
                if sender.send(line).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            input,
            replies,
        }
    }

    fn ask(&mut self, request: Value) -> Value {
        writeln!(self.input, "{request}").unwrap();
        self.input.flush().unwrap();
        let reply: Value =
            serde_json::from_str(&self.replies.recv_timeout(Duration::from_secs(10)).unwrap())
                .unwrap();
        assert_eq!(reply["id"], request["id"]);
        reply
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn an_exact_saved_name_uses_the_configured_face_index_and_respects_filters() {
    let fixture = Fixture::new();
    let mut host = fixture.serve();
    let request = |id, query, meaning| json!({"id":id,"op":"search","query":query,"meaning":meaning,"decision_async":true});
    for meaning in [false, true] {
        let exact = host.ask(request(1, "   JANE, doe  ", meaning));
        assert_eq!(exact["face_count"], 2, "{exact}");
    }
    let mut filtered = request(2, "Jane, Doe", false);
    filtered["kinds"] = json!(["video"]);
    assert_eq!(host.ask(filtered)["face_count"], 0);
    for query in ["Jane", "Jane, Doe files", "Private Person"] {
        let ordinary = host.ask(request(3, query, false));
        assert!(ordinary.get("face_count").is_none(), "{ordinary}");
    }
    let cli = fixture
        .command()
        .args(["search", "Jane, Doe", "--json"])
        .output()
        .unwrap();
    assert!(
        cli.status.success(),
        "{}",
        String::from_utf8_lossy(&cli.stderr)
    );
    let cli: Value = serde_json::from_slice(&cli.stdout).unwrap();
    assert_eq!(cli["face_count"], 2);
    fixture.configure(false);
    assert!(host
        .ask(request(4, "Jane, Doe", false))
        .get("face_count")
        .is_none());
}

#[test]
fn merged_groups_answer_cli_name_id_exact_and_pasted_photo_searches() {
    let fixture = Fixture::new();
    let extra = fixture.photos.join("c.jpg");
    fs::write(&extra, b"indexed face fixture").unwrap();
    let db = rusqlite::Connection::open(fixture.index.join("faces.sqlite")).unwrap();
    let embedding: Vec<_> = direction(1)
        .into_iter()
        .flat_map(f32::to_le_bytes)
        .collect();
    db.execute(
        "INSERT INTO face_files(path,kind,size,stamp,modified,policy)
        VALUES (?1,'image',20,'test',0,'test')",
        [extra.to_str().unwrap()],
    )
    .unwrap();
    db.execute(
        "INSERT INTO face_appearances(file,person,bounds,confidence,embedding)
        VALUES (?1,2,?2,0.95,?3)",
        params![extra.to_str().unwrap(), [0u8; 16].as_slice(), embedding],
    )
    .unwrap();
    drop(db);
    let merged = fixture
        .command()
        .args(["faces", "merge", "1", "2", "--name=Ada", "--index"])
        .arg(&fixture.index)
        .output()
        .unwrap();
    assert!(
        merged.status.success(),
        "{}",
        String::from_utf8_lossy(&merged.stderr)
    );
    let merged: Value = serde_json::from_slice(&merged.stdout).unwrap();
    assert_eq!(merged["person"], 1);

    let people = fixture
        .command()
        .args(["faces", "people", "--index"])
        .arg(&fixture.index)
        .output()
        .unwrap();
    assert!(people.status.success());
    let people: Value = serde_json::from_slice(&people.stdout).unwrap();
    assert_eq!(people.as_array().unwrap().len(), 1);
    assert_eq!(people[0]["id"], 1);
    assert_eq!(people[0]["name"], "Ada");
    assert_eq!(people[0]["files"], 3, "the excluded private photo is hidden");

    for (query, expected) in [("Ada", 3), ("#1", 3), ("#2", 0), ("Private Person", 0)] {
        let output = fixture
            .command()
            .args(["faces", "search", query, "--json", "--index"])
            .arg(&fixture.index)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{query}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let reply: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(reply["face_count"], expected, "{query}: {reply}");
    }

    let exact = fixture
        .command()
        .args(["search", "Ada", "--json"])
        .output()
        .unwrap();
    assert!(exact.status.success());
    let exact: Value = serde_json::from_slice(&exact.stdout).unwrap();
    assert_eq!(exact["face_count"], 3);

    let mut host = fixture.serve();
    let reply = host.ask(json!({"id":1,"op":"face_matches","image":fixture.reference}));
    let matches = reply["face_matches"]
        .as_array()
        .unwrap_or_else(|| panic!("{reply}"));
    assert_eq!(matches.len(), 2);
    for face in matches {
        let candidate = &face["candidates"][0];
        assert_eq!(candidate["id"], 1, "{face}");
        assert_eq!(candidate["name"], "Ada", "{face}");
        assert_eq!(candidate["files"], 3, "{face}");
    }
}

#[test]
fn a_pasted_reference_returns_separate_faces_and_stays_out_of_the_index() {
    let fixture = Fixture::new();
    let mut host = fixture.serve();
    let request = |id| json!({"id":id,"op":"face_matches","image":fixture.reference});
    let reply = host.ask(request(1));
    let matches = reply["face_matches"]
        .as_array()
        .unwrap_or_else(|| panic!("{reply}"));
    assert_eq!(matches.len(), 2);
    assert_eq!(matches[0]["candidates"][0]["name"], "Jane, Doe");
    assert_eq!(matches[0]["candidates"][0]["files"], 2);
    assert_eq!(matches[1]["candidates"], json!([]));
    let db = rusqlite::Connection::open(fixture.index.join("faces.sqlite")).unwrap();
    let files: usize = db
        .query_row("SELECT count(*) FROM face_files", [], |row| row.get(0))
        .unwrap();
    assert_eq!(files, 3);
    fixture.configure(false);
    let disabled = host.ask(request(2));
    assert!(disabled["error"]
        .as_str()
        .is_some_and(|error| error.contains("Face search is off")));
}
