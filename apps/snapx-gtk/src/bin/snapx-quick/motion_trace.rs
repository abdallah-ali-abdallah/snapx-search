//! Opt-in activation and presentation timestamps for the launcher benchmark.
use gtk4::{gdk, glib, prelude::*};
use serde::Serialize;
use std::{
    cell::RefCell, fs::OpenOptions, io::Write, path::PathBuf, sync::OnceLock, time::Duration,
};

static OUTPUT: OnceLock<Option<PathBuf>> = OnceLock::new();

#[derive(Default)]
struct Trace {
    sequence: u64,
    sample: Option<Sample>,
}

struct Sample {
    activated: i64,
    focus: Option<i64>,
    first_edit: Option<i64>,
    frames: Vec<(i64, i64)>,
    finishing: bool,
}

#[derive(Serialize)]
struct Frame {
    snapshot_us: i64,
    presented_us: Option<i64>,
}

thread_local! {
    static TRACE: RefCell<Trace> = RefCell::new(Trace::default());
}

pub(super) fn initialize() {
    OUTPUT.get_or_init(|| std::env::var_os("SNAPX_MOTION_TRACE").map(PathBuf::from));
}

fn output() -> Option<&'static PathBuf> {
    OUTPUT.get().and_then(Option::as_ref)
}

pub(super) fn begin() {
    if output().is_none() {
        return;
    }
    TRACE.with_borrow_mut(|trace| {
        trace.sequence += 1;
        trace.sample = Some(Sample {
            activated: glib::monotonic_time(),
            focus: None,
            first_edit: None,
            frames: Vec::with_capacity(32),
            finishing: false,
        });
    });
}

pub(super) fn watch(window: &gtk4::ApplicationWindow, entry: &gtk4::Entry) {
    if output().is_none() {
        return;
    }
    let weak = entry.downgrade();
    window.connect_is_active_notify(move |window| {
        if let Some(entry) = weak.upgrade() {
            focus(window, &entry);
        }
    });
    entry.connect_changed(|_| {
        TRACE.with_borrow_mut(|trace| {
            if let Some(sample) = trace.sample.as_mut() {
                if sample.focus.is_some() {
                    sample.first_edit.get_or_insert_with(glib::monotonic_time);
                }
            }
        });
    });
}

pub(super) fn focus(window: &gtk4::ApplicationWindow, entry: &gtk4::Entry) {
    if output().is_none()
        || !window.is_active()
        || !super::search_focus::is_search_focus(RootExt::focus(window).as_ref(), entry)
    {
        return;
    }
    TRACE.with_borrow_mut(|trace| {
        if let Some(sample) = trace.sample.as_mut() {
            sample.focus.get_or_insert_with(glib::monotonic_time);
        }
    });
}

pub(super) fn snapshot(widget: &impl IsA<gtk4::Widget>, settled: bool) {
    let Some(path) = output() else {
        return;
    };
    let Some(clock) = widget.frame_clock() else {
        return;
    };
    let finish = TRACE.with_borrow_mut(|trace| {
        let sample = trace.sample.as_mut()?;
        if sample.finishing {
            return None;
        }
        let counter = clock.frame_counter();
        if sample
            .frames
            .last()
            .is_none_or(|(last, _)| *last != counter)
        {
            sample.frames.push((counter, glib::monotonic_time()));
        }
        sample.finishing = settled;
        settled.then_some(trace.sequence)
    });
    if let Some(sequence) = finish {
        glib::timeout_add_local_once(Duration::from_millis(65), move || {
            flush(path, sequence, &clock)
        });
    }
}

fn flush(path: &PathBuf, sequence: u64, clock: &gdk::FrameClock) {
    let Some(sample) = TRACE.with_borrow_mut(|trace| {
        (trace.sequence == sequence)
            .then(|| trace.sample.take())
            .flatten()
    }) else {
        return;
    };
    let frames: Vec<_> = sample
        .frames
        .into_iter()
        .map(|(counter, snapshot)| {
            let presented_us = clock
                .timings(counter)
                .map(|timings| timings.presentation_time())
                .filter(|time| *time > 0);
            Frame {
                snapshot_us: snapshot,
                presented_us,
            }
        })
        .collect();
    let line = serde_json::json!({
        "sequence": sequence, "activate_us": sample.activated,
        "focus_us": sample.focus, "first_edit_us": sample.first_edit, "frames": frames,
    });
    let result = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .and_then(|mut stream| writeln!(stream, "{line}"));
    if let Err(error) = result {
        eprintln!("Could not write motion trace: {error}");
    }
}
