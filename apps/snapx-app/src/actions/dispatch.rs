//! Pure action planning and explicit execution.
//!
//! `plan` authorizes through the shared policy and resolves the data an action needs. It never
//! spawns a process or writes the clipboard. `execute_plan` applies the engine's pure state
//! changes and then performs the platform effects through `ActionPorts`. A remote shell calls
//! `plan` and executes only the returned effects with its own adapters.
use super::{
    decide, Action, ActionDecision, ActionPorts, ActionTicket, ClientContext, ClientKind,
    PreparedAction,
};
use crate::quick::{catalog, containers, launcher::Launcher, notes};
use anyhow::{bail, Context, Result};
use snapx_platform_api::effects::{ClipboardImage, ClipboardPayload, Effect, SystemAction};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActionOutcome;
#[derive(Debug)]
pub enum ActionCompletion {
    Completed(ActionOutcome),
    Scheduled(ActionTicket),
}

/// A pure engine-side mutation. These run in the engine even in effects mode.
#[derive(Debug, Clone)]
pub enum StateChange {
    SetClipboardCapture {
        path: PathBuf,
        enabled: bool,
    },
    PinClipboard {
        id: i64,
        pinned: bool,
    },
    DeleteClipboard {
        id: i64,
        text: String,
    },
    ClearClipboard,
    ExportBackup {
        destination: PathBuf,
    },
    PrepareSnippetEditor {
        path: PathBuf,
    },
    CompleteReminder {
        path: PathBuf,
        id: String,
    },
    CreateEvent {
        path: PathBuf,
        date: String,
        title: String,
        recurrence: Option<crate::quick::events::Recurrence>,
    },
    CreateNote {
        path: PathBuf,
        text: String,
    },
    RecordAppLaunch {
        id: String,
    },
}

/// The split between engine state and shell-owned platform effects.
#[derive(Debug, Clone, Default)]
pub struct EffectPlan {
    /// Pure state changes, applied before effects.
    pub state: Vec<StateChange>,
    /// Platform effects the shell must execute.
    pub effects: Vec<Effect>,
    /// Pure state changes that only make sense after the effects succeeded.
    pub after_effects: Vec<StateChange>,
    /// Whether the action starts something rather than completing synchronously.
    pub scheduled: bool,
    /// A planning read already opened the clipboard, so execution must not reopen it.
    pub clipboard_open: bool,
    /// The in-process completion latch. Shell plans leave this empty.
    pub ticket: Option<ActionTicket>,
}

impl EffectPlan {
    /// Effects that a shell must execute; confirmation/unsupported values stay visible on the wire.
    pub fn actionable(&self) -> impl Iterator<Item = &Effect> {
        self.effects.iter().filter(|effect| effect.is_actionable())
    }
}

pub fn execute(
    action: &Action,
    context: &ClientContext,
    launcher: &Launcher,
    ports: &mut impl ActionPorts,
) -> Result<ActionCompletion> {
    if context.kind == ClientKind::Shell {
        bail!("shell clients receive typed effects and must not execute them in the engine");
    }
    match decide(action, context) {
        ActionDecision::Ready(prepared) => dispatch(prepared, launcher, ports),
        ActionDecision::Rejected(error) => Err(error.into()),
        ActionDecision::UiRequired(_) | ActionDecision::ConfirmationRequired(_) => {
            bail!("This action requires the running launcher")
        }
    }
}

pub fn dispatch(
    prepared: PreparedAction,
    launcher: &Launcher,
    ports: &mut impl ActionPorts,
) -> Result<ActionCompletion> {
    if prepared.context().kind == ClientKind::Shell {
        bail!("shell clients receive typed effects and must not execute them in the engine");
    }
    let plan = plan(&prepared, launcher, ports)?;
    execute_plan(plan, launcher, ports)
}

