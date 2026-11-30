//! Compatibility event stream for the existing embedding Settings page.
//!
//! Real work lives in the process-wide non-GTK provisioning coordinator. A second Settings or
//! wizard request subscribes to the current job instead of starting a competing installer.
use std::{path::PathBuf, sync::mpsc::{self, Receiver}, thread};

use snapx::{
    launcher_runtime::{
        model_catalog,
        provisioning::{self, Event as SharedEvent, Job, JobHandle, StartError},
    },
    model_files,
};

#[derive(Debug)]
pub enum Event {
    Started { total_bytes: u64 },
    FileStarted { name: &'static str, bytes: u64, cached: bool },
    Progress { name: &'static str, bytes: u64, total: u64 },
    FileReady { name: &'static str },
    /// A file already existed; it was verified and left untouched.
    Existing { name: &'static str },
    Finished,
    Cancelled,
    Failed(String),
}

pub struct Download {
    pub events: Receiver<Event>,
    handle: Option<JobHandle>,
}

impl Download {
    pub fn cancel(&self) {
        if let Some(handle) = &self.handle {
            handle.cancel();
        }
    }
}

/// Start only after an explicit user request. No filesystem or network work is done on the caller's thread.
pub fn start(folder: PathBuf) -> Download {
    let coordinator = provisioning::Coordinator::global();
    let job = match coordinator.start(model_catalog::embedding(), folder.clone()) {
        Ok(job) => Ok(job),
        Err(StartError::AlreadyRunning(_)) => coordinator
            .subscribe(model_catalog::embedding().id, &folder)
            .ok_or_else(|| "The active model installation disappeared".to_string()),
        Err(error) => Err(error.to_string()),
    };
    match job {
        Ok(job) => forward(job),
        Err(error) => {
            let (sender, events) = mpsc::channel();
            let _ = sender.send(Event::Failed(error));
            Download { events, handle: None }
        }
    }
}

fn forward(job: Job) -> Download {
    let (sender, events) = mpsc::channel();
    let handle = job.handle.clone();
    thread::spawn(move || {
        while let Ok(event) = job.events.recv() {
            let Some(event) = compatibility_event(event) else { continue };
            if sender.send(event).is_err() {
                break;
            }
        }
    });
    Download { events, handle: Some(handle) }
}

fn compatibility_event(event: SharedEvent) -> Option<Event> {
    Some(match event {
        SharedEvent::Snapshot(_) => return None,
        SharedEvent::Started { total_bytes } => Event::Started { total_bytes },
        SharedEvent::FileStarted { name, bytes, cached } => Event::FileStarted { name: name_of(&name), bytes, cached },
        SharedEvent::Progress { name, bytes, total } => Event::Progress { name: name_of(&name), bytes, total },
        SharedEvent::Restarting { name, .. } => {
            let name = name_of(&name);
            Event::FileStarted { name, bytes: bytes_of(name), cached: false }
        }
        SharedEvent::FileReady { name } => Event::FileReady { name: name_of(&name) },
        SharedEvent::Existing { name } => Event::Existing { name: name_of(&name) },
        SharedEvent::Finished => Event::Finished,
        SharedEvent::Cancelled => Event::Cancelled,
        SharedEvent::Failed(error) => Event::Failed(error),
    })
}

fn name_of(name: &str) -> &'static str {
    model_files::ALL
        .iter()
        .find(|file| file.name == name)
        .map(|file| file.name)
        .expect("the embedding coordinator only emits reviewed embedding artifact names")
}

fn bytes_of(name: &str) -> u64 {
    model_files::ALL.iter().find(|file| file.name == name).map(|file| file.bytes).unwrap_or(0)
}
