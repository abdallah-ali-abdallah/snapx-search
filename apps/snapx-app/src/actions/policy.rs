//! Exhaustive client policy. JSON actions cannot manufacture prepared/confirmed capabilities.
use super::Action;
use std::fmt;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientKind {
    Cli,
    Serve,
    Gtk,
    /// A remote or native shell that executes the engine's typed effect plan itself.
    Shell,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClientContext {
    pub kind: ClientKind,
    pub generation: u64,
}
impl ClientContext {
    pub fn cli() -> Self {
        Self {
            kind: ClientKind::Cli,
            generation: 0,
        }
    }
    pub fn serve() -> Self {
        Self {
            kind: ClientKind::Serve,
            generation: 0,
        }
    }
    pub fn gtk(generation: u64) -> Self {
        Self {
            kind: ClientKind::Gtk,
            generation,
        }
    }
    pub fn shell() -> Self {
        Self {
            kind: ClientKind::Shell,
            generation: 0,
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiEffect {
    Agent,
    Omarchy,
    ClipboardCapture,
    System,
    Snippets,
    History,
    Note,
    FileBuffer,
    DeleteEvent,
    Quicklinks,
    BackupReview,
    BackupExport,
    StartTimer,
    CancelTimer,
    Search,
    Container,
    TerminateProcesses,
    KillApp,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    RequiresUi,
    StaleContext,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionError {
    pub kind: ErrorKind,
    message: String,
}
impl fmt::Display for ActionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.message.fmt(f)
    }
}
impl std::error::Error for ActionError {}
impl ActionError {
    fn requires_ui(message: &str) -> Self {
        Self {
            kind: ErrorKind::RequiresUi,
            message: message.into(),
        }
    }
}
/// A cloneable completion latch for callbacks: only the first completion may record usage/success.
#[derive(Debug, Clone)]
pub struct ActionTicket {
    done: Arc<AtomicBool>,
    context: ClientContext,
}
impl ActionTicket {
    pub(crate) fn new(context: ClientContext) -> Self {
        Self {
            done: Arc::new(AtomicBool::new(false)),
            context,
        }
    }
    pub fn complete(&self, context: &ClientContext) -> bool {
        *context == self.context && !self.done.swap(true, Ordering::AcqRel)
    }
    pub fn context(&self) -> ClientContext {
        self.context
    }
}
#[derive(Debug)]
pub struct PreparedAction {
    pub(super) action: Action,
    context: ClientContext,
    ticket: ActionTicket,
}
impl PreparedAction {
    pub fn action(&self) -> &Action {
        &self.action
    }
    pub fn context(&self) -> ClientContext {
        self.context
    }
    pub fn ticket(&self) -> ActionTicket {
        self.ticket.clone()
    }
}
#[derive(Debug)]
pub struct UiRequest {
    action: Action,
    effect: UiEffect,
    context: ClientContext,
    ticket: ActionTicket,
}
impl UiRequest {
    pub fn action(&self) -> &Action {
        &self.action
    }
    pub fn effect(&self) -> UiEffect {
        self.effect
    }
    pub fn context(&self) -> ClientContext {
        self.context
    }
    pub fn ticket(&self) -> ActionTicket {
        self.ticket.clone()
    }
}
#[derive(Debug)]
pub struct ConfirmationRequest {
    request: UiRequest,
    pub title: &'static str,
    pub message: &'static str,
    pub accept: &'static str,
}
impl ConfirmationRequest {
    pub fn action(&self) -> &Action {
        self.request.action()
    }
    pub fn effect(&self) -> UiEffect {
        self.request.effect()
    }
    /// Consumes the capability; cancellation is dropping it. The action and generation cannot be replaced.
    pub fn approve(self, context: &ClientContext) -> Result<UiRequest, ActionError> {
        if *context != self.request.context {
            return Err(ActionError {
                kind: ErrorKind::StaleContext,
                message: "Action context changed before confirmation".into(),
            });
        }
        Ok(self.request)
    }
}
#[derive(Debug)]
pub enum ActionDecision {
    Ready(PreparedAction),
    UiRequired(UiRequest),
    ConfirmationRequired(ConfirmationRequest),
    Rejected(ActionError),
}

pub fn decide(action: &Action, context: &ClientContext) -> ActionDecision {
    decide_inner(action, context, false)
}

/// Internal only: a validated `launcher_confirm` token consumes the confirmation capability.
/// No JSON request can reach this function, so an action cannot mark itself confirmed.
pub fn decide_confirmed(action: &Action, context: &ClientContext) -> ActionDecision {
    decide_inner(action, context, true)
}

fn decide_inner(action: &Action, context: &ClientContext, confirmed: bool) -> ActionDecision {
    let ui = |effect| UiRequest {
        action: action.clone(),
        effect,
        context: *context,
        ticket: ActionTicket::new(*context),
    };
    let rejected = |message| ActionDecision::Rejected(ActionError::requires_ui(message));
    let gtk = context.kind == ClientKind::Gtk;
    let shell = context.kind == ClientKind::Shell;
    // No wildcard: adding an Action requires an explicit policy decision for all clients.
    let effect = match action {
        Action::ReopenHistory { .. } => {
            if gtk {
                Some(UiEffect::History)
            } else {
                return rejected("History requires the running launcher");
            }
        }
        Action::StartTimer { .. } => {
            if gtk {
                Some(UiEffect::StartTimer)
            } else {
                return rejected("This action requires the running launcher");
            }
        }
        Action::CancelTimer { .. } => {
            if gtk {
                Some(UiEffect::CancelTimer)
            } else {
                return rejected("This action requires the running launcher");
            }
        }
        Action::OpenFileBuffer | Action::AddBundleToBuffer => {
            if gtk {
                Some(UiEffect::FileBuffer)
            } else {
                return rejected("This action requires the running launcher");
            }
        }
        Action::EditQuicklinks => {
            if gtk {
                Some(UiEffect::Quicklinks)
            } else {
                return rejected("Quicklink management requires the running launcher");
            }
        }
        Action::RestoreBackup { .. } => {
            if gtk {
                Some(UiEffect::BackupReview)
            } else {
                return rejected("Restore requires review and confirmation in the launcher");
            }
        }
        Action::DeleteEvent { .. } => {
            // Event deletion is an in-process UI operation, not a platform effect.
            if !gtk {
                return rejected("Event deletion requires confirmation in the launcher");
            }
            return ActionDecision::ConfirmationRequired(ConfirmationRequest {
                request: ui(UiEffect::DeleteEvent),
                title: "Delete event?",
                message: "Delete the whole series and complete its reminders?",
                accept: "Delete",
            });
        }
        Action::System { id } if gtk || shell => {
            if let Some((title, message, accept)) = crate::quick::system::confirmation(id) {
                if !confirmed {
                    return ActionDecision::ConfirmationRequired(ConfirmationRequest {
                        request: ui(UiEffect::System),
                        title,
                        message,
                        accept,
                    });
                }
            }
            if gtk {
                Some(UiEffect::System)
            } else {
                None
            }
        }
        Action::OmarchyMenu { id, .. } if gtk || shell => {
            if let Some((title, message, accept)) = crate::quick::omarchy::confirmation(id) {
                if !confirmed {
                    return ActionDecision::ConfirmationRequired(ConfirmationRequest {
                        request: ui(UiEffect::Omarchy),
                        title,
                        message,
                        accept,
                    });
                }
            }
            if gtk {
                Some(UiEffect::Omarchy)
            } else {
                None
            }
        }
        Action::Agent { .. } if gtk => Some(UiEffect::Agent),
        Action::SetClipboardCapture { .. } if gtk => Some(UiEffect::ClipboardCapture),
        Action::EditSnippets if gtk => Some(UiEffect::Snippets),
        Action::OpenNote { .. } if gtk => Some(UiEffect::Note),
        Action::ExportBackup { .. } if gtk => Some(UiEffect::BackupExport),
        Action::SetSearch { .. } if gtk => Some(UiEffect::Search),
        Action::Container { .. } if gtk => Some(UiEffect::Container),
        Action::TerminateProcesses { .. } if gtk => Some(UiEffect::TerminateProcesses),
        Action::KillApp { .. } if gtk => Some(UiEffect::KillApp),
        Action::Copy { .. }
        | Action::CopySnippet { .. }
        | Action::CopyClipboard { .. }
        | Action::RestoreClipboardImage { .. }
        | Action::RestoreClipboardFiles { .. }
        | Action::PinClipboard { .. }
        | Action::SetClipboardCapture { .. }
        | Action::DeleteClipboard { .. }
        | Action::ClearClipboard
        | Action::ExportBackup { .. }
        | Action::EditSnippets
        | Action::CompleteReminder { .. }
        | Action::CreateEvent { .. }
        | Action::CreateNote { .. }
        | Action::OpenPath { .. }
        | Action::OpenNote { .. }
        | Action::OpenUrl { .. }
        | Action::LaunchApp { .. }
        | Action::OpenSetting { .. }
        | Action::InstallApp { .. }
        | Action::Container { .. }
        | Action::KillApp { .. }
        | Action::TerminateProcesses { .. }
        | Action::InspectProcesses { .. }
        | Action::SetSearch { .. }
        | Action::OmarchyMenu { .. }
        | Action::System { .. }
        | Action::Shell { .. }
        | Action::Agent { .. }
        | Action::None => None,
    };
    match effect {
        Some(effect) => ActionDecision::UiRequired(ui(effect)),
        None => ActionDecision::Ready(PreparedAction {
            action: action.clone(),
            context: *context,
            ticket: ActionTicket::new(*context),
        }),
    }
}