/// Authorize and resolve payloads without spawning a process or writing the clipboard.
/// The only platform read is the clipboard read needed to expand a snippet placeholder.
pub fn plan(
    prepared: &PreparedAction,
    launcher: &Launcher,
    ports: &mut impl ActionPorts,
) -> Result<EffectPlan> {
    anyhow::ensure!(
        launcher.action_enabled(prepared.action()),
        "This launcher provider or action is disabled in Settings"
    );
    let legacy = launcher.legacy_setting_target(prepared.action())
        .map(|(source, id)| Action::OpenSetting { source, id });
    let action = legacy.as_ref().unwrap_or_else(|| prepared.action());
    let mut plan = EffectPlan {
        ticket: Some(prepared.ticket()),
        ..Default::default()
    };
    let state = &mut plan.state;
    match action {
        Action::Copy { text } | Action::CopyClipboard { text, .. } => {
            plan.effects.push(Effect::ClipboardWrite {
                payload: ClipboardPayload::text(text.clone()),
                snippet: false,
            });
        }
        Action::CopySnippet { text } => {
            // `{clipboard}` is the only placeholder that needs a platform read. Literal snippets
            // stay pure so effects mode can answer them on a headless host.
            if text.contains("{clipboard}") {
                ports.clipboard_open()?;
                plan.clipboard_open = true;
            }
            let expanded = launcher.expand_snippet(text, || ports.clipboard_read())?;
            plan.effects.push(Effect::ClipboardWrite {
                payload: ClipboardPayload::text(expanded),
                snippet: true,
            });
        }
        Action::RestoreClipboardFiles { id, .. } => {
            let files = launcher
                .clipboard
                .as_ref()
                .context("clipboard history unavailable")?
                .files(*id)?;
            plan.effects.push(Effect::ClipboardRestoreFiles {
                id: *id,
                payload: ClipboardPayload::files(files),
            });
        }
        Action::RestoreClipboardImage { id, .. } => {
            let (mime, data) = launcher
                .clipboard
                .as_ref()
                .context("clipboard history unavailable")?
                .image(*id)?;
            plan.effects.push(Effect::ClipboardRestoreImage {
                id: *id,
                payload: ClipboardPayload::image(*id, mime, data),
            });
        }
        Action::SetClipboardCapture { enabled } => {
            state.push(StateChange::SetClipboardCapture {
                path: ports.paths().clipboard_config,
                enabled: *enabled,
            });
        }
        Action::PinClipboard { id, pinned } => {
            state.push(StateChange::PinClipboard {
                id: *id,
                pinned: *pinned,
            });
        }
        Action::DeleteClipboard { id, text } => {
            state.push(StateChange::DeleteClipboard {
                id: *id,
                text: text.clone(),
            });
        }
        Action::ClearClipboard => state.push(StateChange::ClearClipboard),
        Action::ExportBackup { destination } => {
            state.push(StateChange::ExportBackup {
                destination: PathBuf::from(destination),
            });
        }
        Action::EditSnippets => {
            let path = launcher.snippets.path().to_path_buf();
            state.push(StateChange::PrepareSnippetEditor { path: path.clone() });
            plan.effects.push(Effect::Open {
                path,
                location: None,
                context: "opening snippets file".into(),
            });
            plan.scheduled = true;
        }
        Action::CompleteReminder { id } => {
            state.push(StateChange::CompleteReminder {
                path: ports.paths().reminders,
                id: id.clone(),
            });
        }
        Action::CreateEvent {
            date,
            title,
            recurrence,
        } => {
            state.push(StateChange::CreateEvent {
                path: ports.paths().events,
                date: date.clone(),
                title: title.clone(),
                recurrence: *recurrence,
            });
        }
        Action::CreateNote { text } => {
            state.push(StateChange::CreateNote {
                path: ports.paths().notes,
                text: text.clone(),
            });
        }
        Action::OpenPath { path, directory } => {
            let target = Path::new(path);
            if !target.is_absolute() {
                bail!("quicklink path must be absolute");
            }
            let metadata = std::fs::metadata(target).context("quicklink target unavailable")?;
            if (*directory && !metadata.is_dir()) || (!*directory && !metadata.is_file()) {
                bail!("quicklink target has the wrong type");
            }
            plan.effects.push(Effect::Open {
                path: target.to_path_buf(),
                location: None,
                context: "opening quicklink".into(),
            });
            plan.scheduled = true;
        }
        Action::OpenNote { id } => {
            let path = notes::open_path(&ports.paths().notes, id)?;
            plan.effects.push(Effect::Open {
                path,
                location: None,
                context: "opening note".into(),
            });
            plan.scheduled = true;
        }
        Action::OpenUrl { url } => {
            if url.trim().is_empty() {
                bail!("empty URL");
            }
            plan.effects.push(Effect::OpenUrl { url: url.clone() });
            plan.scheduled = true;
        }
        Action::InstallApp {
            source,
            package,
            remote,
        } => {
            plan.effects.push(Effect::InstallApp {
                source: source_key(source),
                package: package.clone(),
                remote: remote.clone(),
            });
            plan.scheduled = true;
        }
        Action::OpenSetting { source, id } => {
            let entry = launcher.action_setting(*source, id)?;
            if *source == snapx_platform_api::SettingsSource::MacOs {
                plan.effects.push(Effect::OpenUrl { url: entry.exec });
            } else {
                let argv = crate::quick::desktop_settings::argv(&entry);
                anyhow::ensure!(!argv.is_empty(), "This settings panel has no launcher");
                plan.effects.push(Effect::LaunchSetting { argv });
            }
            plan.after_effects.push(StateChange::RecordAppLaunch { id: entry.id });
            plan.scheduled = true;
        }
        Action::LaunchApp { id, files } => {
            let entry = launcher.action_app(id)?;
            plan.effects.push(Effect::LaunchApp {
                app_id: entry.id,
                files: files.clone(),
            });
            plan.after_effects.push(StateChange::RecordAppLaunch { id: id.clone() });
            plan.scheduled = true;
        }
        Action::OmarchyMenu { id, fingerprint } => {
            plan.effects.push(Effect::Omarchy {
                id: id.clone(),
                fingerprint: fingerprint.clone(),
            });
            plan.scheduled = true;
        }
        Action::System { id } => {
            let effect = match SystemAction::from_id(id) {
                Some(action) => Effect::System { action },
                None => Effect::Unsupported {
                    reason: format!("no system command {id}"),
                },
            };
            plan.effects.push(effect);
            plan.scheduled = true;
        }
        Action::Shell { command } => {
            if command.trim().is_empty() {
                bail!("shell command is empty");
            }
            plan.effects.push(Effect::Shell {
                command: command.clone(),
                argv: vec!["sh".into(), "-c".into(), command.clone()],
            });
            plan.scheduled = true;
        }
        Action::Agent { prompt } => {
            if prompt.trim().is_empty() {
                bail!("agent prompt is empty");
            }
            plan.effects.push(Effect::Agent {
                prompt: prompt.clone(),
            });
            plan.scheduled = true;
        }
        Action::Container {
            engine,
            id,
            operation,
            ..
        } => {
            let settings = ports.settings();
            if !engine.enabled(&settings) {
                bail!("{} integration is disabled", engine.label());
            }
            plan.effects.push(Effect::Container {
                engine: engine_key(*engine).into(),
                id: id.clone(),
                operation: operation_key(*operation).into(),
                shell: settings
                    .get("containers_shell")
                    .and_then(|v| v.as_str())
                    .unwrap_or("sh")
                    .to_string(),
            });
        }
        Action::KillApp { pids, .. } => {
            plan.effects.push(Effect::KillProcesses { pids: pids.clone() });
        }
        Action::TerminateProcesses { processes, .. } => {
            plan.effects.push(Effect::TerminateProcesses {
                processes: processes.clone(),
            });
        }
        Action::SetSearch { .. } | Action::InspectProcesses { .. } | Action::None => {}
        // These variants can never be prepared by policy. Keep the boundary defensive and exhaustive.
        Action::ReopenHistory { .. } => bail!("History requires the running launcher"),
        Action::StartTimer { .. }
        | Action::CancelTimer { .. }
        | Action::OpenFileBuffer
        | Action::AddBundleToBuffer => bail!("This action requires the running launcher"),
        Action::EditQuicklinks => bail!("Quicklink management requires the running launcher"),
        Action::RestoreBackup { .. } => {
            bail!("Restore requires review and confirmation in the launcher")
        }
        Action::DeleteEvent { .. } => bail!("Event deletion requires confirmation in the launcher"),
    }
    Ok(plan)
}

