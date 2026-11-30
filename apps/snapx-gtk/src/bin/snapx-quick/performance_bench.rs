//! Opt-in deterministic benchmark. The same source is injected into both comparison checkouts.
//! No clipboard capture, action execution, model requests or personal index is used.
use super::*;
use std::time::Instant;
use serde_json::json;

fn summary(mut values: Vec<f64>) -> Value {
    values.sort_by(f64::total_cmp);
    let percentile = |p: f64| values[((values.len() as f64 * p).ceil() as usize).saturating_sub(1).min(values.len()-1)];
    json!({"samples":values.len(),"p50_us":percentile(0.5),"p95_us":percentile(0.95),"min_us":values[0],"max_us":values[values.len()-1],"mean_us":values.iter().sum::<f64>()/values.len() as f64})
}
fn measure(mut operation: impl FnMut(), iterations: usize) -> Value {
    for _ in 0..10 { operation(); }
    let values = (0..iterations).map(|_| {let start=Instant::now();operation();start.elapsed().as_secs_f64()*1e6}).collect();
    summary(values)
}
fn process_cpu() -> f64 {
    let mut value = libc::timespec {tv_sec:0,tv_nsec:0};
    unsafe {libc::clock_gettime(libc::CLOCK_PROCESS_CPUTIME_ID,&mut value);}
    value.tv_sec as f64+value.tv_nsec as f64/1e9
}
fn resident_kib() -> u64 {
    std::fs::read_to_string("/proc/self/status").unwrap().lines().find_map(|line|
        line.strip_prefix("VmRSS:").and_then(|line|line.split_whitespace().next()).and_then(|value|value.parse().ok())).unwrap_or(0)
}
fn pump_for(duration: Duration) {
    let context=glib::MainContext::ref_thread_default();let until=Instant::now()+duration;
    while Instant::now()<until {while context.pending(){context.iteration(false);}std::thread::sleep(Duration::from_millis(1));}
}
fn fixture_apps() -> Vec<snapx_app::quick::apps::AppEntry> {
    (0..300).map(|index|snapx_app::quick::apps::AppEntry {
        id:format!("fixture-{index:03}.desktop"),name:format!("Fixture Utility {index:03}"),
        generic:"Benchmark utility".into(),comment:format!("Offline fixture application {index:03}"),
        keywords:vec!["fixture".into(),"utility".into()],exec:"/nonexistent/snapx-benchmark-no-execute".into(),
        icon:"application-x-executable-symbolic".into(),path:String::new(), settings_topics: Vec::new(), terminal:false,
    }).collect()
}
fn fixture_launcher(root: &Path) -> Launcher {
    let snippets=root.join("snippets.json");std::fs::write(&snippets,r#"{"snippets":[]}"#).unwrap();
    let usage=root.join("usage.json");
    std::fs::write(&usage,serde_json::to_vec(&json!({"fixture-042.desktop":{"count":5,"last":0.0}})).unwrap()).unwrap();
    let mut clipboard=snapx_app::quick::clipboard::ClipboardStore::open(&root.join("clipboard.sqlite"),500).unwrap();
    for index in 0..500 {clipboard.record(&format!("Fixture clipboard message{index:04} alpha beta gamma delta repeated searchable text رقم {index}" )).unwrap();}
    Launcher::new(fixture_apps(),Some(clipboard),snapx_app::quick::snippets::Snippets::load(&snippets),
        Default::default(),Default::default(),None).with_app_usage_path(usage)
}
fn row(index:usize, changed:bool)->RowData {
    RowData {group:Group::Clipboard,other_match:false,kind:"clipboard".into(),icon:"edit-paste-symbolic".into(),
        title:format!("Fixture clipboard item {index:04}"),subtitle:format!("Offline generated content {}",if changed{"B"}else{"A"}),
        badge:String::new(),target:Target::Quick(Action::Copy{text:format!("generated fixture {index:04}")})}
}
fn set_rows(ui:&Rc<Ui>, rows:Vec<RowData>) {
    let mut state=ui.state.borrow_mut();state.filter=Filter::Clipboard;state.search_off=true;
    state.quick_rows.clear();state.file_rows.clear();state.rows=rows;state.selected=usize::MAX;
    state.pending=None;state.pending_meaning=None;state.note_pending=false;state.emoji_pending=false;
}
fn render_replay(ui:&Rc<Ui>,count:usize,mode:&str)->Value {
    let rows:Vec<_>=(0..count).map(|index|row(index,false)).collect();
    set_rows(ui,rows.clone());render(ui);pump_for(Duration::from_millis(30));
    let mut render_values=Vec::new();let mut stall_values=Vec::new();
    for iteration in 0..25 {
        let mut current=rows.clone();
        if mode=="one_changed" {current[0]=row(0,iteration%2==0);}
        if mode=="rotated" {current.rotate_left(iteration%count);}
        set_rows(ui,current);
        let resumed=Rc::new(Cell::new(None));let received=resumed.clone();let start=Instant::now();
        glib::timeout_add_local_once(Duration::ZERO,move ||received.set(Some(start.elapsed().as_secs_f64()*1e6)));
        render(ui);render_values.push(start.elapsed().as_secs_f64()*1e6);
        let context=glib::MainContext::ref_thread_default();
        while resumed.get().is_none(){assert!(start.elapsed()<Duration::from_secs(10));context.iteration(false);}
        stall_values.push(resumed.get().unwrap());pump_for(Duration::from_millis(3));
    }
    json!({"rows":count,"scenario":mode,"render_sync":summary(render_values),"main_loop_resume":summary(stall_values)})
}
#[test]
#[ignore="opt-in benchmark: requires isolated Xvfb and private session bus"]
fn launcher_replay() {
    assert_eq!(std::env::var("SNAPX_BENCH_ISOLATED").as_deref(),Ok("1"));
    assert_eq!(std::env::var("GDK_BACKEND").as_deref(),Ok("x11"));
    let directory=tempfile::tempdir().unwrap();let root=directory.path();
    let setup_start=Instant::now();let launcher=Rc::new(fixture_launcher(root));let fixture_setup_us=setup_start.elapsed().as_secs_f64()*1e6;
    let mut report=json!({"schema":1,"fixture":{"apps":300,"clipboard_entries":500,"seed":1},"fixture_setup_us":fixture_setup_us,"queries":{}});
    for query in ["","f","fi","fix","fixture","utility 042","app for fixture"] {
        report["queries"][format!("apps:{query}")]=measure(||{std::hint::black_box(launcher.app_rows(query,300));},100);
    }
    for query in ["","f","fi","fixture","message","message0499","رقم"] {
        report["queries"][format!("clipboard:{query}")]=measure(||{std::hint::black_box(launcher.clipboard_rows(query,500));},100);
    }
    for query in ["fixture","app for fixture","utility 042","3+3","emoji: tree"] {
        report["queries"][format!("quick:{query}")]=measure(||{std::hint::black_box(launcher.suggest_deferred_notes(query));},100);
    }
    report["configuration_replay"]=measure(||{std::hint::black_box(search_configuration(0));},200);
    if std::env::var("SNAPX_BENCH_MODE").as_deref()!=Ok("queries") {
        let apps_dir=PathBuf::from(std::env::var_os("XDG_DATA_HOME").unwrap()).join("applications");
        std::fs::create_dir_all(&apps_dir).unwrap();
        for index in 0..300 {std::fs::write(apps_dir.join(format!("snapx-benchmark-{index:03}.desktop")),
            format!("[Desktop Entry]\nType=Application\nName=Snapx Benchmark Fixture {index:03}\nExec=/nonexistent/snapx-benchmark-no-execute\nIcon=application-x-executable-symbolic\n")).unwrap();}
        let start=Instant::now();let discovery=Launcher::from_environment();let initial=start.elapsed().as_secs_f64()*1e6;
        let installed=discovery.app_rows("",100_000).len();
        std::thread::sleep(Duration::from_millis(2100));
        std::fs::write(apps_dir.join("snapx-benchmark-fresh.desktop"),"[Desktop Entry]\nType=Application\nName=Snapx Benchmark Fresh Sentinel\nExec=/nonexistent/snapx-benchmark-no-execute\nIcon=application-x-executable-symbolic\n").unwrap();
        let start=Instant::now();std::hint::black_box(discovery.rescan_apps());let dispatch=start.elapsed().as_secs_f64()*1e6;
        let mut polls=0;
        loop {
            let found=discovery.app_rows("Snapx Benchmark Fresh Sentinel",300).iter().any(|row|matches!(&row.action,Action::LaunchApp{id,..}if id=="snapx-benchmark-fresh"));
            if found {break;}assert!(start.elapsed()<Duration::from_secs(20),"app discovery did not refresh the fixture");
            std::thread::sleep(Duration::from_millis(5));std::hint::black_box(discovery.rescan_apps());polls+=1;
        }
        report["app_discovery"]=json!({"fixture_desktop_files":300,"initial_installed_count_including_system":installed,
            "initial_sync_factory_us":initial,"after_change_dispatch_us":dispatch,"freshness_from_rescan_us":start.elapsed().as_secs_f64()*1e6,"polls":polls});

        gtk::init().unwrap();
        if let Some(settings)=gtk::Settings::default(){
            settings.set_property("gtk-enable-animations",false);
            // Programmatic typing does not reset GTK4.24's caret timeout. Equalize this fixture-only animation.
            settings.set_property("gtk-cursor-blink",false);
        }
        let app=gtk::Application::new(Some("io.github.snapx.Benchmark"),Default::default());
        app.register(None::<&gtk::gio::Cancellable>).unwrap();
        let supervisor=Rc::new(index_supervisor::Supervisor::new(snapx_program(),paths::settings_file(),paths::default_index(),Stdio::null));
        let start=Instant::now();let ui=build_ui(&app,launcher,WorkerSupervisor::from_index(supervisor.clone()));ui.state.borrow_mut().search_off=true;
        report["cold_fixture_ui_build_us"]=json!(start.elapsed().as_secs_f64()*1e6);
        set_rows(&ui,(0..30).map(|index|row(index,false)).collect());render(&ui);ui.window.present();reveal_panel(&ui);
        pump_for(Duration::from_millis(100));
        let mut renders=Vec::new();for count in [30,300,500]{for mode in ["unchanged","one_changed","rotated"]{renders.push(render_replay(&ui,count,mode));}}
        report["render_replay"]=json!(renders);
        let mut typing=Vec::new();
        for (filter,queries) in [(Filter::Apps,vec!["f","fi","fix","fixture","utility 042",""]),
                                  (Filter::Clipboard,vec!["f","fi","fix","fixture","message","message0499",""])] {
            ui.state.borrow_mut().filter=filter;
            let mut samples=Vec::new();let mut row_counts=Vec::new();
            for _ in 0..5 {for query in &queries {
                let start=Instant::now();ui.entry.set_text(query);
                samples.push(start.elapsed().as_secs_f64()*1e6);
                // Cancel package-source lookup before pumping timers: this fixture never performs network discovery.
                std::hint::black_box(ui.launcher.request_catalog("",false));
                row_counts.push(ui.state.borrow().rows.len());pump_for(Duration::from_millis(3));
            }}
            typing.push(json!({"mode":filter.mode(),"sync_keystroke_to_rows":summary(samples),"row_counts":row_counts}));
        }
        report["typing_replay"]=json!(typing);
        let picture=root.join("preview.png");
        image::RgbaImage::from_pixel(800,600,image::Rgba([40,100,180,255])).save(&picture).unwrap();
        report["preview_control"]=json!({"fixture":"800x600 generated PNG; no OCR or model",
            "explicit_texture_decode":measure(||{std::hint::black_box(gtk::gdk::Texture::from_file(&gtk::gio::File::for_path(&picture)).unwrap());},30),
            "picture_widget_build":measure(||{std::hint::black_box(picture_widget(&picture));},30),
            "decode_calls":40,"picture_widget_calls":40});
        // Drain typing/image layout first, then distinguish transient redraws from steady CPU use.
        pump_for(Duration::from_secs(1));
        let mut idle_windows=Vec::new();
        let blink=gtk::Settings::default().map(|settings|json!({"enabled":settings.property::<bool>("gtk-cursor-blink"),
            "period_ms":settings.gtk_cursor_blink_time(),"timeout_seconds":settings.gtk_cursor_blink_timeout()}));
        report["caret_blink_control"]=json!(blink);
        for window in 0..3 {
            let frame=ui.window.frame_clock().map(|clock|clock.frame_counter()).unwrap_or(0);
            let cpu=process_cpu();let wall=Instant::now();pump_for(Duration::from_secs(2));
            idle_windows.push(json!({"window":window,"settle_seconds_before_first_window":1,
                "wall_seconds":wall.elapsed().as_secs_f64(),"cpu_seconds":process_cpu()-cpu,"rss_kib":resident_kib(),
                "frame_counter_delta":ui.window.frame_clock().map(|clock|clock.frame_counter()).unwrap_or(frame)-frame,
                "window_active":ui.window.is_active(),"entry_focus":ui.entry.has_focus()}));
        }
        report["idle_visible_windows"]=json!(idle_windows);
        report["idle"]=idle_windows[2].clone();
        ui.window.hide();pump_for(Duration::from_millis(200));
        let cpu=process_cpu();let wall=Instant::now();pump_for(Duration::from_secs(2));
        report["idle_hidden"]=json!({"wall_seconds":wall.elapsed().as_secs_f64(),"cpu_seconds":process_cpu()-cpu,"rss_kib":resident_kib()});
        ui.window.close();supervisor.shutdown();
    }
    report["rss_end_kib"]=json!(resident_kib());
    std::fs::write(std::env::var_os("SNAPX_BENCH_OUTPUT").expect("report path"),serde_json::to_vec_pretty(&report).unwrap()).unwrap();
}
