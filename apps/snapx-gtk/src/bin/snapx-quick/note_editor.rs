//! The note editor performs bounded file I/O on worker threads.
use std::{cell::RefCell, rc::Rc, sync::mpsc::{self, Receiver, TryRecvError}, time::Duration};
use gtk4 as gtk;
use gtk::{glib, prelude::*};
use snapx_app::quick::notes;

fn receive<T: 'static>(rx: Receiver<Result<T, String>>, weak: glib::WeakRef<gtk::Window>, done: impl FnOnce(gtk::Window, Result<T, String>) + 'static) {
    let mut done = Some(done);
    glib::timeout_add_local(Duration::from_millis(100), move || {
        let Some(window) = weak.upgrade() else { return glib::ControlFlow::Break };
        if !window.is_visible() { return glib::ControlFlow::Break; }
        match rx.try_recv() {
            Ok(result) => { if let Some(done) = done.take() { done(window, result); } glib::ControlFlow::Break }
            Err(TryRecvError::Empty) => glib::ControlFlow::Continue,
            Err(TryRecvError::Disconnected) => { if let Some(done) = done.take() { done(window, Err("Note operation stopped".into())); } glib::ControlFlow::Break }
        }
    });
}

pub fn show(parent: &gtk::ApplicationWindow, id: String, changed: Rc<dyn Fn()>, width: i32, height: i32) {
    let window = gtk::Window::builder().title("Edit note").transient_for(parent).modal(true)
        .default_width(540.min(width)).default_height(420.min(height)).build();
    let content = gtk::Box::new(gtk::Orientation::Vertical, 8);
    content.set_margin_start(12); content.set_margin_end(12); content.set_margin_top(12); content.set_margin_bottom(12);
    let status = gtk::Label::new(Some("Loading note…")); status.set_wrap(true); status.set_xalign(0.0); content.append(&status);
    let text = gtk::TextView::new(); text.set_wrap_mode(gtk::WrapMode::WordChar); text.set_editable(false);
    let scroll = gtk::ScrolledWindow::new(); scroll.set_vexpand(true); scroll.set_min_content_height(100); scroll.set_child(Some(&text)); content.append(&scroll);
    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let keys = super::shortcuts::Controls::attach(&window);
    let save = keys.button(super::shortcuts::SAVE, "Save");
    let delete = keys.button(super::shortcuts::Binding::alt(gtk::gdk::Key::d), "Delete…");
    let close = keys.button(super::shortcuts::DISMISS, "Close");
    save.set_sensitive(false); delete.set_sensitive(false);
    buttons.append(&save); buttons.append(&delete); buttons.append(&close); content.append(&buttons); window.set_child(Some(&content));
    super::typography::apply_tree(&window);
    let snapshot = Rc::new(RefCell::new(None::<String>));
    let (sender, receiver) = mpsc::channel(); let read_id = id.clone();
    std::thread::spawn(move || { let result = notes::read(&notes::directory(), &read_id).map_err(|e| format!("{e:#}")); let _ = sender.send(result); });
    {
        let status = status.clone(); let save = save.clone(); let delete = delete.clone(); let text = text.clone(); let snapshot = snapshot.clone();
        receive(receiver, window.downgrade(), move |_, result| match result {
            Ok(value) => { text.buffer().set_text(&value); *snapshot.borrow_mut() = Some(value); text.set_editable(true); save.set_sensitive(true); delete.set_sensitive(true); status.set_text("Edit the note, then save."); }
            Err(error) => status.set_text(&format!("Could not load note: {error}")),
        });
    }
    {
        let text = text.clone(); let status = status.clone(); let snapshot = snapshot.clone(); let id = id.clone();
        let weak = window.downgrade(); let save_button = save.clone(); let delete_button = delete.clone(); let changed = changed.clone();
        save.connect_clicked(move |_| {
            let Some(expected) = snapshot.borrow().clone() else { return };
            let buffer = text.buffer(); let value = buffer.text(&buffer.start_iter(), &buffer.end_iter(), false).to_string();
            let (sender, receiver) = mpsc::channel(); let id = id.clone();
            save_button.set_sensitive(false); delete_button.set_sensitive(false); status.set_text("Saving…");
            std::thread::spawn(move || { let result = notes::update(&notes::directory(), &id, &expected, &value).map_err(|e| format!("{e:#}")); let _ = sender.send(result); });
            let status = status.clone(); let save_button = save_button.clone(); let delete_button = delete_button.clone(); let changed = changed.clone();
            receive(receiver, weak.clone(), move |window, result| match result {
                Ok(()) => { changed(); window.close(); },
                Err(error) => { status.set_text(&format!("Could not save note: {error}")); save_button.set_sensitive(true); delete_button.set_sensitive(true); }
            });
        });
    }
    {
        let weak = window.downgrade(); let snapshot = snapshot.clone(); let status = status.clone(); let id = id.clone();
        let save = save.clone(); let delete_button = delete.clone(); let changed = changed.clone();
        delete.connect_clicked(move |_| {
            let Some(parent) = weak.upgrade() else { return }; let Some(expected) = snapshot.borrow().clone() else { return };
            let confirm = gtk::Dialog::builder().title("Delete note?").transient_for(&parent).modal(true).build();
            confirm.content_area().append(&gtk::Label::new(Some("Delete this note permanently?")));
            super::shortcuts::response_button(&confirm, "Cancel", gtk::ResponseType::Cancel); super::shortcuts::response_button(&confirm, "Delete", gtk::ResponseType::Accept);
            confirm.set_default_response(gtk::ResponseType::Cancel);
            let id = id.clone(); let status = status.clone(); let weak = weak.clone(); let save = save.clone(); let delete_button = delete_button.clone(); let changed = changed.clone();
            confirm.connect_response(move |dialog, response| {
                dialog.close(); if response != gtk::ResponseType::Accept { return; }
                save.set_sensitive(false); delete_button.set_sensitive(false); status.set_text("Deleting…");
                let (sender, receiver) = mpsc::channel(); let id = id.clone(); let expected = expected.clone();
                std::thread::spawn(move || { let result = notes::delete(&notes::directory(), &id, &expected).map_err(|e| format!("{e:#}")); let _ = sender.send(result); });
                let status = status.clone(); let save = save.clone(); let delete_button = delete_button.clone(); let changed = changed.clone();
                receive(receiver, weak.clone(), move |window, result| match result {
                    Ok(()) => { changed(); window.close(); },
                    Err(error) => { status.set_text(&format!("Could not delete note: {error}")); save.set_sensitive(true); delete_button.set_sensitive(true); }
                });
            });
            confirm.present();
        });
    }
    { let weak = window.downgrade(); close.connect_clicked(move |_| { if let Some(window) = weak.upgrade() { window.close(); } }); }
    window.present();
}
