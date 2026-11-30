//! Typed platform effects returned by the engine to a remote shell.
//!
//! The engine plans and authorizes actions; it never runs a desktop command on behalf of a
//! remote shell. A shell executes [`Effect`] values with its own platform adapters (GDK/GIO on
//! Linux, `NSWorkspace`/`NSPasteboard` in a native macOS shell) and reports the outcome.
//!
//! The wire shape is one JSON object per effect with a `kind` tag:
//!
//! ```json
//! {"kind":"open","path":"/home/me/notes.md"}
//! {"kind":"clipboard_write","payload":{"kind":"text","text":"hello"}}
//! {"kind":"system","action":{"kind":"lock"}}
//! ```
//!
//! Every variant is additive: a new kind may appear, so shells must ignore unknown kinds and
//! report them as unsupported instead of failing the whole reply.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// The largest image the engine inlines into an effect. Larger images become a bounded
/// [`ClipboardImage::Blob`] reference instead of an unbounded JSON byte array.
pub const MAX_INLINE_CLIPBOARD_BYTES: usize = 4 * 1024 * 1024;

/// Where to place the cursor after opening a document.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Location {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column: Option<u32>,
}

impl Location {
    pub fn line(line: u32) -> Self {
        Self {
            line: Some(line),
            column: None,
        }
    }

    pub fn at(line: u32, column: u32) -> Self {
        Self {
            line: Some(line),
            column: Some(column),
        }
    }
}

/// A clipboard payload the shell writes with its native pasteboard API.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ClipboardPayload {
    Text { text: String },
    Image { mime: String, image: ClipboardImage },
    Files { uris: Vec<String> },
}

impl ClipboardPayload {
    pub fn text(text: impl Into<String>) -> Self {
        Self::Text { text: text.into() }
    }

    pub fn files(uris: Vec<String>) -> Self {
        Self::Files { uris }
    }

    pub fn image(id: i64, mime: impl Into<String>, bytes: Vec<u8>) -> Self {
        Self::Image {
            mime: mime.into(),
            image: ClipboardImage::bounded(id, bytes),
        }
    }

    /// True when the payload contains image bytes that were moved behind a blob reference.
    pub fn blob(&self) -> Option<&ClipboardImage> {
        match self {
            Self::Image { image, .. } => {
                matches!(image, ClipboardImage::Blob { .. }).then_some(image)
            }
            _ => None,
        }
    }
}

/// Image data in an effect. Small images are inlined; large ones stay in the engine's
/// clipboard store and are referenced by row id plus their exact length.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ClipboardImage {
    Inline { bytes: Vec<u8> },
    Blob { id: i64, byte_len: u64 },
}

impl ClipboardImage {
    /// Keep the cap in one place: the same bytes are inline here and on the wire.
    pub fn bounded(id: i64, bytes: Vec<u8>) -> Self {
        if bytes.len() <= MAX_INLINE_CLIPBOARD_BYTES {
            Self::Inline { bytes }
        } else {
            Self::Blob {
                id,
                byte_len: bytes.len() as u64,
            }
        }
    }
}

/// A semantic system command. The shell maps it to its native API; a Linux shell keeps the
/// existing logind/systemctl/Hyprland adapters.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SystemAction {
    Lock,
    Suspend,
    Logout,
    Restart,
    Shutdown,
    WindowLeft,
    WindowRight,
    WindowUp,
    WindowDown,
    Maximize,
    Float,
    CloseWindow,
    Workspace { number: u8 },
    MoveWorkspace { number: u8 },
}

