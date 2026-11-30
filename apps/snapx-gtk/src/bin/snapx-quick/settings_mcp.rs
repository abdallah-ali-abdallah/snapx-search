//! Settings for the local stdio connection used by coding agents.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use gtk::{glib, prelude::*};
use gtk4 as gtk;

use super::{
    launcher_text as tr, paths, settings_control, settings_group, settings_heading, settings_page,
};
use snapx_app::mcp_setup;

pub(super) fn title() -> &'static str {
    tr("MCP & coding agents", "MCP ووكلاء البرمجة")
}

fn label(text: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(crate::localization::text(text)));
    label.set_wrap(true);
    label.set_xalign(if super::localization::rtl() { 1.0 } else { 0.0 });
    label
}

pub(super) fn build(dialog: &gtk::Window, pages: &gtk::Stack) -> gtk::Box {
    page(dialog, pages, paths::settings_file())
}

fn page(dialog: &gtk::Window, pages: &gtk::Stack, settings_file: PathBuf) -> gtk::Box {
    let root = settings_page();
    settings_heading(
        &root,
        title(),
        tr(
            "Let coding agents search your selected folders using Snapx.",
            "اسمح لوكلاء البرمجة بالبحث في المجلدات التي اخترتها في Snapx.",
        ),
    );
    let access = settings_group(&root);
    let state = label("");
    state.set_widget_name("mcp-access-state");
    settings_control(&access, tr("Access", "الوصول"), &state);
    let toggle = gtk::Button::new();
    toggle.set_widget_name("mcp-access-toggle");
    super::shortcuts::set_accessible_label(&toggle, tr("Toggle MCP access", "تغيير وصول MCP"));
    root.append(&toggle);
    root.append(&label(tr(
        "Changes apply immediately to all agents using this Snapx profile. Turning MCP off releases its search workers; normal Snapx search keeps working. It stays off until you turn it on. Save applies edits on other pages.",
        "يسري التغيير فورًا على كل الوكلاء الذين يستخدمون ملف إعدادات Snapx الحالي. إيقاف MCP يحرر عوامل بحثه، ويظل بحث Snapx العادي يعمل. يبقى متوقفًا حتى تعيد تشغيله. زر الحفظ يطبّق تعديلات الصفحات الأخرى.",
    )));
    let access_message = label("");
    root.append(&access_message);
    let policy = Rc::new(RefCell::new(None::<snapx_app::mcp_policy::Policy>));
    let refresh: Rc<dyn Fn()> = {
        let state = state.clone();
        let toggle = toggle.downgrade();
        let policy = policy.clone();
        let settings_file = settings_file.clone();
        Rc::new(move || {
            let Some(toggle) = toggle.upgrade() else {
                return;
            };
            let saved = snapx_app::mcp_policy::Policy::load_from(&settings_file);
            toggle.set_sensitive(saved.is_ok());
            match saved {
                Ok(saved) => {
                    let (status, action) = if saved.paused {
                        (
                            tr("MCP is off (paused)", "MCP متوقف مؤقتًا"),
                            tr("Turn MCP on", "تشغيل MCP"),
                        )
                    } else {
                        (
                            tr("MCP is on", "MCP يعمل"),
                            tr("Turn MCP off", "إيقاف MCP"),
                        )
                    };
                    state.set_text(status);
                    toggle.set_label(action);
                    policy.replace(Some(saved));
                }
                Err(error) => {
                    state.set_text(&format!("{error:#}", error = error));
                    toggle.set_label(tr(
                        "Access settings unavailable",
                        "إعدادات الوصول غير متاحة",
                    ));
                    policy.replace(None);
                }
            }
        })
    };
    {
        let refresh = refresh.clone();
        pages.connect_visible_child_name_notify(move |pages| {
            if pages.visible_child_name().as_deref() == Some("mcp") {
                refresh();
            }
        });
    }
    {
        let refresh = refresh.clone();
        let pages = pages.downgrade();
        dialog.connect_is_active_notify(move |dialog| {
            if dialog.is_active()
                && pages
                    .upgrade()
                    .is_some_and(|pages| pages.visible_child_name().as_deref() == Some("mcp"))
            {
                refresh();
            }
        });
    }
    toggle.connect_clicked({
        let refresh = refresh.clone();
        move |button| {
            let Some(paused) = policy.borrow().as_ref().map(|setting| !setting.paused) else {
                return;
            };
            button.set_sensitive(false);
            let refresh = refresh.clone();
            let access_message = access_message.clone();
            let settings_file = settings_file.clone();
            glib::MainContext::default().spawn_local(async move {
                let result = gtk::gio::spawn_blocking(move || {
                    snapx_app::mcp_policy::Policy::set_paused(&settings_file, paused)
                })
                .await;
                refresh();
                match result {
                    Ok(Ok(_)) => access_message.set_text(tr("Access updated.", "تم تحديث الوصول.")),
                    Ok(Err(error)) => access_message.set_text(&error.to_string()),
                    Err(_) => access_message.set_text(tr(
                        "Could not update access. Try again.",
                        "تعذّر تحديث الوصول. حاول مرة أخرى.",
                    )),
                }
            });
        }
    });

    root.append(&label(tr(
        "Agents can receive matching passages from the folders you selected. Your agent may send those passages to its model provider.",
        "يمكن للوكيل استلام المقاطع المطابقة من المجلدات التي اخترتها. قد يرسل الوكيل هذه المقاطع إلى مزوّد النموذج.",
    )));
    let sources = gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .build();
    for (name, title) in [
        ("folders", tr("Folders", "المجلدات")),
        ("code", tr("Code", "الكود")),
        ("notes", tr("Notes", "الملاحظات")),
    ] {
        let button = gtk::Button::with_label(title);
        let pages = pages.downgrade();
        button.connect_clicked(move |_| {
            if let Some(pages) = pages.upgrade() {
                pages.set_visible_child_name(name);
            }
        });
        sources.insert(&button, -1);
    }
    root.append(&sources);

    settings_heading(
        &root,
        tr("Connect an agent", "ربط وكيل"),
        tr(
            "Add the installed Snapx executable as a local stdio server named snapx.",
            "أضف ملف Snapx التنفيذي المثبّت كخادم stdio محلي باسم snapx.",
        ),
    );
    let agent = gtk::DropDown::from_strings(&[
        "Codex",
        "Claude Code",
        "VS Code / Copilot",
        tr("VS Code (legacy editor)", "VS Code (إعداد المحرر السابق)"),
        "Cursor",
        tr("Other stdio client", "عميل stdio آخر"),
    ]);
    agent.set_widget_name("mcp-agent");
    super::shortcuts::set_accessible_label(&agent, tr("Coding agent", "وكيل البرمجة"));
    let group = settings_group(&root);
    settings_control(&group, tr("Client", "العميل"), &agent);
    let executable = gtk::Entry::builder().editable(false).hexpand(true).build();
    executable.set_widget_name("mcp-executable");
    super::shortcuts::set_accessible_label(&executable, tr("Installed Snapx executable", "مسار Snapx المثبت"));
    executable.set_direction(gtk::TextDirection::Ltr);
    let choose = gtk::Button::with_label(tr("Choose executable…", "اختيار ملف تنفيذي…"));
    let program_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    program_row.append(&executable);
    program_row.append(&choose);
    root.append(&program_row);

    let instructions = label("");
    root.append(&instructions);
    root.append(&label(tr(
        "Use the installed executable on the same computer as your agent. SSH and container sessions need Snapx in their execution environment. If you move Snapx, update the agent configuration and reconnect.",
        "استخدم البرنامج المثبت على نفس الجهاز الذي يشغّل الوكيل. جلسات SSH والحاويات تحتاج Snapx داخل بيئة تنفيذها. عند نقل Snapx حدّث مساره في إعدادات الوكيل وأعد الاتصال.",
    )));
    let documentation = gtk::LinkButton::with_label("https://developers.openai.com/codex/mcp/", tr("Open setup guide", "فتح دليل الربط"));
    documentation.set_halign(gtk::Align::Start);
    root.append(&documentation);
    let preview = gtk::TextView::builder()
        .editable(false)
        .cursor_visible(false)
        .monospace(true)
        .wrap_mode(gtk::WrapMode::Char)
        .build();
    preview.set_direction(gtk::TextDirection::Ltr);
    preview.set_widget_name("mcp-client-config");
    root.append(&preview);
    let copy = gtk::Button::new();
    let prompt = gtk::Button::with_label(tr("Copy prompt for agent", "نسخ تعليمات للوكيل"));
    let check = gtk::Button::with_label(tr("Test Snapx locally", "اختبار Snapx محليًا"));
    check.set_widget_name("mcp-test");
    let actions = gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .build();
    for button in [&copy, &prompt, &check] {
        actions.insert(button, -1);
    }
    root.append(&actions);
    let feedback = label("");
    feedback.set_widget_name("mcp-feedback");
    root.append(&feedback);

    let update = {
        let agent = agent.downgrade();
        let executable = executable.downgrade();
        let instructions = instructions.clone();
        let preview = preview.clone();
        let copy = copy.downgrade();
        let prompt = prompt.downgrade();
        let check = check.downgrade();
        let documentation = documentation.clone();
        move || {
            let (Some(agent), Some(executable)) = (agent.upgrade(), executable.upgrade()) else {
                return;
            };
            let (Some(copy), Some(prompt), Some(check)) =
                (copy.upgrade(), prompt.upgrade(), check.upgrade())
            else {
                return;
            };
            let path = executable.text();
            let ready = !path.is_empty();
            let (help, text) = match agent.selected() {
                0 => (tr("Run this command, then reconnect Codex to see the Snapx tools.", "نفّذ الأمر ثم أعد توصيل Codex لرؤية أدوات Snapx."),
                      mcp_setup::codex_command(&path)),
                1 => (tr("Run this command in a terminal, then check the connection with /mcp.", "نفّذ الأمر في الطرفية ثم تحقّق من الاتصال باستخدام /mcp."),
                      mcp_setup::claude_command(&path)),
                2 => (tr("In a Copilot session, open Chat: Open Customizations → MCP Servers → Add Server → Global → Copilot Global. Merge this entry into ~/.copilot/mcp-config.json using mcpServers.", "في جلسة Copilot افتح Chat: Open Customizations ثم MCP Servers ثم Add Server ثم Global ثم Copilot Global. ادمج الإدخال في ~/.copilot/mcp-config.json باستخدام mcpServers."),
                      mcp_setup::vs_code_config(&path)),
                3 => (tr("For an existing editor-managed VS Code setup, merge this servers entry into MCP: Open User Configuration. New Copilot setups use the separate Copilot option above.", "لإعداد VS Code سابق يديره المحرر، ادمج إدخال servers من MCP: Open User Configuration. إعداد Copilot الحديث له اختيار مستقل بالأعلى."),
                      mcp_setup::vs_code_legacy_config(&path)),
                4 => (tr("Open Cursor Customize → MCP, or edit your user MCP file. Merge this entry into your user ~/.cursor/mcp.json, then reconnect and check the tools.", "افتح Customize ثم MCP في Cursor أو عدّل ملف MCP الخاص بالمستخدم. ادمج الإدخال في ~/.cursor/mcp.json الخاص بالمستخدم، ثم أعد الاتصال وافحص الأدوات."),
                      mcp_setup::portable_config(&path)),
                _ => (tr("Add a local stdio server named snapx. Use these command and argument values in your client's MCP settings.", "أضف خادم stdio محليًا باسم snapx. استخدم قيم الأمر والوسيط التالية في إعدادات MCP للعميل."),
                      mcp_setup::stdio_config(&path)),
            };
            documentation.set_uri(match agent.selected() {
                0 => "https://developers.openai.com/codex/mcp/",
                1 => "https://code.claude.com/docs/en/mcp",
                2 | 3 => "https://code.visualstudio.com/docs/agents/reference/mcp-configuration",
                4 => "https://cursor.com/docs/context/mcp",
                _ => "https://modelcontextprotocol.io/docs/develop/connect-local-servers",
            });
            instructions.set_text(crate::localization::text(if ready {
                help
            } else {
                tr(
                    "Choose the installed Snapx executable to generate setup instructions.",
                    "اختر ملف Snapx التنفيذي المثبّت لتوليد تعليمات الربط.",
                )
            }));
            preview.set_visible(ready);
            preview.buffer().set_text(&text);
            copy.set_label(crate::localization::text(if agent.selected() < 2 {
                tr("Copy command", "نسخ الأمر")
            } else {
                tr("Copy configuration", "نسخ الإعدادات")
            }));
            copy.set_sensitive(ready);
            prompt.set_sensitive(ready);
            check.set_sensitive(ready);
        }
    };
    executable.connect_changed({
        let update = update.clone();
        move |_| update()
    });
    agent.connect_selected_notify({
        let update = update.clone();
        move |_| update()
    });
    {
        let executable = executable.clone();
        pages.connect_visible_child_name_notify(move |pages| {
            if pages.visible_child_name().as_deref() == Some("mcp") && executable.text().is_empty()
            {
                if let Some(path) = mcp_setup::find_program(&super::snapx_program()) {
                    executable.set_text(&path.to_string_lossy());
                }
            }
        });
    }
    update();

    choose.connect_clicked({
        let parent = dialog.downgrade();
        let executable = executable.clone();
        let feedback = feedback.clone();
        move |_| {
            let chooser = gtk::FileChooserNative::new(
                Some(tr("Choose Snapx", "اختيار Snapx")),
                parent.upgrade().as_ref(),
                gtk::FileChooserAction::Open,
                Some(tr("Choose", "اختيار")),
                Some(tr("Cancel", "إلغاء")),
            );
            let executable = executable.clone();
            let feedback = feedback.clone();
            chooser.connect_response(move |chooser, response| {
                if response == gtk::ResponseType::Accept {
                    if let Some(path) = chooser
                        .file()
                        .and_then(|file| file.path())
                        .filter(|path| mcp_setup::is_executable(path))
                    {
                        executable.set_text(&path.to_string_lossy());
                        feedback.set_text("");
                    } else {
                        feedback.set_text(tr(
                            "Choose a local executable file.",
                            "اختر ملفًا تنفيذيًا محليًا.",
                        ));
                    }
                }
                chooser.destroy();
            });
            chooser.show();
        }
    });
    copy.connect_clicked({
        let feedback = feedback.clone();
        move |button| {
            let buffer = preview.buffer();
            button.clipboard().set_text(&buffer.text(
                &buffer.start_iter(),
                &buffer.end_iter(),
                false,
            ));
            feedback.set_text(tr("Copied.", "تم النسخ."));
        }
    });
    prompt.connect_clicked({
        let agent = agent.clone();
        let executable = executable.clone();
        let feedback = feedback.clone();
        move |button| {
            let text = mcp_setup::setup_prompt(executable.text().as_str(),
                agent.selected_item().and_then(|item| item.downcast::<gtk::StringObject>().ok())
                    .map(|item| item.string().to_string()).as_deref().unwrap_or("stdio client"),
                super::localization::rtl());
            button.clipboard().set_text(&text);
            feedback.set_text(tr("Prompt copied.", "تم نسخ التعليمات."));
        }
    });
    check.connect_clicked(move |button| {
        button.set_sensitive(false);
        feedback.set_text(tr("Checking the local connection…", "جارٍ اختبار الاتصال المحلي…"));
        let path = PathBuf::from(executable.text().as_str());
        let executable = executable.clone();
        let button = button.clone();
        let feedback = feedback.clone();
        glib::MainContext::default().spawn_local(async move {
            let result = gtk::gio::spawn_blocking(move || mcp_setup::check(&path)).await;
            button.set_sensitive(!executable.text().is_empty());
            match result {
                Ok(Ok(())) => feedback.set_text(tr("Snapx responded and listed all three tools. Reconnect your agent to verify it there.", "استجاب Snapx وعرض الأدوات الثلاث. أعد توصيل الوكيل للتحقّق من الاتصال داخله.")),
                Ok(Err(error)) => feedback.set_text(&format!("{error:#}", error = error)),
                Err(_) => feedback.set_text(tr("The check failed. Try again.", "تعذّر الاختبار. حاول مرة أخرى.")),
            }
        });
    });
    root
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn find(root: &gtk::Widget, name: &str) -> Option<gtk::Widget> {
        if root.widget_name() == name {
            return Some(root.clone());
        }
        let mut child = root.first_child();
        while let Some(widget) = child {
            if let Some(found) = find(&widget, name) {
                return Some(found);
            }
            child = widget.next_sibling();
        }
        None
    }

    #[test]
    #[ignore = "requires a GTK display"]
    fn mcp_page_persists_pause_and_resume_without_using_save() {
        if let Ok(language) = std::env::var("SNAPX_SIDEBAR_TEST_LANGUAGE") {
            super::super::localization::initialize(Some(&language));
        }
        gtk::init().unwrap();
        let profile = tempfile::tempdir().unwrap();
        let settings = profile.path().join("settings.json");
        std::fs::write(&settings, r#"{"roots":["/example"],"future":true}"#).unwrap();
        let dialog = gtk::Window::new();
        let pages = gtk::Stack::new();
        let root = page(&dialog, &pages, settings.clone());
        pages.add_named(
            &gtk::Box::new(gtk::Orientation::Vertical, 0),
            Some("general"),
        );
        pages.add_named(&root, Some("mcp"));
        pages.set_visible_child_name("mcp");
        let toggle = find(root.upcast_ref(), "mcp-access-toggle")
            .unwrap()
            .downcast::<gtk::Button>()
            .unwrap();
        let context = glib::MainContext::default();
        for (before, after, paused) in [
            (tr("Turn MCP off", "إيقاف MCP"), tr("Turn MCP on", "تشغيل MCP"), true),
            (tr("Turn MCP on", "تشغيل MCP"), tr("Turn MCP off", "إيقاف MCP"), false),
        ] {
            assert_eq!(toggle.label().as_deref(), Some(before));
            toggle.emit_clicked();
            let deadline = Instant::now() + Duration::from_secs(3);
            while toggle.label().as_deref() != Some(after) {
                assert!(
                    Instant::now() < deadline,
                    "MCP control never reflected saved state"
                );
                while context.pending() {
                    context.iteration(false);
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            let saved: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&settings).unwrap()).unwrap();
            assert_eq!(saved["mcp"]["paused"], paused);
            assert_eq!(saved["roots"][0], "/example");
            assert_eq!(saved["future"], true);
        }
        let agent = find(root.upcast_ref(), "mcp-agent").unwrap().downcast::<gtk::DropDown>().unwrap();
        let executable = find(root.upcast_ref(), "mcp-executable").unwrap().downcast::<gtk::Entry>().unwrap();
        executable.set_text("/Applications/App's Snapx.app/Contents/MacOS/snapx");
        assert_eq!(executable.direction(), gtk::TextDirection::Ltr);
        let preview = find(root.upcast_ref(), "mcp-client-config").unwrap().downcast::<gtk::TextView>().unwrap();
        for (selection, key) in [(2, "mcpServers"), (3, "servers"), (4, "mcpServers")] {
            agent.set_selected(selection);
            let buffer = preview.buffer();
            let text = buffer.text(&buffer.start_iter(), &buffer.end_iter(), false);
            let config: serde_json::Value = serde_json::from_str(&text).unwrap();
            assert_eq!(config[key]["snapx"]["command"], executable.text().as_str());
            assert_eq!(config[key]["snapx"]["args"], serde_json::json!(["mcp"]));
        }
        let sidebar = super::super::settings_navigation::sidebar(Some(&pages));
        assert_eq!(sidebar.row_at_index(1).unwrap().widget_name(), "mcp");
        assert!(sidebar.row_at_index(2).is_none(), "unmounted pages must not appear in navigation");
    }
}
