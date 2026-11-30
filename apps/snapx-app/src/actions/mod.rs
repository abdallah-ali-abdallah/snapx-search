//! Shared action contracts, exhaustive client policy and platform execution ports.
mod dispatch;
mod model;
mod policy;
mod ports;
#[cfg(target_os = "linux")]
mod system;
pub use dispatch::{
    apply_state, dispatch, execute, execute_plan, plan, ActionCompletion, ActionOutcome,
    EffectPlan, StateChange,
};
pub use model::Action;
pub use policy::{
    decide, decide_confirmed, ActionDecision, ActionError, ActionTicket, ClientContext, ClientKind,
    ConfirmationRequest, ErrorKind, PreparedAction, UiEffect, UiRequest,
};
pub use ports::{ActionPaths, ActionPorts, NativePorts};

#[cfg(test)]
mod contracts;
mod open;
pub use open::{
    execute_open, note_uri, opener, page_command, plan_open, reveal_with, uri_component,
    NativeOpenPorts, NoteTarget, OpenCommand, OpenPlan, OpenPorts, OpenRequest,
};
