//! Internal file-hit opening plans. This does not add a CLI wire action or viewer discovery policy.
use std::path::Path;
use std::process::{Command, Stdio};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoteTarget {
    Joplin { id: String },
    Obsidian,
}
#[derive(Debug, Clone)]
pub struct OpenRequest {
    pub path: String,
    pub kind: String,
    pub segment: String,
    pub location: Option<f64>,
    pub focus: Option<f64>,
    pub note: Option<NoteTarget>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenCommand {
    pub program: String,
    pub arguments: Vec<String>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenPlan {
    pub primary: Option<OpenCommand>,
    pub fallback: String,
}

pub fn uri_component(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}
pub fn note_uri(request: &OpenRequest) -> Option<String> {
    match request.note.as_ref()? {
        NoteTarget::Joplin { id } => Some(format!("joplin://x-callback-url/openNote?id={id}")),
        NoteTarget::Obsidian => Some(format!(
            "obsidian://open?path={}",
            uri_component(&request.path)
        )),
    }
}
pub fn page_command(viewer: &str, page: f64, path: &str) -> Option<(String, Vec<String>)> {
    if !page.is_finite() {
        return None;
    }
    let (program, flag) = match viewer.trim_end_matches(".desktop") {
        "org.gnome.Evince" => ("evince", "-i"),
        "org.gnome.Papers" => ("papers", "-i"),
        "okularApplication_pdf"
        | "okularApplication_comicbook"
        | "okularApplication_djvu"
        | "org.kde.okular" => ("okular", "-p"),
        "atril" => ("atril", "-i"),
        "xreader" => ("xreader", "-i"),
        "org.pwmt.zathura" => ("zathura", "-P"),
        _ => return None,
    };
    Some((
        program.into(),
        vec![flag.into(), (page.max(1.0) as u64).to_string(), path.into()],
    ))
}
pub fn plan_open(request: &OpenRequest, viewer: &str, code_editor: &str) -> OpenPlan {
    if let Some(uri) = note_uri(request) {
        return OpenPlan {
            primary: None,
            fallback: uri,
        };
    }
    let mut plan = OpenPlan {
        primary: None,
        fallback: request.path.clone(),
    };
    let Some(location) = request
        .focus
        .or(request.location)
        .filter(|n| n.is_finite() && *n >= 0.0)
    else {
        return plan;
    };
    let primary = if request.kind == "pdf" && request.segment != "name" {
        page_command(viewer, request.location.unwrap_or(location), &request.path)
    } else if matches!(
        (request.kind.as_str(), request.segment.as_str()),
        ("video", "frame") | ("audio", "audio")
    ) {
        let (program, flag) = match viewer {
            "vlc" | "org.videolan.VLC" => ("vlc", format!("--start-time={location:.1}")),
            "io.github.celluloid_player.Celluloid" => {
                ("celluloid", format!("--mpv-start={location:.1}"))
            }
            "mpv" => ("mpv", format!("--start={location:.1}")),
            _ => ("", String::new()),
        };
        (!program.is_empty()).then(|| (program.to_owned(), vec![flag, request.path.clone()]))
    } else if request.segment == "lines" {
        let line = location.max(1.0) as u64;
        let args = match code_editor {
            "code" | "codium" | "cursor" | "windsurf" => {
                vec!["-g".into(), format!("{}:{line}", request.path)]
            }
            "zed" | "subl" => vec![format!("{}:{line}", request.path)],
            "pycharm" | "idea" | "clion" | "goland" | "webstorm" | "rustrover" => {
                vec!["--line".into(), line.to_string(), request.path.clone()]
            }
            "kate" => vec!["-l".into(), line.to_string(), request.path.clone()],
            "gnome-text-editor" | "gedit" => vec![format!("+{line}"), request.path.clone()],
            _ => Vec::new(),
        };
        (!args.is_empty()).then(|| (code_editor.to_owned(), args))
    } else {
        None
    };
    plan.primary = primary.map(|(program, arguments)| OpenCommand { program, arguments });
    plan
}
pub trait OpenPorts {
    fn spawn(&mut self, program: &str, arguments: &[String]) -> bool;
    fn open_uri(&mut self, uri: &str) -> bool;
}
/// The system opener: Launch Services on macOS, `xdg-open` on Linux.
pub fn opener() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        "/usr/bin/open"
    }
    #[cfg(not(target_os = "macos"))]
    {
        "xdg-open"
    }
}