/// Apply the pure state half of a plan. Shared by in-process `dispatch` and serve effects mode.
pub fn apply_state(
    changes: &[StateChange],
    launcher: &Launcher,
    ports: &mut impl ActionPorts,
) -> Result<()> {
    for change in changes {
        match change {
            StateChange::SetClipboardCapture { path, enabled } => {
                crate::quick::clipboard::ClipboardConfig::set_enabled(path, *enabled)?;
            }
            StateChange::PinClipboard { id, pinned } => {
                launcher
                    .clipboard
                    .as_ref()
                    .context("clipboard history unavailable")?
                    .pin(*id, *pinned)?;
            }
            StateChange::DeleteClipboard { id, text } => {
                launcher
                    .clipboard
                    .as_ref()
                    .context("clipboard history unavailable")?
                    .delete(*id, text)?;
            }
            StateChange::ClearClipboard => {
                launcher
                    .clipboard
                    .as_ref()
                    .context("clipboard history unavailable")?
                    .clear_unpinned()?;
            }
            StateChange::ExportBackup { destination } => {
                ports.export_backup(destination)?;
            }
            StateChange::PrepareSnippetEditor { path } => {
                crate::quick::snippets::prepare_editor(path).context("preparing snippets file")?;
            }
            StateChange::CompleteReminder { path, id } => {
                crate::quick::reminders::complete(path, id)?;
            }
            StateChange::CreateEvent {
                path,
                date,
                title,
                recurrence,
            } => {
                crate::quick::events::create_recurring(path, date, title, *recurrence)?;
            }
            StateChange::CreateNote { path, text } => {
                notes::create(path, text)?;
            }
            StateChange::RecordAppLaunch { id } => launcher.record_app_launch(id),
        }
    }
    Ok(())
}