impl SystemAction {
    /// Parse the launcher's stable system ids. Unknown ids stay engine-side errors.
    pub fn from_id(id: &str) -> Option<Self> {
        let workspace = |value: &str| -> Option<u8> {
            let number: u8 = value.parse().ok()?;
            (1..=10).contains(&number).then_some(number)
        };
        let action = match id {
            "lock" => Self::Lock,
            "sleep" => Self::Suspend,
            "logout" => Self::Logout,
            "restart" => Self::Restart,
            "shutdown" => Self::Shutdown,
            "window_left" => Self::WindowLeft,
            "window_right" => Self::WindowRight,
            "window_up" => Self::WindowUp,
            "window_down" => Self::WindowDown,
            "maximize" | "fullscreen" => Self::Maximize,
            "float" => Self::Float,
            "close_window" => Self::CloseWindow,
            _ => {
                if let Some(number) = id.strip_prefix("move_workspace_") {
                    Self::MoveWorkspace {
                        number: workspace(number)?,
                    }
                } else {
                    Self::Workspace {
                        number: workspace(id.strip_prefix("workspace_")?)?,
                    }
                }
            }
        };
        Some(action)
    }

    /// The launcher id this action came from, preserved for the Linux in-process adapter.
    pub fn id(&self) -> String {
        match self {
            Self::Lock => "lock".into(),
            Self::Suspend => "sleep".into(),
            Self::Logout => "logout".into(),
            Self::Restart => "restart".into(),
            Self::Shutdown => "shutdown".into(),
            Self::WindowLeft => "window_left".into(),
            Self::WindowRight => "window_right".into(),
            Self::WindowUp => "window_up".into(),
            Self::WindowDown => "window_down".into(),
            Self::Maximize => "maximize".into(),
            Self::Float => "float".into(),
            Self::CloseWindow => "close_window".into(),
            Self::Workspace { number } => format!("workspace_{number}"),
            Self::MoveWorkspace { number } => format!("move_workspace_{number}"),
        }
    }
}

/// One authorized platform effect.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Effect {
    Open {
        path: PathBuf,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        location: Option<Location>,
        /// Optional human context ("opening quicklink") used by in-process adapters.
        /// Not part of the wire contract; remote shells derive their own message from `path`.
        #[serde(skip)]
        context: String,
    },
    Reveal {
        path: PathBuf,
    },
    OpenUrl {
        url: String,
    },
    LaunchApp {
        app_id: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        files: Vec<PathBuf>,
    },
    LaunchSetting {
        argv: Vec<String>,
    },
    ClipboardWrite {
        payload: ClipboardPayload,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        snippet: bool,
    },
    /// Restore a clipboard image row. `payload` is always a [`ClipboardPayload::Image`].
    ClipboardRestoreImage {
        id: i64,
        payload: ClipboardPayload,
    },
    /// Restore a clipboard file-list row. `payload` is always a [`ClipboardPayload::Files`].
    ClipboardRestoreFiles {
        id: i64,
        payload: ClipboardPayload,
    },
    System {
        action: SystemAction,
    },
    Shell {
        /// The command as the user typed it; a shell may run it in a terminal.
        command: String,
        /// A direct argv representation for shells that spawn without a shell wrapper.
        argv: Vec<String>,
    },
    Agent {
        prompt: String,
    },
    Container {
        engine: String,
        id: String,
        operation: String,
        shell: String,
    },
    InstallApp {
        source: String,
        package: String,
        remote: String,
    },
    Omarchy {
        id: String,
        fingerprint: String,
    },
    KillProcesses {
        pids: Vec<u32>,
    },
    TerminateProcesses {
        processes: Vec<(u32, u64)>,
    },
    /// The shell must show this dialog and call `launcher_confirm` with the token.
    /// The token is opaque, unguessable, single-use and expires after 60 seconds.
    Confirm {
        token: String,
        title: String,
        message: String,
        accept: String,
    },
    Unsupported {
        reason: String,
    },
}

