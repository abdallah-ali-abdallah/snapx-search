//! Opt-in acceptance: saved settings -> real owned llama-server -> plan -> SQLite hits -> clean quit.
use serde_json::{json, Value};
use snapx::launcher_runtime::decision_settings::{
    DecisionSettings, Protocol, SearchProfile, Source,
};
use std::{
    io::{BufRead, BufReader, Write},
    path::PathBuf,
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

struct SearchProcess(std::process::Child);
impl Drop for SearchProcess {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
#[ignore = "Starts actual local D3 GGUF through Snapx search host; reserve GPU first"]
fn real_managed_settings_route_and_filter_indexed_search_then_reap() {
    assert_eq!(std::env::var("SNAPX_RUN_MANAGED_REAL").as_deref(), Ok("1"));
    let dir = tempfile::tempdir().unwrap();
    let index = dir.path().join("index");
    let store = snapx::store::Store::open(&index, snapx::store::MAIN_FILE).unwrap();
    for (id, mtime) in [(1, 1767225600.), (2, 1794441600.)] {
        let path = dir.path().join(format!("report{id}.txt"));
        std::fs::write(&path, "needle report").unwrap();
        store.db.execute("INSERT INTO files(id,path,kind,size,mtime,inode,device,state) VALUES(?1,?2,'doc',100,?3,0,0,'done')",rusqlite::params![id,path.to_str().unwrap(),mtime]).unwrap();
        store.db.execute("INSERT INTO segments(id,file,kind,modality,excerpt) VALUES(?1,?1,'chunk','none','needle report')",[id]).unwrap();
        store.db.execute("INSERT INTO fts(rowid,name,body,original) VALUES(?1,'','needle report document modified last week هات تقرير الميزانية اتعدل الاسبوع اللي فات','needle report')",[id]).unwrap();
    }
    drop(store);
    let mut settings = DecisionSettings::default();
    settings.enabled = true;
    settings.source = Source::Managed;
    settings.search_profile = SearchProfile::FirstHit;
    settings.api.protocol = Protocol::SystemOneTyped;
    settings.api.model = "snapx-e2e-managed".into();
    settings.managed.executable = Some(PathBuf::from(
        std::env::var_os("SNAPX_MANAGED_EXECUTABLE")
            .expect("Set SNAPX_MANAGED_EXECUTABLE to the llama-server path"),
    ));
    settings.managed.model_file = Some(PathBuf::from(
        std::env::var_os("SNAPX_MANAGED_MODEL").expect("Set SNAPX_MANAGED_MODEL to the model GGUF path"),
    ));
    settings.managed.projector_file = std::env::var_os("SNAPX_MANAGED_PROJECTOR")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from);
    settings.managed.device = std::env::var("SNAPX_MANAGED_DEVICE").ok();
    settings.managed.context_size = 8192;
    settings.managed.threads = Some(8);
    settings.policy.deadline_ms = 1000;
    settings.validate().unwrap();
    let program = std::env::var_os("SNAPX_TEST_REAL_ENGINE")
        .unwrap_or_else(|| env!("CARGO_BIN_EXE_snapx").into());
    let mut command = Command::new(&program);
    command
        .args(["serve", "--index"])
        .arg(&index)
        .env("HOME", dir.path())
        .env("SNAPX_ROOT", dir.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    settings.apply(&mut command);
    let mut child = SearchProcess(command.spawn().unwrap());
    let mut input = child.0.stdin.take().unwrap();
    let output = child.0.stdout.take().unwrap();
    let (send, receive) = mpsc::channel();
    thread::spawn(move || {
        for line in BufReader::new(output).lines() {
            let Ok(line) = line else { break };
            let _ = send.send(serde_json::from_str::<Value>(&line).unwrap());
        }
    });
    let mut proofs = Vec::new();
    let mut owned_pid = None;
    for (id, query) in [
        (1, "Find needle report modified last week"),
        (2, "هات تقرير الميزانية اتعدل الاسبوع اللي فات"),
        (3, "Find needle report modified last week"),
    ] {
        let started = Instant::now();
        let request = json!({"id":id,"op":"search","query":query,"meaning":true,"decision_async":true,
            "decision_context":{"reference_now":"2026-11-17T12:00:00+02:00","timezone":"Africa/Cairo","week_start":"monday"}});
        writeln!(input, "{request}").unwrap();
        input.flush().unwrap();
        let reply = receive.recv_timeout(Duration::from_secs(120)).unwrap();
        assert_eq!(reply["id"], id, "{reply}");
        assert!(reply.get("error").is_none(), "{reply}");
        assert_eq!(
            reply["decision_trace"]["plan"]["trace"]["model_failed"], false,
            "{reply}"
        );
        if id==3 {
            assert_eq!(reply["decision_trace"]["plan"]["trace"]["request_count"],0,"repeated classification should not call the model: {reply}");
            assert_eq!(reply["decision_trace"]["plan"]["trace"]["model"]["cache_hit"],true);
        }
        assert_eq!(reply["hits"].as_array().unwrap().len(), 1, "{reply}");
        assert!(
            reply["hits"][0]["path"]
                .as_str()
                .unwrap()
                .ends_with("report2.txt"),
            "{reply}"
        );
        let pid = reply["decision_trace"]["runtime"]["pid"].as_u64().unwrap();
        if let Some(previous) = owned_pid {
            assert_eq!(pid, previous)
        } else {
            owned_pid = Some(pid)
        }
        proofs.push(
            json!({"query":query,"client_ms":started.elapsed().as_secs_f64()*1000.,"reply":reply}),
        );
    }
    writeln!(input, "{}", json!({"id":99,"op":"quit"})).unwrap();
    input.flush().unwrap();
    assert_eq!(
        receive.recv_timeout(Duration::from_secs(5)).unwrap()["id"],
        99
    );
    assert!(child.0.wait().unwrap().success());
    assert!(
        !PathBuf::from(format!("/proc/{}", owned_pid.unwrap())).exists(),
        "real model child leaked after host quit"
    );
    println!(
        "{}",
        json!({"proof":"Snapx settings + managed executable + real D3 + real SQLite retrieval", "engine":program.to_string_lossy(),"owned_pid":owned_pid,"reaped":true,"queries":proofs})
    );
}