/// Apply a plan in-process: pure state first, then every platform effect through the adapter.
pub fn execute_plan(
    plan: EffectPlan,
    launcher: &Launcher,
    ports: &mut impl ActionPorts,
) -> Result<ActionCompletion> {
    apply_state(&plan.state, launcher, ports)?;
    for effect in &plan.effects {
        execute_effect(effect, plan.clipboard_open, launcher, ports)?;
    }
    apply_state(&plan.after_effects, launcher, ports)?;
    Ok(if plan.scheduled {
        ActionCompletion::Scheduled(
            plan.ticket
                .unwrap_or_else(|| ActionTicket::new(ClientContext::cli())),
        )
    } else {
        ActionCompletion::Completed(ActionOutcome)
    })
}

fn execute_effect(
    effect: &Effect,
    clipboard_open: bool,
    launcher: &Launcher,
    ports: &mut impl ActionPorts,
) -> Result<()> {
    match effect {
        Effect::Open {
            path,
            context,
            ..
        } => {
            let context = if context.is_empty() {
                "opening file"
            } else {
                context.as_str()
            };
            ports.open(path, context)?;
        }
        Effect::OpenUrl { url } => {
            ports.open(Path::new(url), &format!("opening {url}"))?;
        }
        Effect::LaunchSetting { argv } => ports.launch_setting(argv)?,
        Effect::LaunchApp { app_id, files } => {
            ports.launch_app(&launcher.action_app(app_id)?, files)?;
        }
        Effect::ClipboardWrite { payload, snippet } => {
            if !clipboard_open {
                ports.clipboard_open()?;
            }
            match payload {
                ClipboardPayload::Text { text } => ports.clipboard_write(text.clone(), *snippet)?,
                ClipboardPayload::Image { mime, image } => {
                    restore_image_payload(mime, image, launcher, ports)?
                }
                ClipboardPayload::Files { uris } => ports.restore_files(uris.clone())?,
            }
        }
        Effect::ClipboardRestoreImage { payload, .. } => {
            if let ClipboardPayload::Image { mime, image } = payload {
                restore_image_payload(mime, image, launcher, ports)?;
            } else {
                bail!("clipboard image effect carried the wrong payload");
            }
        }
        Effect::ClipboardRestoreFiles { payload, .. } => {
            if let ClipboardPayload::Files { uris } = payload {
                ports.restore_files(uris.clone())?;
            } else {
                bail!("clipboard file effect carried the wrong payload");
            }
        }
        Effect::System { action } => ports.system(&action.id())?,
        Effect::Shell { command, .. } => ports.shell(command)?,
        Effect::Agent { prompt } => ports.agent(prompt)?,
        Effect::Container {
            engine,
            id,
            operation,
            shell,
        } => ports.container(
            container_engine(engine)?,
            id,
            container_operation(operation)?,
            shell,
        )?,
        Effect::InstallApp {
            source,
            package,
            remote,
        } => ports.install(&catalog_source(source)?, package, remote)?,
        Effect::Omarchy { id, fingerprint } => ports.omarchy(id, fingerprint)?,
        Effect::KillProcesses { pids } => {
            ports.kill(pids)?;
        }
        Effect::TerminateProcesses { processes } => {
            ports.terminate(processes)?;
        }
        Effect::Confirm { .. } => bail!("confirmation effects require launcher_confirm"),
        Effect::Unsupported { reason } => bail!(reason.clone()),
        // The in-process adapters have no reveal port yet; no action plans this effect today.
        Effect::Reveal { .. } => bail!("reveal is unavailable through this adapter"),
    }
    Ok(())
}