impl Effect {
    /// The stable `kind` tag used on the wire.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Open { .. } => "open",
            Self::Reveal { .. } => "reveal",
            Self::OpenUrl { .. } => "open_url",
            Self::LaunchApp { .. } => "launch_app",
            Self::LaunchSetting { .. } => "launch_setting",
            Self::ClipboardWrite { .. } => "clipboard_write",
            Self::ClipboardRestoreImage { .. } => "clipboard_restore_image",
            Self::ClipboardRestoreFiles { .. } => "clipboard_restore_files",
            Self::System { .. } => "system",
            Self::Shell { .. } => "shell",
            Self::Agent { .. } => "agent",
            Self::Container { .. } => "container",
            Self::InstallApp { .. } => "install_app",
            Self::Omarchy { .. } => "omarchy",
            Self::KillProcesses { .. } => "kill_processes",
            Self::TerminateProcesses { .. } => "terminate_processes",
            Self::Confirm { .. } => "confirm",
            Self::Unsupported { .. } => "unsupported",
        }
    }

    /// `Confirm` and `Unsupported` are not executable platform effects.
    pub fn is_actionable(&self) -> bool {
        !matches!(self, Self::Confirm { .. } | Self::Unsupported { .. })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effects_serialize_with_stable_kind_tags() {
        let open = Effect::Open {
            path: PathBuf::from("/tmp/report.pdf"),
            location: Some(Location::at(4, 2)),
            context: String::new(),
        };
        assert_eq!(
            serde_json::to_value(&open).unwrap(),
            serde_json::json!({
                "kind": "open",
                "path": "/tmp/report.pdf",
                "location": {"line": 4, "column": 2}
            })
        );
        let write = Effect::ClipboardWrite {
            payload: ClipboardPayload::text("مرحبا"),
            snippet: false,
        };
        assert_eq!(
            serde_json::to_value(&write).unwrap(),
            serde_json::json!({
                "kind": "clipboard_write",
                "payload": {"kind": "text", "text": "مرحبا"}
            })
        );
        assert_eq!(Effect::System { action: SystemAction::Lock }.kind(), "system");
    }

    #[test]
    fn system_ids_round_trip() {
        for (id, expected) in [
            ("lock", SystemAction::Lock),
            ("sleep", SystemAction::Suspend),
            ("logout", SystemAction::Logout),
            ("restart", SystemAction::Restart),
            ("shutdown", SystemAction::Shutdown),
            ("window_left", SystemAction::WindowLeft),
            ("window_down", SystemAction::WindowDown),
            ("maximize", SystemAction::Maximize),
            ("float", SystemAction::Float),
            ("close_window", SystemAction::CloseWindow),
            ("workspace_7", SystemAction::Workspace { number: 7 }),
            (
                "move_workspace_10",
                SystemAction::MoveWorkspace { number: 10 },
            ),
        ] {
            assert_eq!(SystemAction::from_id(id), Some(expected.clone()), "{id}");
            assert_eq!(expected.id(), id);
        }
        assert!(SystemAction::from_id("workspace_0").is_none());
        assert!(SystemAction::from_id("workspace_11").is_none());
        assert!(SystemAction::from_id("unknown").is_none());
    }

    #[test]
    fn image_payloads_inline_up_to_the_single_cap() {
        let inline = ClipboardImage::bounded(9, vec![1, 2, 3]);
        assert!(matches!(inline, ClipboardImage::Inline { .. }));
        let large = ClipboardImage::bounded(9, vec![0; MAX_INLINE_CLIPBOARD_BYTES + 1]);
        assert_eq!(
            large,
            ClipboardImage::Blob {
                id: 9,
                byte_len: MAX_INLINE_CLIPBOARD_BYTES as u64 + 1,
            }
        );
        let payload = ClipboardPayload::image(9, "image/png", vec![0; MAX_INLINE_CLIPBOARD_BYTES + 1]);
        assert!(payload.blob().is_some());
        let value = serde_json::to_value(&payload).unwrap();
        assert_eq!(value["kind"], "image");
        assert_eq!(value["image"]["kind"], "blob");
        assert_eq!(value["image"]["id"], 9);
        assert!(value["image"].get("bytes").is_none());
    }
}
