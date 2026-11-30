//! Header-driven nettop parsing and pure application aggregation.
use super::{AppNetwork, Connection, Rates};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct ProcessFrame {
    name: String,
    download: Option<u64>,
    upload: Option<u64>,
    connections: Vec<SocketFrame>,
}

struct SocketFrame {
    protocol: String,
    local: String,
    remote: String,
    interface: String,
    state: String,
    download: Option<u64>,
    upload: Option<u64>,
}

#[derive(Default)]
pub(super) struct Frame {
    pub processes: BTreeMap<u32, ProcessFrame>,
    interval: Option<Duration>,
}

#[derive(Default)]
pub(super) struct Parser {
    header: Vec<String>,
    frame: Option<Frame>,
    started: Option<Instant>,
    pid: Option<u32>,
}

// CSV records here are single lines. Reject malformed quoting instead of assigning
// another process's counters to a socket. Empty and trailing fields are significant.
fn csv(line: &str) -> Option<Vec<String>> {
    let mut fields = Vec::new();
    let mut field = String::new();
    let mut chars = line.trim_end_matches('\r').chars().peekable();
    let mut quoted = false;
    let mut closed = false;
    while let Some(c) = chars.next() {
        if quoted {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    quoted = false;
                    closed = true;
                }
            } else {
                field.push(c);
            }
        } else if c == ',' {
            fields.push(std::mem::take(&mut field));
            closed = false;
        } else if c == '"' && field.is_empty() && !closed {
            quoted = true;
        } else if c == '"' || closed {
            return None;
        } else {
            field.push(c);
        }
    }
    if quoted {
        return None;
    }
    fields.push(field);
    Some(fields)
}

impl Parser {
    pub fn push(&mut self, line: &str, now: Instant) -> Option<Frame> {
        let Some(fields) = csv(line) else {
            self.pid = None;
            return None;
        };
        if fields.iter().any(|s| s == "bytes_in") && fields.iter().any(|s| s == "bytes_out") {
            let complete = self.frame.take();
            let interval = self
                .started
                .replace(now)
                .map(|before| now.saturating_duration_since(before))
                .filter(|d| (0.25..=5.0).contains(&d.as_secs_f64()));
            self.frame = Some(Frame {
                interval,
                ..Frame::default()
            });
            self.header = fields;
            self.pid = None;
            return complete;
        }
        let frame = self.frame.as_mut()?;
        let id_column = self.header.iter().position(|s| s.is_empty()).unwrap_or(0);
        let label = fields.get(id_column)?.trim();
        let get = |name: &str| {
            self.header
                .iter()
                .position(|s| s == name)
                .and_then(|i| fields.get(i))
                .map(String::as_str)
                .unwrap_or("")
        };
        let bytes = |name: &str| get(name).parse::<u64>().ok();
        if let Some((protocol, endpoints)) = label
            .split_once(' ')
            .filter(|(p, _)| matches!(*p, "tcp4" | "tcp6" | "udp4" | "udp6"))
        {
            let Some((local, remote)) = endpoints.split_once("<->") else {
                return None;
            };
            if let Some(process) = self.pid.and_then(|pid| frame.processes.get_mut(&pid)) {
                process.connections.push(SocketFrame {
                    protocol: protocol.into(),
                    local: local.into(),
                    remote: remote.into(),
                    interface: get("interface").into(),
                    state: get("state").into(),
                    download: bytes("bytes_in"),
                    upload: bytes("bytes_out"),
                });
            }
        } else {
            self.pid = label
                .rsplit_once('.')
                .and_then(|(_, pid)| pid.parse::<u32>().ok())
                .filter(|p| *p > 0);
            if let Some(pid) = self.pid {
                frame.processes.insert(
                    pid,
                    ProcessFrame {
                        name: label.rsplit_once('.').unwrap().0.into(),
                        download: bytes("bytes_in"),
                        upload: bytes("bytes_out"),
                        connections: Vec::new(),
                    },
                );
            }
        }
        None
    }
}

#[derive(Default)]
pub(super) struct Metadata {
    pub start: Option<u64>,
    pub uid: Option<u32>,
    pub executable: Option<String>,
    pub bundle: Option<String>,
}

struct Group {
    title: String,
    identities: Vec<(u32, u64)>,
    paths: Vec<String>,
    network: AppNetwork,
}

