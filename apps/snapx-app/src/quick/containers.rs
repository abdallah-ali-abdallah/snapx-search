//! Explicit Docker and Podman launcher modes.
use crate::quick::launcher::{Action, Row};
use serde::{Deserialize, Serialize};
use std::{
    io::Read,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Engine {
    Docker,
    Podman,
}
impl Engine {
    pub fn program(self) -> &'static str {
        match self {
            Self::Docker => "docker",
            Self::Podman => "podman",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Docker => "Docker",
            Self::Podman => "Podman",
        }
    }
    pub fn enabled(self, settings: &serde_json::Value) -> bool {
        settings
            .get(match self {
                Self::Docker => "containers_docker_enabled",
                Self::Podman => "containers_podman_enabled",
            })
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Query {
    pub engine: Engine,
    pub text: String,
}
pub fn parse_query(input: &str) -> Option<Query> {
    let (prefix, text) = input.trim().split_once(':')?;
    let engine = match prefix.to_ascii_lowercase().as_str() {
        "docker" | "dk" => Engine::Docker,
        "podman" | "pd" => Engine::Podman,
        _ => return None,
    };
    Some(Query {
        engine,
        text: text.trim().to_lowercase(),
    })
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Operation {
    Logs,
    Shell,
    Stop,
    Restart,
}
#[derive(Debug, Clone, PartialEq, Eq)]
struct Container {
    id: String,
    name: String,
    image: String,
    status: String,
    ports: String,
}

/// Display data captured alongside the stable container ID.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContainerDetails {
    pub image: String,
    pub status: String,
    pub ports: String,
    pub cpu: String,
    pub memory: String,
    pub memory_percent: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Stats {
    id: String,
    cpu: String,
    memory: String,
    memory_percent: String,
}

fn fields(line: &str) -> Option<Vec<serde_json::Value>> {
    line.split('\t')
        .map(|s| serde_json::from_str(s).ok())
        .collect()
}
fn parse_list(text: &str) -> Vec<Container> {
    text.lines()
        .filter_map(|line| {
            let v = fields(line)?;
            let id = v.first()?.as_str()?.to_string();
            // IDs from engines are hexadecimal; refuse malformed data and option-like values.
            if id.len() < 12 || id.len() > 64 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
                return None;
            }
            let name = v
                .get(1)?
                .as_str()
                .map(str::to_owned)
                .or_else(|| v.get(1)?.as_array()?.first()?.as_str().map(str::to_owned))?;
            Some(Container {
                id,
                name,
                image: v.get(2)?.as_str()?.to_string(),
                status: v.get(3).and_then(|s| s.as_str()).unwrap_or("").to_string(),
                ports: v.get(4).and_then(|s| s.as_str()).unwrap_or("").to_string(),
            })
        })
        .collect()
}
fn parse_stats(text: &str) -> Vec<Stats> {
    text.lines()
        .filter_map(|line| {
            let v = fields(line)?;
            Some(Stats {
                id: v.first()?.as_str()?.into(),
                cpu: v.get(1)?.as_str()?.into(),
                memory: v.get(2)?.as_str()?.into(),
                memory_percent: v.get(3).and_then(|s| s.as_str()).unwrap_or("").into(),
            })
        })
        .collect()
}
fn read_limited<R: Read>(reader: R) -> Vec<u8> {
    let mut output = Vec::new();
    let _ = reader.take(2 * 1024 * 1024).read_to_end(&mut output);
    output
}
fn run(program: &str, args: &[&str], timeout: Duration) -> Result<String, String> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Could not start {program}: {e}"))?;
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let out = std::thread::spawn(move || read_limited(stdout));
    let err = std::thread::spawn(move || read_limited(stderr));
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if start.elapsed() < timeout => std::thread::sleep(Duration::from_millis(25)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("{program} timed out"));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("{program} failed: {e}"));
            }
        }
    };
    let output = out.join().unwrap_or_default();
    let error = err.join().unwrap_or_default();
    if !status.success() {
        return Err(format!(
            "{program}: {}",
            String::from_utf8_lossy(&error).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&output).into_owned())
}
fn info(title: String, subtitle: String) -> Vec<Row> {
    vec![Row {
        kind: "container-info".into(),
        title,
        subtitle,
        icon: "dialog-information-symbolic".into(),
        action: Action::None,
        score: 900.0,
    }]
}
pub fn loading(engine: Engine) -> Vec<Row> {
    info(
        format!("Loading {} containers…", engine.label()),
        "Checking running containers".into(),
    )
}
pub fn disabled(engine: Engine) -> Vec<Row> {
    info(
        format!("{} integration is disabled", engine.label()),
        "Enable it in Settings → Containers".into(),
    )
}
pub fn sample(query: &Query) -> Vec<Row> {
    sample_with(query, |args, timeout| run(query.engine.program(), args, timeout))
}