fn restore_image_payload(
    mime: &str,
    image: &ClipboardImage,
    launcher: &Launcher,
    ports: &mut impl ActionPorts,
) -> Result<()> {
    match image {
        ClipboardImage::Inline { bytes } => ports.restore_image(mime, bytes.clone()),
        ClipboardImage::Blob { id, .. } => {
            let (mime, data) = launcher
                .clipboard
                .as_ref()
                .context("clipboard history unavailable")?
                .image(*id)?;
            ports.restore_image(&mime, data)
        }
    }
}

fn source_key(source: &catalog::Source) -> String {
    match source {
        catalog::Source::Pacman => "pacman",
        catalog::Source::Yay => "yay",
        catalog::Source::Paru => "paru",
        catalog::Source::FlatpakUser => "flatpak_user",
        catalog::Source::FlatpakSystem => "flatpak_system",
        catalog::Source::PackageKit => "package_kit",
        catalog::Source::Dnf => "dnf",
        catalog::Source::Apt => "apt",
    }
    .into()
}

fn catalog_source(value: &str) -> Result<catalog::Source> {
    Ok(match value {
        "pacman" => catalog::Source::Pacman,
        "yay" => catalog::Source::Yay,
        "paru" => catalog::Source::Paru,
        "flatpak_user" => catalog::Source::FlatpakUser,
        "flatpak_system" => catalog::Source::FlatpakSystem,
        "package_kit" => catalog::Source::PackageKit,
        "dnf" => catalog::Source::Dnf,
        "apt" => catalog::Source::Apt,
        other => bail!("unknown package source {other}"),
    })
}

fn engine_key(engine: containers::Engine) -> &'static str {
    match engine {
        containers::Engine::Docker => "docker",
        containers::Engine::Podman => "podman",
    }
}

fn container_engine(value: &str) -> Result<containers::Engine> {
    Ok(match value {
        "docker" => containers::Engine::Docker,
        "podman" => containers::Engine::Podman,
        other => bail!("unknown container engine {other}"),
    })
}

fn operation_key(operation: containers::Operation) -> &'static str {
    match operation {
        containers::Operation::Logs => "logs",
        containers::Operation::Shell => "shell",
        containers::Operation::Stop => "stop",
        containers::Operation::Restart => "restart",
    }
}

fn container_operation(value: &str) -> Result<containers::Operation> {
    Ok(match value {
        "logs" => containers::Operation::Logs,
        "shell" => containers::Operation::Shell,
        "stop" => containers::Operation::Stop,
        "restart" => containers::Operation::Restart,
        other => bail!("unknown container operation {other}"),
    })
}
