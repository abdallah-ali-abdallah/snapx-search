use std::{rc::Rc, sync::{mpsc, Arc, Mutex}};

use futures_channel::mpsc as mailbox;
use gtk4::{glib, prelude::WidgetExt};

use super::Ui;

/// Wake GTK after enqueueing a worker reply. All producers share one reserved notification slot.
#[derive(Clone)]
pub(super) struct Wake(Arc<Mutex<mailbox::Sender<()>>>);

impl Wake {
    pub(super) fn channel() -> (Self, mailbox::Receiver<()>) {
        let (sender, receiver) = mailbox::channel(0);
        (Self(Arc::new(Mutex::new(sender))), receiver)
    }

    pub(super) fn notify(&self) {
        // A full channel already represents a pending wakeup.
        let _ = self.0.lock().unwrap().try_send(());
    }
}

pub(super) struct Sender<T> {
    queue: mpsc::Sender<T>,
    wake: Wake,
}

impl<T> Clone for Sender<T> {
    fn clone(&self) -> Self {
        Self { queue: self.queue.clone(), wake: self.wake.clone() }
    }
}

impl<T> Sender<T> {
    pub(super) fn new(queue: mpsc::Sender<T>, wake: Wake) -> Self {
        Self { queue, wake }
    }

    pub(super) fn send(&self, message: T) -> Result<(), mpsc::SendError<T>> {
        self.queue.send(message)?;
        self.wake.notify();
        Ok(())
    }
}

pub(super) fn attach(ui: &Rc<Ui>, mut notifications: mailbox::Receiver<()>) {
    let weak = Rc::downgrade(ui);
    glib::MainContext::default().spawn_local(async move {
        // Consume the notification before draining results so a concurrent send can rearm it.
        while notifications.recv().await.is_ok() {
            let Some(ui) = weak.upgrade() else { break };
            if ui.window.is_visible() && super::query_session::changed(&ui) {
                super::refresh(&ui);
            }
            super::drain_replies(&ui);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_burst_coalesces_and_the_next_reply_rearms_the_wakeup() {
        let (wake, mut notifications) = Wake::channel();
        let (queue, replies) = mpsc::channel();
        let sender = Sender::new(queue, wake);
        for reply in 0..100 {
            sender.clone().send(reply).unwrap();
        }
        assert!(notifications.try_recv().is_ok());
        assert!(notifications.try_recv().is_err());
        assert!(replies.try_iter().eq(0..100));

        sender.send(100).unwrap();
        assert!(notifications.try_recv().is_ok());
        assert_eq!(replies.try_recv().unwrap(), 100);
    }
}