fn sample_with(query: &Query, mut run: impl FnMut(&[&str], Duration) -> Result<String, String>) -> Vec<Row> {
    let list = match run(
        &[
            "ps",
            "--filter",
            "status=running",
            "--no-trunc",
            "--format",
            "{{json .ID}}\t{{json .Names}}\t{{json .Image}}\t{{json .Status}}\t{{json .Ports}}",
        ],
        Duration::from_secs(8),
    ) {
        Ok(v) => parse_list(&v),
        Err(e) => {
            return info(
                format!("Could not list {} containers", query.engine.label()),
                e,
            )
        }
    };
    if list.is_empty() {
        return info(
            format!("No running {} containers", query.engine.label()),
            "Start a container to see it here".into(),
        );
    }
    let stats = run(
        &[
            "stats",
            "--no-stream",
            "--format",
            "{{json .ID}}\t{{json .CPUPerc}}\t{{json .MemUsage}}\t{{json .MemPerc}}",
        ],
        Duration::from_secs(8),
    )
    .map(|v| parse_stats(&v))
    .unwrap_or_default();
    let rows: Vec<Row> = list
        .into_iter()
        .filter(|c| {
            [c.name.as_str(), c.id.as_str(), c.image.as_str()]
                .iter()
                .any(|v| v.to_lowercase().contains(&query.text))
        })
        .map(|c| {
            let sample = stats
                .iter()
                .find(|sample| !sample.id.is_empty() && c.id.starts_with(&sample.id));
            let details = ContainerDetails {
                image: c.image.clone(),
                status: c.status,
                ports: c.ports,
                cpu: sample.map(|s| s.cpu.clone()).unwrap_or_default(),
                memory: sample.map(|s| s.memory.clone()).unwrap_or_default(),
                memory_percent: sample.map(|s| s.memory_percent.clone()).unwrap_or_default(),
            };
            let resource = sample
                .map(|s| {
                    format!(
                        "CPU {} · RAM {}",
                        s.cpu,
                        s.memory.split('/').next().unwrap_or("").trim()
                    )
                })
                .unwrap_or_else(|| "CPU / RAM unavailable".into());
            Row {
                kind: "container".into(),
                title: c.name,
                subtitle: format!("{} · {} · {resource}", query.engine.label(), c.image),
                icon: "applications-system-symbolic".into(),
                action: Action::Container {
                    engine: query.engine,
                    id: c.id,
                    operation: Operation::Logs,
                    details,
                },
                score: 900.0,
            }
        })
        .collect();
    if rows.is_empty() {
        info(
            "No matching containers".into(),
            "Try another name, image, or ID".into(),
        )
    } else {
        rows
    }
}
pub fn valid_shell(shell: &str) -> bool {
    !shell.trim().is_empty()
        && shell == shell.trim()
        && !shell.chars().any(|c| c.is_control() || c.is_whitespace())
        && !shell.starts_with('-')
}
pub fn execute(engine: Engine, id: &str, operation: Operation, shell: &str) -> Result<(), String> {
    if id.len() < 12 || id.len() > 64 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("Invalid container ID".into());
    }
    execute_with(engine.program(), id, operation, shell)
}
fn execute_with(program: &str, id: &str, operation: Operation, shell: &str) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    if matches!(operation, Operation::Logs | Operation::Shell) {
        return Err("Container logs and shells need a macOS terminal adapter".into());
    }
    match operation {
        Operation::Stop | Operation::Restart => run(
            program,
            &[
                if operation == Operation::Stop {
                    "stop"
                } else {
                    "restart"
                },
                id,
            ],
            Duration::from_secs(45),
        )
        .map(|_| ()),
        Operation::Logs => {
            crate::quick::terminal::launch_argv(&[program, "logs", "--follow", "--tail", "200", id])
                .map_err(|e| format!("{e:#}"))
        }
        Operation::Shell => {
            if !valid_shell(shell) {
                return Err("Choose a shell executable in Settings → Containers".into());
            }
            crate::quick::terminal::launch_argv(&[program, "exec", "-it", id, shell])
                .map_err(|e| format!("{e:#}"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn prefixes_and_filter_normalization() {
        for (prefix, engine) in [
            ("docker:", Engine::Docker),
            ("DK:", Engine::Docker),
            ("podman:", Engine::Podman),
            ("pd:", Engine::Podman),
        ] {
            assert_eq!(
                parse_query(&format!(" {prefix}  Web  ")),
                Some(Query {
                    engine,
                    text: "web".into()
                })
            );
        }
        assert_eq!(parse_query("docker image"), None);
        assert_eq!(parse_query("dkextra:"), None);
    }
    #[test]
    fn parse_engine_output_and_stats() {
        let rows = parse_list("\"abcdef0123456789\"\t\"web\"\t\"nginx:latest\"\n\"abcdef0123456780\"\t[\"db\"]\t\"postgres\"\n\"-bad\"\t\"x\"\t\"y\"");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1].name, "db");
        assert_eq!(
            parse_stats("\"abcdef012345\"\t\"2.1%\"\t\"12MiB / 1GiB\""),
            vec![Stats {
                id: "abcdef012345".into(),
                cpu: "2.1%".into(),
                memory: "12MiB / 1GiB".into(),
                memory_percent: "".into()
            }]
        );
    }
    #[test]
    fn settings_and_shell_validation() {
        let settings = serde_json::json!({"containers_docker_enabled": true});
        assert!(Engine::Docker.enabled(&settings));
        assert!(!Engine::Podman.enabled(&settings));
        assert!(valid_shell("/bin/bash"));
        assert!(valid_shell("sh"));
        for shell in ["", "sh -c", "-x", "bash\nfoo", " bash"] {
            assert!(!valid_shell(shell));
        }
        assert!(execute(Engine::Docker, "--bad", Operation::Stop, "sh").is_err());
    }
    #[test]
    fn sample_filters_running_containers_and_survives_missing_stats() {
        let engine = |args: &[&str], _| match args[0] {
            "ps" => Ok("\"abcdef0123456789\"\t\"web\"\t\"nginx\"\n\"abcdef0123456780\"\t\"db\"\t\"postgres\"\n".into()),
            "stats" => Err("stats unavailable".into()),
            other => panic!("unexpected engine operation {other}"),
        };
        let query = Query {
            engine: Engine::Podman,
            text: "nginx".into(),
        };
        let rows = sample_with(&query, engine);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].title, "web");
        assert!(rows[0].subtitle.contains("CPU / RAM unavailable"));
        assert!(
            matches!(&rows[0].action, Action::Container { engine: Engine::Podman, id, operation: Operation::Logs, .. } if id == "abcdef0123456789")
        );
        let missing = sample_with(
            &Query {
                text: "missing".into(),
                ..query
            },
            engine,
        );
        assert_eq!(missing[0].title, "No matching containers");
    }
    #[test]
    fn resource_samples_are_matched_by_id_and_actions_use_literal_ids() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let engine = dir.path().join("engine");
        let called = dir.path().join("called");
        let script = format!(
            r##"#!/bin/sh
case "$1" in
ps) printf '%s\n' '"abcdef0123456789"	"web"	"nginx"	"Up 2 hours"	"0.0.0.0:8080->80/tcp"';;
stats) printf '%s\n' '"abcdef012345"	"2.5%"	"20MiB / 1GiB"	"2%"';;
stop|restart) printf '%s\n' "$@" > '{}';;
esac
"##,
            called.display()
        );
        std::fs::write(&engine, script).unwrap();
        std::fs::set_permissions(&engine, std::fs::Permissions::from_mode(0o755)).unwrap();
        let program = engine.to_str().unwrap();
        // A freshly written executable can briefly report ETXTBSY under a
        // parallel test run; retry the sample instead of asserting on the
        // transient "could not list containers" row.
        let mut rows = Vec::new();
        for attempt in 0..10 {
            rows = sample_with(
                &Query {
                    engine: Engine::Docker,
                    text: String::new(),
                },
                |args, timeout| run(program, args, timeout),
            );
            if rows[0].subtitle.contains("CPU 2.5% · RAM 20MiB") {
                break;
            }
            assert!(attempt < 9, "container sample stayed unavailable: {rows:?}");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(rows[0].subtitle.contains("CPU 2.5% · RAM 20MiB"));
        let Action::Container { details, .. } = &rows[0].action else {
            panic!("container action")
        };
        assert_eq!(details.status, "Up 2 hours");
        assert_eq!(details.ports, "0.0.0.0:8080->80/tcp");
        assert_eq!(details.cpu, "2.5%");
        assert_eq!(details.memory, "20MiB / 1GiB");
        assert_eq!(details.memory_percent, "2%");
        for operation in [Operation::Stop, Operation::Restart] {
            execute_with(program, "abcdef0123456789", operation, "sh").unwrap();
            let name = if operation == Operation::Stop {
                "stop"
            } else {
                "restart"
            };
            assert_eq!(
                std::fs::read_to_string(&called).unwrap(),
                format!("{name}\nabcdef0123456789\n")
            );
        }
    }
    #[test]
    fn enabled_switches_are_independent_and_default_off() {
        let settings = serde_json::json!({"containers_podman_enabled": true, "containers_docker_enabled": false});
        assert!(Engine::Podman.enabled(&settings));
        assert!(!Engine::Docker.enabled(&settings));
        assert!(!Engine::Podman.enabled(&serde_json::json!({})));
    }
    #[test]
    fn run_handles_failure_and_timeout() {
        assert!(run(
            "/definitely/missing/snapx-engine",
            &[],
            Duration::from_millis(50)
        )
        .is_err());
        assert!(run("sh", &["-c", "exit 3"], Duration::from_secs(1)).is_err());
        assert!(
            run("sh", &["-c", "exec sleep 1"], Duration::from_millis(50))
                .unwrap_err()
                .contains("timed out")
        );
    }
}
