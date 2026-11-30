//! Native snippet manager; editing does not write until Save or confirmed Delete.
use std::{cell::{Cell, RefCell}, path::PathBuf, rc::Rc};
use gtk4 as gtk;
use gtk::prelude::*;
use super::snippet_manager::Document;

pub fn show(parent: &impl IsA<gtk::Window>, path: PathBuf) {
    let dialog = gtk::Window::builder().title("Manage snippets").transient_for(parent).modal(true).default_width(520).default_height(600).build();
    let content = gtk::Box::new(gtk::Orientation::Vertical, 8);
    content.set_margin_top(18); content.set_margin_bottom(18); content.set_margin_start(18); content.set_margin_end(18);
    let error = gtk::Label::new(None); error.set_wrap(true); error.set_xalign(0.0);
    let doc = match Document::load(&path) {
        Ok(doc) => Rc::new(RefCell::new(doc)),
        Err(err) => { error.set_text(&format!("Cannot edit snippets: {err:#}. Fix the file before editing.")); content.append(&error); dialog.set_child(Some(&content)); dialog.present(); return; }
    };
    let selected = Rc::new(Cell::new(None::<usize>));
    let list = gtk::DropDown::from_strings(&[]);
    content.append(&gtk::Label::new(Some("Snippets"))); content.append(&list);
    let trigger = gtk::Entry::new(); let title = gtk::Entry::new();
    let body = gtk::TextView::new(); body.set_wrap_mode(gtk::WrapMode::WordChar); body.set_vexpand(true);
    let body_scroll = gtk::ScrolledWindow::new(); body_scroll.set_min_content_height(160); body_scroll.set_vexpand(true); body_scroll.set_child(Some(&body));
    content.append(&gtk::Label::new(Some("Trigger"))); content.append(&trigger);
    content.append(&gtk::Label::new(Some("Title (optional)"))); content.append(&title);
    content.append(&gtk::Label::new(Some("Snippet text"))); content.append(&body_scroll);
    let note=gtk::Label::new(Some("Placeholders: {date}, {time}, {datetime}, {clipboard}, {uuid}, {newline}, {tab}. Format dates with {date:%Y/%m/%d}. Expands only when copied.")); note.set_wrap(true); content.append(&note);
    content.append(&error);
    let buttons=gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let keys = super::shortcuts::Controls::attach(&dialog);
    let new = keys.button(super::shortcuts::Binding::alt(gtk::gdk::Key::n), "New");
    let save = keys.button(super::shortcuts::SAVE, "Save");
    let delete = keys.button(super::shortcuts::Binding::alt(gtk::gdk::Key::d), "Delete…");
    buttons.append(&new); buttons.append(&save); buttons.append(&delete); content.append(&buttons);
    let doc_for_change=doc.clone(); let selected_for_change=selected.clone();
    let trigger_change=trigger.clone(); let title_change=title.clone(); let body_change=body.clone(); let error_change=error.clone();
    list.connect_selected_notify(move |list| {
        let index=list.selected().checked_sub(1).map(|index| index as usize);
        if let Some((index, (t, name, text)))=index.and_then(|index| doc_for_change.borrow().items().get(index).cloned().map(|item| (index, item))) {
            selected_for_change.set(Some(index)); trigger_change.set_text(&t); title_change.set_text(&name); body_change.buffer().set_text(&text); error_change.set_text("");
        } else {
            selected_for_change.set(None); trigger_change.set_text(""); title_change.set_text(""); body_change.buffer().set_text(""); error_change.set_text("");
        }
    });
    let selected_new=selected.clone(); let list_new=list.clone(); let trigger_new=trigger.clone(); let title_new=title.clone(); let body_new=body.clone(); let error_new=error.clone();
    new.connect_clicked(move |_| { selected_new.set(None); list_new.set_selected(0); trigger_new.set_text(""); title_new.set_text(""); body_new.buffer().set_text(""); error_new.set_text(""); trigger_new.grab_focus(); });
    let body_delete=body.clone(); let trigger_delete=trigger.clone(); let title_delete=title.clone();
    let doc_save=doc.clone(); let selected_save=selected.clone(); let list_save=list.clone(); let path_save=path.clone(); let error_save=error.clone();
    save.connect_clicked(move |_| {
        let buf=body.buffer(); let text=buf.text(&buf.start_iter(), &buf.end_iter(), false).to_string();
        let index=selected_save.get();
        let result=doc_save.borrow_mut().save(&path_save,index,&trigger.text(),&title.text(),&text);
        match result { Ok(()) => { let index=index.unwrap_or_else(|| doc_save.borrow().items().len()-1); populate(&list_save,&doc_save.borrow(),Some(index)); error_save.set_text(""); }, Err(err) => error_save.set_text(&format!("Could not save snippet: {err:#}")) }
    });
    let doc_delete=doc.clone(); let selected_delete=selected.clone(); let list_delete=list.clone(); let error_delete=error.clone(); let parent_delete=dialog.clone();
    delete.connect_clicked(move |_| {
        let Some(index)=selected_delete.get() else { error_delete.set_text("Select a saved snippet to delete."); return };
        let confirm=gtk::Dialog::builder().title("Delete this snippet?").transient_for(&parent_delete).modal(true).build();
        super::shortcuts::response_button(&confirm, "Cancel", gtk::ResponseType::Cancel); super::shortcuts::response_button(&confirm, "Delete", gtk::ResponseType::Accept); confirm.set_default_response(gtk::ResponseType::Cancel);
        let msg=gtk::Label::new(Some("This permanently removes the selected snippet.")); msg.set_margin_top(16); msg.set_margin_bottom(16); msg.set_margin_start(16); msg.set_margin_end(16); confirm.content_area().append(&msg);
        let doc=doc_delete.clone(); let list=list_delete.clone(); let error=error_delete.clone(); let path=path.clone(); let selected=selected_delete.clone();
        let trigger=trigger_delete.clone(); let title=title_delete.clone(); let body=body_delete.clone();
        confirm.connect_response(move |dialog,response| {
            dialog.close(); if response != gtk::ResponseType::Accept { return; }
            let result=doc.borrow_mut().delete(&path,index);
            match result { Ok(()) => { selected.set(None); populate(&list,&doc.borrow(),None); trigger.set_text(""); title.set_text(""); body.buffer().set_text(""); error.set_text("Snippet deleted. Select New to create another."); }, Err(err) => error.set_text(&format!("Could not delete snippet: {err:#}")) }
        });
        confirm.present();
    });
    let initial = if doc.borrow().items().is_empty() { None } else { Some(0) };
    populate(&list,&doc.borrow(),initial);
    dialog.set_child(Some(&content)); super::typography::apply_tree(&dialog); dialog.present();
}

fn populate(list: &gtk::DropDown, doc: &Document, selected: Option<usize>) {
    // GtkDropDown auto-selects a nonempty model, so an explicit first row represents an unsaved snippet.
    let items=doc.items(); let names: Vec<String>=std::iter::once("New snippet".to_string()).chain(items.iter().map(|(trigger,title,_)| if title.trim().is_empty() { trigger.clone() } else { format!("{title} · {trigger}") })).collect();
    let borrowed: Vec<&str>=names.iter().map(String::as_str).collect();
    let model=gtk::StringList::new(&borrowed);
    list.set_model(Some(&model));
    list.set_selected(selected.map(|n| n as u32 + 1).unwrap_or(0));
}