fn sum_rate(total: &mut Option<f64>, value: Option<f64>) {
    if let Some(value) = value {
        *total = Some(total.unwrap_or(0.0) + value);
    }
}

pub(super) fn rows(
    frame: Frame,
    sequence: u64,
    mut metadata: impl FnMut(u32) -> Metadata,
) -> Vec<crate::quick::launcher::Row> {
    use crate::quick::launcher::{Action, Row};
    let seconds = frame.interval.map(|d| d.as_secs_f64());
    let rate = |n: Option<u64>| n.zip(seconds).map(|(n, seconds)| n as f64 / seconds);
    let make = |key: String, all_connections| AppNetwork {
        key,
        sequence,
        all_connections,
        warming_up: seconds.is_none(),
        partial: false,
        rates: Rates::default(),
        connections: Vec::new(),
    };
    let mut groups = BTreeMap::<String, Group>::new();
    let mut all = Group {
        title: "All connections".into(),
        identities: Vec::new(),
        paths: Vec::new(),
        network: make("all".into(), true),
    };
    for (pid, process) in frame.processes {
        let meta = metadata(pid);
        let owner = meta.bundle.as_ref().or(meta.executable.as_ref());
        let key = owner
            .map(|owner| format!("{:?}:{owner}", meta.uid))
            .unwrap_or_else(|| format!("pid:{pid}:{:?}", meta.start));
        let title = meta
            .bundle
            .as_ref()
            .and_then(|p| std::path::Path::new(p).file_stem())
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| process.name.clone());
        let group = groups.entry(key.clone()).or_insert_with(|| Group {
            title,
            identities: Vec::new(),
            paths: Vec::new(),
            network: make(key, false),
        });
        let download = rate(process.download);
        let upload = rate(process.upload);
        for target in [&mut *group, &mut all] {
            if let Some(start) = meta.start {
                target.identities.push((pid, start));
            }
            if let Some(path) = &meta.executable {
                target.paths.push(path.clone());
            }
            sum_rate(&mut target.network.rates.download, download);
            sum_rate(&mut target.network.rates.upload, upload);
            target.network.partial |=
                process.download.is_none() || process.upload.is_none() || meta.start.is_none();
        }
        let mut duplicates = BTreeMap::<String, usize>::new();
        for socket in process.connections {
            let base = format!(
                "{pid}:{:?}:{}:{}:{}:{}",
                meta.start, socket.protocol, socket.local, socket.remote, socket.interface
            );
            let ordinal = duplicates.entry(base.clone()).or_default();
            *ordinal += 1;
            let connection = Connection {
                id: format!("{base}:{ordinal}"),
                pid,
                process: process.name.clone(),
                protocol: socket.protocol,
                local: socket.local,
                remote: socket.remote,
                interface: socket.interface,
                state: socket.state,
                executable: meta.executable.clone(),
                rates: Rates {
                    download: rate(socket.download),
                    upload: rate(socket.upload),
                },
            };
            group.network.connections.push(connection.clone());
            all.network.connections.push(connection);
        }
    }
    let mut groups: Vec<_> = groups.into_values().collect();
    groups.sort_by(|a, b| {
        b.network
            .rates
            .activity()
            .total_cmp(&a.network.rates.activity())
            .then_with(|| a.title.cmp(&b.title))
    });
    groups.insert(0, all);
    groups
        .into_iter()
        .map(|mut group| {
            group.paths.sort();
            group.paths.dedup();
            let n = &group.network;
            Row {
                kind: "resource".into(),
                title: group.title,
                subtitle: format!(
                    "Down: {} · Up: {} · {} connections{}",
                    Rates::display(n.rates.download),
                    Rates::display(n.rates.upload),
                    n.connections.len(),
                    if n.warming_up {
                        " · Sampling…"
                    } else if n.partial {
                        " · partial"
                    } else {
                        ""
                    }
                ),
                icon: "network-workgroup-symbolic".into(),
                score: if n.all_connections { 1001.0 } else { 1000.0 },
                action: Action::InspectProcesses {
                    processes: group.identities,
                    executable_paths: group.paths,
                    network: Some(group.network),
                },
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    const HEADER: &str = "time,,interface,state,bytes_in,bytes_out,";
    fn line(parser: &mut Parser, text: &str, now: Instant) {
        assert!(parser.push(text, now).is_none());
    }
    #[test]
    fn csv_preserves_empty_fields_and_quotes() {
        assert_eq!(
            csv("a,,\"b,c\",\"d\"\"e\",\r").unwrap(),
            ["a", "", "b,c", "d\"e", ""]
        );
        assert!(csv("\"bad").is_none());
        assert!(csv("\"a\"bad,b").is_none());
    }
    #[test]
    fn frames_keep_owner_ipv6_wildcards_and_missing_counters() {
        let mut p = Parser::default();
        let t = Instant::now();
        line(&mut p, HEADER, t);
        line(&mut p, "12:00:00,\"A.B, C.42\",,,900,200,", t);
        line(&mut p, "12:00:00,tcp6 ::1.80<->*.*,lo0,Listen,,,", t);
        let frame = p.push(HEADER, t + Duration::from_secs(1)).unwrap();
        assert_eq!(frame.processes[&42].name, "A.B, C");
        assert_eq!(frame.processes[&42].connections[0].remote, "*.*");
        let result = rows(frame, 1, |_| Metadata::default());
        let Action::InspectProcesses {
            network: Some(data),
            ..
        } = &result[1].action
        else {
            panic!()
        };
        assert!(data.warming_up);
        assert!(data.rates.download.is_none());
        assert!(data.connections[0].rates.download.is_none());
    }
    use crate::quick::launcher::Action;
    #[test]
    fn deltas_use_interval_not_cumulative_subtraction_and_headers_can_reorder() {
        let mut p = Parser::default();
        let t = Instant::now();
        line(&mut p, HEADER, t);
        p.push(
            "time,,bytes_out,state,interface,bytes_in,",
            t + Duration::from_secs(2),
        );
        line(&mut p, "12:00:02,App.9,20,,,100,", t);
        line(&mut p, "12:00:02,udp4 *:9<->*:*,20,,en0,100,", t);
        let frame = p.push(HEADER, t + Duration::from_secs(4)).unwrap();
        let result = rows(frame, 2, |_| Metadata::default());
        let Action::InspectProcesses {
            network: Some(data),
            ..
        } = &result[1].action
        else {
            panic!()
        };
        assert_eq!(data.rates.download, Some(50.0));
        assert_eq!(data.connections[0].rates.upload, Some(10.0));
        assert!(data.connections[0].matches("EN0"));
    }
    #[test]
    fn keeps_every_group_and_duplicate_socket_with_distinct_keys() {
        let mut p = Parser::default();
        let t = Instant::now();
        line(&mut p, HEADER, t);
        for pid in 1..=8 {
            line(&mut p, &format!("0,App.{pid},,,0,0,"), t);
            for _ in 0..2 {
                line(&mut p, "0,tcp4 1:2<->3:4,en0,Established,0,0,", t);
            }
        }
        let frame = p.push(HEADER, t + Duration::from_secs(1)).unwrap();
        let result = rows(frame, 1, |_| Metadata::default());
        assert_eq!(result.len(), 9);
        let Action::InspectProcesses {
            network: Some(data),
            ..
        } = &result[0].action
        else {
            panic!()
        };
        assert_eq!(data.connections.len(), 16);
        assert_ne!(data.connections[0].id, data.connections[1].id);
    }
    #[test]
    fn groups_helpers_by_bundle_and_rejects_unreliable_intervals() {
        let mut p = Parser::default();
        let t = Instant::now();
        line(&mut p, HEADER, t);
        p.push(HEADER, t + Duration::from_secs(10));
        for pid in [9, 10] {
            line(&mut p, &format!("0,Helper.{pid},,,100,200,"), t);
        }
        let frame = p.push(HEADER, t + Duration::from_secs(11)).unwrap();
        let result = rows(frame, 1, |pid| Metadata {
            start: Some(pid as u64),
            uid: Some(501),
            executable: Some(format!("/Applications/A.app/Contents/MacOS/{pid}")),
            bundle: Some("/Applications/A.app".into()),
        });
        assert_eq!(result.len(), 2);
        let Action::InspectProcesses {
            network: Some(data),
            executable_paths,
            processes,
        } = &result[1].action
        else {
            panic!()
        };
        assert!(data.warming_up);
        assert_eq!(executable_paths.len(), 2);
        assert_eq!(processes.len(), 2);
    }
}
