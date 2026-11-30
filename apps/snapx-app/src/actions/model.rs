use serde::{Deserialize, Serialize};

/// What Enter does with a row.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Action {
    Copy {
        text: String,
    },
    CopySnippet {
        text: String,
    },
    CopyClipboard {
        text: String,
        id: i64,
        pinned: bool,
    },
    RestoreClipboardImage {
        id: i64,
        text: String,
        pinned: bool,
    },
    RestoreClipboardFiles {
        id: i64,
        text: String,
        pinned: bool,
    },
    PinClipboard {
        id: i64,
        pinned: bool,
    },
    SetClipboardCapture {
        enabled: bool,
    },
    DeleteClipboard {
        id: i64,
        text: String,
    },
    ClearClipboard,
    OpenFileBuffer,
    AddBundleToBuffer,
    ExportBackup {
        destination: String,
    },
    RestoreBackup {
        source: String,
    },
    EditSnippets,
    EditQuicklinks,
    StartTimer {
        seconds: u64,
        name: String,
    },
    CancelTimer {
        name: String,
    },
    CompleteReminder {
        id: String,
    },
    CreateEvent {
        date: String,
        title: String,
        recurrence: Option<crate::quick::events::Recurrence>,
    },
    DeleteEvent {
        id: String,
        date: String,
        title: String,
    },
    CreateNote {
        text: String,
    },
    ReopenHistory {
        query: String,
        mode: String,
        #[serde(default)]
        id: Option<String>,
    },
    OpenNote {
        id: String,
    },
    OpenPath {
        path: String,
        directory: bool,
    },
    OpenUrl {
        url: String,
    },
    LaunchApp {
        id: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        files: Vec<std::path::PathBuf>,
    },
    OpenSetting {
        source: snapx_platform_api::SettingsSource,
        id: String,
    },
    InstallApp {
        source: crate::quick::catalog::Source,
        package: String,
        remote: String,
    },
    Container {
        engine: crate::quick::containers::Engine,
        id: String,
        operation: crate::quick::containers::Operation,
        #[serde(default)]
        details: crate::quick::containers::ContainerDetails,
    },
    KillApp {
        pids: Vec<u32>,
        name: String,
    },
    TerminateProcesses {
        processes: Vec<(u32, u64)>,
        name: String,
        #[serde(default)]
        executable_paths: Vec<String>,
    },
    InspectProcesses {
        processes: Vec<(u32, u64)>,
        executable_paths: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        network: Option<crate::quick::network::AppNetwork>,
    },
    SetSearch {
        text: String,
    },
    OmarchyMenu {
        id: String,
        fingerprint: String,
    },
    System {
        id: String,
    },
    Shell {
        command: String,
    },
    Agent {
        prompt: String,
    },
    None,
}

impl Action {
    pub fn process_details(&self) -> Option<(&[(u32, u64)], &[String])> {
        match self {
            Self::TerminateProcesses { processes, executable_paths, .. }
            | Self::InspectProcesses { processes, executable_paths, .. } => Some((processes, executable_paths)),
            _ => None,
        }
    }
}