pub struct NativeOpenPorts;
impl OpenPorts for NativeOpenPorts {
    fn spawn(&mut self, program: &str, arguments: &[String]) -> bool {
        Command::new(program)
            .args(arguments)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .is_ok()
    }
    fn open_uri(&mut self, uri: &str) -> bool {
        self.spawn(opener(), &[uri.to_owned()])
    }
}
pub fn execute_open(plan: &OpenPlan, ports: &mut impl OpenPorts) -> bool {
    if let Some(command) = &plan.primary {
        if ports.spawn(&command.program, &command.arguments) {
            return true;
        }
    }
    ports.open_uri(&plan.fallback)
}
/// The desktop adapter performs the D-Bus call on its existing worker and supplies the opener.
pub fn reveal_with(path: &str, show: impl FnOnce(&str) -> bool, open: impl FnOnce(&str)) {
    if !show(path) {
        let parent = Path::new(path)
            .parent()
            .filter(|p| !p.as_os_str().is_empty());
        open(
            &parent
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.to_owned()),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn request(kind: &str, segment: &str) -> OpenRequest {
        OpenRequest {
            path: "/tmp/النيل $HOME;file.pdf".into(),
            kind: kind.into(),
            segment: segment.into(),
            location: Some(3.0),
            focus: Some(9.5),
            note: None,
        }
    }
    #[derive(Default)]
    struct Ports {
        primary_succeeds: bool,
        fallback_succeeds: bool,
        calls: Vec<(String, Vec<String>)>,
    }
    impl OpenPorts for Ports {
        fn spawn(&mut self, program: &str, args: &[String]) -> bool {
            self.calls.push((program.into(), args.to_vec()));
            self.primary_succeeds
        }
        fn open_uri(&mut self, uri: &str) -> bool {
            self.calls.push(("open".into(), vec![uri.into()]));
            self.fallback_succeeds
        }
    }
    #[test]
    fn precise_opening_uses_original_page_and_focused_media_time_with_literal_paths() {
        let pdf = request("pdf", "page");
        for (viewer, program, flag) in [
            ("org.gnome.Evince.desktop", "evince", "-i"),
            ("org.gnome.Papers", "papers", "-i"),
            ("org.kde.okular", "okular", "-p"),
            ("okularApplication_comicbook", "okular", "-p"),
            ("okularApplication_djvu", "okular", "-p"),
            ("atril", "atril", "-i"),
            ("xreader", "xreader", "-i"),
            ("org.pwmt.zathura", "zathura", "-P"),
        ] {
            assert_eq!(
                plan_open(&pdf, viewer, "").primary,
                Some(OpenCommand {
                    program: program.into(),
                    arguments: vec![flag.into(), "3".into(), pdf.path.clone()]
                })
            );
        }
        for (viewer, program, flag) in [
            ("vlc", "vlc", "--start-time=9.5"),
            ("org.videolan.VLC", "vlc", "--start-time=9.5"),
            (
                "io.github.celluloid_player.Celluloid",
                "celluloid",
                "--mpv-start=9.5",
            ),
            ("mpv", "mpv", "--start=9.5"),
        ] {
            for (kind, segment) in [("audio", "audio"), ("video", "frame")] {
                let req = request(kind, segment);
                assert_eq!(
                    plan_open(&req, viewer, "").primary,
                    Some(OpenCommand {
                        program: program.into(),
                        arguments: vec![flag.into(), req.path]
                    })
                );
            }
        }
    }
    #[test]
    fn code_editor_families_keep_exact_line_arguments() {
        for editor in [
            "code",
            "codium",
            "cursor",
            "windsurf",
            "zed",
            "subl",
            "pycharm",
            "idea",
            "clion",
            "goland",
            "webstorm",
            "rustrover",
            "kate",
            "gnome-text-editor",
            "gedit",
        ] {
            let req = request("text", "lines");
            let command = plan_open(&req, "", editor).primary.unwrap();
            assert_eq!(command.program, editor);
            let expected = match editor {
                "code" | "codium" | "cursor" | "windsurf" => {
                    vec!["-g".into(), format!("{}:9", req.path)]
                }
                "zed" | "subl" => vec![format!("{}:9", req.path)],
                "kate" => vec!["-l".into(), "9".into(), req.path],
                "gnome-text-editor" | "gedit" => vec!["+9".into(), req.path],
                _ => vec!["--line".into(), "9".into(), req.path],
            };
            assert_eq!(command.arguments, expected);
        }
    }
    #[test]
    fn unsupported_invalid_or_failed_precise_opening_falls_back_once() {
        for (kind, segment, viewer, editor) in [
            ("pdf", "name", "org.kde.okular", ""),
            ("pdf", "page", "unknown", ""),
            ("audio", "audio", "unknown", ""),
            ("text", "lines", "", "unknown"),
            ("text", "name", "", ""),
        ] {
            assert!(plan_open(&request(kind, segment), viewer, editor)
                .primary
                .is_none());
        }
        for location in [None, Some(-1.0), Some(f64::NAN), Some(f64::INFINITY)] {
            let mut req = request("pdf", "page");
            req.focus = location;
            req.location = location;
            assert!(plan_open(&req, "org.kde.okular", "").primary.is_none());
        }
        let plan = plan_open(&request("pdf", "page"), "org.kde.okular", "");
        let mut ports = Ports {
            fallback_succeeds: true,
            ..Default::default()
        };
        assert!(execute_open(&plan, &mut ports));
        assert_eq!(ports.calls.len(), 2);
        ports.calls.clear();
        ports.primary_succeeds = true;
        assert!(execute_open(&plan, &mut ports));
        assert_eq!(ports.calls.len(), 1);
        ports.primary_succeeds = false;
        ports.fallback_succeeds = false;
        assert!(!execute_open(&plan, &mut ports));
    }
    #[test]
    fn notes_use_their_own_apps_and_reveal_fallback_preserves_paths() {
        let mut req = request("text", "name");
        req.note = Some(NoteTarget::Joplin {
            id: "stable-note".into(),
        });
        assert_eq!(
            plan_open(&req, "", "").fallback,
            "joplin://x-callback-url/openNote?id=stable-note"
        );
        req.note = Some(NoteTarget::Obsidian);
        assert_eq!(
            note_uri(&req).unwrap(),
            format!("obsidian://open?path={}", uri_component(&req.path))
        );
        assert_eq!(
            uri_component("Az~ /النيل"),
            "Az~%20%2F%D8%A7%D9%84%D9%86%D9%8A%D9%84"
        );
        let opened = std::cell::RefCell::new(Vec::new());
        reveal_with(
            "/tmp/النيل file",
            |_| false,
            |p| opened.borrow_mut().push(p.to_owned()),
        );
        reveal_with(
            "relative",
            |_| false,
            |p| opened.borrow_mut().push(p.to_owned()),
        );
        reveal_with("/tmp/unused", |_| true, |_| panic!("already revealed"));
        assert_eq!(*opened.borrow(), vec!["/tmp", "relative"]);
    }
}
