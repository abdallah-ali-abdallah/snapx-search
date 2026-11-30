//! Language selection and translations for the launcher shell.
use std::sync::{OnceLock, atomic::{AtomicUsize, Ordering}};

#[path = "settings_format.rs"]
mod settings_format;
pub(crate) use settings_format::format;

pub const LANGUAGES: [(&str, &str); 15] = [
    ("en", "English"),
    ("zh", "中文"),
    ("es", "Español"),
    ("hi", "हिन्दी"),
    ("ar", "العربية"),
    ("pt", "Português"),
    ("bn", "বাংলা"),
    ("ru", "Русский"),
    ("ja", "日本語"),
    ("de", "Deutsch"),
    ("fr", "Français"),
    ("id", "Bahasa Indonesia"),
    ("ur", "اردو"),
    ("tr", "Türkçe"),
    ("ko", "한국어"),
];
static LANGUAGE: AtomicUsize = AtomicUsize::new(usize::MAX);

pub fn index(code: Option<&str>) -> usize {
    let code = code
        .unwrap_or("en")
        .split(['_', '-', '.', '@'])
        .next()
        .unwrap_or("en");
    LANGUAGES
        .iter()
        .position(|(candidate, _)| candidate.eq_ignore_ascii_case(code))
        .unwrap_or(0)
}
/// Pick the first supported system preference, including macOS region tags.
pub fn preferred_index(preferences: &[String]) -> usize {
    preferences.iter().find_map(|code| {
        let base = code.split(['_', '-', '.', '@']).next()?;
        LANGUAGES.iter().position(|(candidate, _)| candidate.eq_ignore_ascii_case(base))
    }).unwrap_or(0)
}
pub fn system_index() -> usize {
    preferred_index(&snapx_app::quick::locale::system_languages())
}
pub fn resolve_index(choice: Option<&str>, system: usize) -> usize {
    match choice.filter(|code| *code != "system" && !code.is_empty()) {
        Some(code) => index(Some(code)),
        None => system,
    }
}
pub fn selection(choice: Option<&str>) -> u32 {
    match choice {
        Some(code) if code != "system" && LANGUAGES.iter().any(|(c, _)| *c == code) => {
            index(Some(code)) as u32 + 1
        }
        _ => 0,
    }
}
pub fn initialize(code: Option<&str>) {
    let _ = LANGUAGE.compare_exchange(usize::MAX, index(code), Ordering::AcqRel, Ordering::Acquire);
}
pub fn current() -> usize {
    let language = LANGUAGE.load(Ordering::Acquire);
    if language < LANGUAGES.len() { language } else { 0 }
}
pub fn rtl() -> bool {
    matches!(LANGUAGES[current()].0, "ar" | "ur")
}

/// Translate display text without changing stored keys, paths or entry values.
/// Settings helpers use English source text as the stable catalog key.
pub fn text(source: &str) -> &str {
    text_for(LANGUAGES[current()].0, source)
}
fn catalog() -> &'static std::collections::HashMap<String, std::collections::HashMap<String, String>> {
    static CATALOG: OnceLock<std::collections::HashMap<String, std::collections::HashMap<String, String>>> = OnceLock::new();
    CATALOG.get_or_init(|| serde_json::from_str(include_str!("settings_translations.json")).expect("validated settings translations"))
}
fn text_for<'a>(language: &str, source: &'a str) -> &'a str {
    catalog().get(language).and_then(|entries| entries.get(source)).map(String::as_str).unwrap_or(source)
}

pub fn set_current(language: usize) {
    assert!(language < LANGUAGES.len());
    LANGUAGE.store(language, Ordering::Release);
}

/// Recover the source of owned chrome once, then retain it across live switches.
/// Result text and editable values are excluded by the binding owner.
pub fn source_key(rendered: &str, language: usize) -> Option<&'static str> {
    let catalog = catalog();
    if language != 0 {
        if let Some(entries) = catalog.get(LANGUAGES[language].0) {
            if let Some((source, _)) = entries.iter().find(|(_, value)| value.as_str() == rendered) {
                return Some(source);
            }
        }
    }
    catalog.get("ar")?.get_key_value(rendered).map(|(source, _)| source.as_str())
}

/// GTK binds gettext to its compile-time prefix during initialization. Rebind
/// its catalogs after GTK starts so relocated macOS bundles also translate
/// toolkit-owned search fields, clear buttons and accessibility hints.
#[cfg(target_os = "macos")]
pub fn bind_gtk_catalogs() {
    use std::ffi::{c_char, CString};
    use std::path::PathBuf;
    #[link(name = "intl")]
    unsafe extern "C" {
        fn libintl_bindtextdomain(domain: *const c_char, directory: *const c_char) -> *mut c_char;
        fn libintl_bind_textdomain_codeset(domain: *const c_char, codeset: *const c_char) -> *mut c_char;
    }
    let bundled = std::env::current_exe().ok().and_then(|exe| {
        Some(exe.parent()?.parent()?.join("Resources/share/locale"))
    });
    let development = std::env::var_os("SNAPX_GTK_PREFIX").map(PathBuf::from).map(|prefix| prefix.join("share/locale"));
    let Some(directory) = bundled.into_iter().chain(development).find(|path| path.is_dir()) else { return };
    let Ok(directory) = CString::new(directory.as_os_str().as_encoded_bytes()) else { return };
    for domain in [c"gtk40", c"gtk40-properties"] {
        unsafe {
            libintl_bindtextdomain(domain.as_ptr(), directory.as_ptr());
            libintl_bind_textdomain_codeset(domain.as_ptr(), c"UTF-8".as_ptr());
        }
    }
}

/// Change gettext only on GTK's thread. This avoids changing the process
/// environment while indexing and download threads are running.
#[cfg(target_os = "macos")]
pub fn select_gtk_language() {
    use std::{cell::RefCell, ffi::CString};
    thread_local! {
        // Keep handles for this UI thread's lifetime; at most one per language.
        static LOCALES: RefCell<Vec<(usize, libc::locale_t)>> = const { RefCell::new(Vec::new()) };
    }
    let language = current();
    LOCALES.with(|locales| {
        let mut locales = locales.borrow_mut();
        if let Some((_, locale)) = locales.iter().find(|(code, _)| *code == language) {
            unsafe { libc::uselocale(*locale); }
            return;
        }
        let names = ["en_US", "zh_CN", "es_ES", "hi_IN", "ar_EG", "pt_BR", "bn_IN", "ru_RU", "ja_JP", "de_DE", "fr_FR", "id_ID", "ur_PK", "tr_TR", "ko_KR"];
        for name in [names[language], "en_US"] {
            let name = CString::new(format!("{name}.UTF-8")).unwrap();
            unsafe {
                let base = libc::duplocale(libc::uselocale(std::ptr::null_mut()));
                if base.is_null() { return; }
                let locale = libc::newlocale(libc::LC_MESSAGES_MASK, name.as_ptr(), base);
                if locale.is_null() { libc::freelocale(base); continue; }
                libc::uselocale(locale);
                locales.push((language, locale));
                return;
            }
        }
    });
}

pub fn tr(key: &str) -> &'static str {
    let row: [&str; 15] = match key {
        "cancel" => ["Cancel", "取消", "Cancelar", "रद्द करें", "إلغاء", "Cancelar", "বাতিল", "Отмена", "キャンセル", "Abbrechen", "Annuler", "Batal", "منسوخ", "İptal", "취소"],
        "welcome_setup" => ["Welcome and setup", "欢迎与设置", "Bienvenida y configuración", "स्वागत और सेटअप", "الترحيب والإعداد", "Boas-vindas e configuração", "স্বাগতম ও সেটআপ", "Приветствие и настройка", "ようこそ・セットアップ", "Willkommen und Einrichtung", "Bienvenue et configuration", "Selamat datang dan penyiapan", "خوش آمدید اور ترتیب", "Karşılama ve kurulum", "환영 및 설정"],
        "welcome_setup_description" => ["Choose models, hardware, folders, file types and optional code/face indexing. Existing settings are kept unless you change them.", "选择模型、硬件、文件夹、文件类型和可选的代码/人脸索引。未更改的设置将保留。", "Elige modelos, hardware, carpetas, tipos de archivo e indexación opcional de código/rostros. Se conservan los ajustes que no cambies.", "मॉडल, हार्डवेयर, फ़ोल्डर, फ़ाइल प्रकार और वैकल्पिक कोड/चेहरा इंडेक्स चुनें। बाकी सेटिंग बनी रहेंगी।", "اختر النماذج والأجهزة والمجلدات وأنواع الملفات وفهرسة الكود والوجوه الاختيارية. تُحفظ الإعدادات الحالية ما لم تغيّرها.", "Escolha modelos, hardware, pastas, tipos de arquivo e indexação opcional de código/rostos. As configurações não alteradas são mantidas.", "মডেল, হার্ডওয়্যার, ফোল্ডার, ফাইলের ধরন ও ঐচ্ছিক কোড/মুখ সূচি বেছে নিন। অপরিবর্তিত সেটিং রাখা হয়।", "Выберите модели, оборудование, папки, типы файлов и индексацию кода/лиц. Неизменённые настройки сохранятся.", "モデル、ハードウェア、フォルダー、ファイル形式、コード・顔のインデックスを選択します。変更しない設定は保持されます。", "Modelle, Hardware, Ordner, Dateitypen und optionale Code-/Gesichtsindizierung wählen. Unveränderte Einstellungen bleiben erhalten.", "Choisissez les modèles, le matériel, les dossiers, les types de fichiers et l’indexation du code/des visages. Les autres réglages sont conservés.", "Pilih model, perangkat keras, folder, jenis berkas, dan indeks kode/wajah opsional. Pengaturan yang tidak diubah tetap disimpan.", "ماڈل، ہارڈویئر، فولڈر، فائل کی اقسام اور اختیاری کوڈ/چہرہ انڈیکس منتخب کریں۔ باقی ترتیبات برقرار رہیں گی۔", "Model, donanım, klasör, dosya türleri ve isteğe bağlı kod/yüz dizinlemeyi seçin. Değiştirmediğiniz ayarlar korunur.", "모델, 하드웨어, 폴더, 파일 형식 및 선택적 코드/얼굴 색인을 선택하세요. 변경하지 않은 설정은 유지됩니다."],
        "run_setup" => ["Run setup wizard…", "运行设置向导…", "Abrir asistente de configuración…", "सेटअप विज़ार्ड चलाएँ…", "تشغيل معالج الإعداد…", "Executar assistente de configuração…", "সেটআপ উইজার্ড চালান…", "Запустить мастер настройки…", "セットアップを開始…", "Einrichtungsassistent starten…", "Lancer l’assistant de configuration…", "Jalankan panduan penyiapan…", "ترتیب کا وزرڈ چلائیں…", "Kurulum sihirbazını çalıştır…", "설정 마법사 실행…"],
        "resume_downloads" => ["Resume downloads…", "继续下载…", "Reanudar descargas…", "डाउनलोड फिर शुरू करें…", "استئناف التنزيلات…", "Retomar downloads…", "ডাউনলোড চালু করুন…", "Продолжить загрузки…", "ダウンロードを再開…", "Downloads fortsetzen…", "Reprendre les téléchargements…", "Lanjutkan unduhan…", "ڈاؤن لوڈ جاری رکھیں…", "İndirmelere devam et…", "다운로드 계속…"],
        "general_description" => ["Basic application behavior and integration.", "基本应用行为和集成。", "Comportamiento e integración de la aplicación.", "ऐप का सामान्य व्यवहार और एकीकरण।", "السلوك الأساسي للتطبيق والتكامل مع النظام.", "Comportamento e integração do aplicativo.", "অ্যাপের সাধারণ আচরণ ও সংযোগ।", "Основное поведение приложения и интеграция.", "アプリの基本動作と連携。", "Grundlegendes App-Verhalten und Integration.", "Comportement et intégration de l’application.", "Perilaku dasar dan integrasi aplikasi.", "ایپ کا بنیادی رویہ اور انضمام۔", "Temel uygulama davranışı ve entegrasyon.", "기본 앱 동작 및 통합."],
        "detected_environment" => ["Detected environment", "检测到的环境", "Entorno detectado", "पहचाना गया परिवेश", "البيئة المكتشفة", "Ambiente detectado", "শনাক্ত পরিবেশ", "Обнаруженная среда", "検出された環境", "Erkannte Umgebung", "Environnement détecté", "Lingkungan terdeteksi", "شناخت شدہ ماحول", "Algılanan ortam", "감지된 환경"],
        "apps_integration" => ["Applications integration", "应用集成", "Integración de aplicaciones", "ऐप एकीकरण", "تكامل التطبيقات", "Integração de aplicativos", "অ্যাপ সংযোগ", "Интеграция приложений", "アプリ連携", "Anwendungsintegration", "Intégration des applications", "Integrasi aplikasi", "ایپس کا انضمام", "Uygulama entegrasyonu", "앱 통합"],
        "system_settings_integration" => ["System settings integration", "系统设置集成", "Integración de ajustes del sistema", "सिस्टम सेटिंग एकीकरण", "تكامل إعدادات النظام", "Integração das configurações do sistema", "সিস্টেম সেটিং সংযোগ", "Интеграция системных настроек", "システム設定との連携", "Integration der Systemeinstellungen", "Intégration des réglages système", "Integrasi pengaturan sistem", "نظام کی ترتیبات کا انضمام", "Sistem ayarları entegrasyonu", "시스템 설정 통합"],
        "desktop_actions_integration" => ["Desktop actions integration", "桌面操作集成", "Integración de acciones del escritorio", "डेस्कटॉप क्रिया एकीकरण", "تكامل إجراءات سطح المكتب", "Integração de ações da área de trabalho", "ডেস্কটপ কাজের সংযোগ", "Интеграция действий рабочего стола", "デスクトップ操作との連携", "Integration der Desktop-Aktionen", "Intégration des actions du bureau", "Integrasi tindakan desktop", "ڈیسک ٹاپ اعمال کا انضمام", "Masaüstü eylemleri entegrasyonu", "데스크톱 작업 통합"],
        "integration_note" => ["Desktop integration is detected automatically at startup.", "启动时自动检测桌面集成。", "La integración del escritorio se detecta al iniciar.", "शुरू होने पर डेस्कटॉप एकीकरण अपने आप पहचाना जाता है।", "يُكتشف تكامل سطح المكتب تلقائياً عند التشغيل.", "A integração é detectada automaticamente ao iniciar.", "চালুর সময় ডেস্কটপ সংযোগ স্বয়ংক্রিয়ভাবে শনাক্ত হয়।", "Интеграция определяется автоматически при запуске.", "デスクトップ連携は起動時に自動検出されます。", "Die Desktop-Integration wird beim Start automatisch erkannt.", "L’intégration du bureau est détectée au démarrage.", "Integrasi desktop dideteksi otomatis saat mulai.", "ڈیسک ٹاپ انضمام آغاز پر خود بخود شناخت ہوتا ہے۔", "Masaüstü entegrasyonu başlangıçta otomatik algılanır.", "시작할 때 데스크톱 통합을 자동 감지합니다."],
        "start_login" => ["Start at login", "登录时启动", "Iniciar al acceder", "लॉगिन पर शुरू करें", "التشغيل عند تسجيل الدخول", "Iniciar ao entrar", "লগইনে চালু করুন", "Запускать при входе", "ログイン時に起動", "Bei Anmeldung starten", "Lancer à la connexion", "Mulai saat masuk", "لاگ ان پر چلائیں", "Oturum açıldığında başlat", "로그인 시 시작"],
        "search_shortcut" => ["Search shortcut", "搜索快捷键", "Atajo de búsqueda", "खोज शॉर्टकट", "اختصار البحث", "Atalho de pesquisa", "অনুসন্ধানের শর্টকাট", "Сочетание для поиска", "検索ショートカット", "Suchkürzel", "Raccourci de recherche", "Pintasan pencarian", "تلاش کا شارٹ کٹ", "Arama kısayolu", "검색 단축키"],
        "shortcut_note_macos" => ["Use the search shortcut to open Snapx from other apps.", "使用搜索快捷键从其他应用打开 Snapx。", "Usa el atajo de búsqueda para abrir Snapx desde otras aplicaciones.", "अन्य ऐप से Snapx खोलने के लिए खोज शॉर्टकट का उपयोग करें।", "استخدم اختصار البحث لفتح Snapx من التطبيقات الأخرى.", "Use o atalho de pesquisa para abrir o Snapx de outros aplicativos.", "অন্য অ্যাপ থেকে Snapx খুলতে অনুসন্ধানের শর্টকাট ব্যবহার করুন।", "Используйте сочетание поиска, чтобы открыть Snapx из других приложений.", "検索ショートカットで他のアプリから Snapx を開きます。", "Mit dem Suchkürzel Snapx aus anderen Apps öffnen.", "Utilisez le raccourci pour ouvrir Snapx depuis d’autres applications.", "Gunakan pintasan pencarian untuk membuka Snapx dari aplikasi lain.", "دیگر ایپس سے Snapx کھولنے کے لیے تلاش کا شارٹ کٹ استعمال کریں۔", "Snapx’i diğer uygulamalardan açmak için arama kısayolunu kullanın.", "검색 단축키로 다른 앱에서 Snapx를 여세요."],
        "clipboard_shortcut" => ["Super+M searches the clipboard", "Super+M 搜索剪贴板", "Super+M busca en el portapapeles", "Super+M क्लिपबोर्ड में खोजता है", "البحث في الحافظة باستخدام Super+M", "Super+M pesquisa a área de transferência", "Super+M ক্লিপবোর্ডে খোঁজে", "Super+M ищет в буфере обмена", "Super+M でクリップボードを検索", "Super+M durchsucht die Zwischenablage", "Super+M recherche dans le presse-papiers", "Super+M mencari di papan klip", "Super+M کلپ بورڈ میں تلاش کرتا ہے", "Super+M panoda arar", "Super+M으로 클립보드 검색"],
        "clipboard_shortcut_note" => ["Opens Snapx and searches clipboard text or a picture. Save to apply. If the shortcut is unavailable, assign snapx-quick --clipboard in keyboard settings.", "打开 Snapx 并搜索剪贴板文本或图片。保存后生效。若快捷键不可用，请在键盘设置中指定 snapx-quick --clipboard。", "Abre Snapx y busca el texto o la imagen del portapapeles. Guarda para aplicar. Si el atajo no funciona, asigna snapx-quick --clipboard en los ajustes del teclado.", "Snapx खोलकर क्लिपबोर्ड का पाठ या चित्र खोजता है। लागू करने के लिए सहेजें। शॉर्टकट उपलब्ध न हो तो कीबोर्ड सेटिंग में snapx-quick --clipboard जोड़ें।", "يفتح Snapx ويبحث بنص الحافظة أو صورتها. احفظ للتطبيق. إذا تعذّر تسجيل الاختصار، عيّن snapx-quick --clipboard في إعدادات لوحة المفاتيح.", "Abre o Snapx e pesquisa o texto ou imagem da área de transferência. Salve para aplicar. Se o atalho não estiver disponível, atribua snapx-quick --clipboard nas configurações do teclado.", "Snapx খুলে ক্লিপবোর্ডের লেখা বা ছবি খোঁজে। প্রয়োগ করতে সংরক্ষণ করুন। শর্টকাট না থাকলে কীবোর্ড সেটিংয়ে snapx-quick --clipboard দিন।", "Открывает Snapx и ищет текст или изображение из буфера. Сохраните для применения. Если сочетание недоступно, назначьте snapx-quick --clipboard в настройках клавиатуры.", "Snapx を開き、クリップボードの文字や画像を検索します。保存して適用します。ショートカットが使えない場合はキーボード設定で snapx-quick --clipboard を割り当ててください。", "Öffnet Snapx und sucht nach Text oder Bild in der Zwischenablage. Zum Anwenden speichern. Falls nötig, snapx-quick --clipboard in den Tastatureinstellungen zuweisen.", "Ouvre Snapx et recherche le texte ou l’image du presse-papiers. Enregistrez pour appliquer. Si nécessaire, attribuez snapx-quick --clipboard dans les réglages clavier.", "Membuka Snapx dan mencari teks atau gambar papan klip. Simpan untuk menerapkan. Jika pintasan tidak tersedia, tetapkan snapx-quick --clipboard di pengaturan papan ketik.", "Snapx کھول کر کلپ بورڈ کے متن یا تصویر کی تلاش کرتا ہے۔ محفوظ کریں۔ شارٹ کٹ دستیاب نہ ہو تو کی بورڈ کی ترتیبات میں snapx-quick --clipboard مقرر کریں۔", "Snapx’i açıp pano metnini veya resmini arar. Uygulamak için kaydedin. Kısayol kullanılamıyorsa klavye ayarlarında snapx-quick --clipboard atayın.", "Snapx를 열어 클립보드의 텍스트나 이미지를 검색합니다. 저장하여 적용하세요. 단축키를 사용할 수 없으면 키보드 설정에서 snapx-quick --clipboard를 지정하세요."],
        "metadata_title" => ["Title","标题","Título","शीर्षक","العنوان","Título","শিরোনাম","Название","タイトル","Titel","Titre","Judul","عنوان","Başlık","제목"],
        "metadata_author" => ["Author","作者","Autor","लेखक","المؤلف","Autor","লেখক","Автор","著者","Autor","Auteur","Penulis","مصنف","Yazar","저자"],
        "metadata_subject" => ["Subject","主题","Asunto","विषय","الموضوع","Assunto","বিষয়","Тема","件名","Thema","Sujet","Subjek","موضوع","Konu","주제"],
        "metadata_publisher" => ["Publisher","出版商","Editorial","प्रकाशक","الناشر","Editora","প্রকাশক","Издатель","出版社","Verlag","Éditeur","Penerbit","ناشر","Yayınevi","출판사"],
        "metadata_language" => ["Language","语言","Idioma","भाषा","اللغة","Idioma","ভাষা","Язык","言語","Sprache","Langue","Bahasa","زبان","Dil","언어"],
        "metadata_pages" => ["Pages","页数","Páginas","पृष्ठ","الصفحات","Páginas","পৃষ্ঠা","Страницы","ページ数","Seiten","Pages","Halaman","صفحات","Sayfalar","페이지"],
        "metadata_dimensions" => ["Dimensions","尺寸","Dimensiones","आयाम","الأبعاد","Dimensões","মাত্রা","Размеры","寸法","Abmessungen","Dimensions","Dimensi","ابعاد","Boyutlar","크기"],
        "metadata_duration" => ["Duration","时长","Duración","अवधि","المدة","Duração","সময়কাল","Длительность","長さ","Dauer","Durée","Durasi","دورانیہ","Süre","길이"],
        "metadata_seconds" => ["seconds","秒","segundos","सेकंड","ثانية","segundos","সেকেন্ড","секунд","秒","Sekunden","secondes","detik","سیکنڈ","saniye","초"],
        "metadata_frame_rate" => ["Frame rate","帧率","Frecuencia de cuadros","फ़्रेम दर","معدل الإطارات","Taxa de quadros","ফ্রেম রেট","Частота кадров","フレームレート","Bildrate","Fréquence d’images","Laju bingkai","فریم کی شرح","Kare hızı","프레임 속도"],
        "metadata_video_codec" => ["Video codec","视频编解码器","Códec de vídeo","वीडियो कोडेक","ترميز الفيديو","Codec de vídeo","ভিডিও কোডেক","Видеокодек","動画コーデック","Videocodec","Codec vidéo","Codec video","ویڈیو کوڈیک","Video kodeği","비디오 코덱"],
        "metadata_audio_codec" => ["Audio codec","音频编解码器","Códec de audio","ऑडियो कोडेक","ترميز الصوت","Codec de áudio","অডিও কোডেক","Аудиокодек","音声コーデック","Audiocodec","Codec audio","Codec audio","آڈیو کوڈیک","Ses kodeği","오디오 코덱"],
        "metadata_captured" => ["Captured","拍摄时间","Capturado","कैप्चर किया गया","وقت الالتقاط","Capturado","ধারণের সময়","Снято","撮影日時","Aufgenommen","Capturé","Diambil","ریکارڈ کیا گیا","Çekim zamanı","촬영 시간"],
        "metadata_camera_make" => ["Camera make","相机品牌","Marca de cámara","कैमरा निर्माता","صانع الكاميرا","Marca da câmera","ক্যামেরার নির্মাতা","Производитель камеры","カメラメーカー","Kamerahersteller","Fabricant de l’appareil","Merek kamera","کیمرہ ساز","Kamera üreticisi","카메라 제조사"],
        "metadata_camera_model" => ["Camera model","相机型号","Modelo de cámara","कैमरा मॉडल","طراز الكاميرا","Modelo da câmera","ক্যামেরার মডেল","Модель камеры","カメラモデル","Kameramodell","Modèle de l’appareil","Model kamera","کیمرہ ماڈل","Kamera modeli","카메라 모델"],
        "metadata_lens" => ["Lens","镜头","Objetivo","लेंस","العدسة","Lente","লেন্স","Объектив","レンズ","Objektiv","Objectif","Lensa","لینس","Lens","렌즈"],
        "metadata_exposure" => ["Exposure","曝光","Exposición","एक्सपोज़र","التعريض","Exposição","এক্সপোজার","Выдержка","露出","Belichtung","Exposition","Eksposur","ایکسپوژر","Pozlama","노출"],
        "metadata_aperture" => ["Aperture","光圈","Apertura","अपर्चर","فتحة العدسة","Abertura","অ্যাপারচার","Диафрагма","絞り","Blende","Ouverture","Bukaan","اپرچر","Diyafram","조리개"],
        "metadata_iso" => ["ISO","ISO","ISO","ISO","ISO","ISO","ISO","ISO","ISO","ISO","ISO","ISO","ISO","ISO","ISO"],
        "metadata_focal_length" => ["Focal length","焦距","Distancia focal","फोकल लंबाई","البعد البؤري","Distância focal","ফোকাল দৈর্ঘ্য","Фокусное расстояние","焦点距離","Brennweite","Distance focale","Panjang fokus","فوکل لمبائی","Odak uzaklığı","초점 거리"],
        "metadata_created" => ["Created","创建时间","Creado","बनाया गया","تاريخ الإنشاء","Criado","তৈরির সময়","Создано","作成日時","Erstellt","Créé","Dibuat","تخلیق","Oluşturulma","생성 시간"],
        "metadata_date" => ["Date","日期","Fecha","तारीख","التاريخ","Data","তারিখ","Дата","日付","Datum","Date","Tanggal","تاریخ","Tarih","날짜"],
        "metadata_last_editor" => ["Last editor","最后编辑者","Último editor","अंतिम संपादक","آخر محرر","Último editor","শেষ সম্পাদক","Последний редактор","最終編集者","Letzte Bearbeitung durch","Dernier éditeur","Penyunting terakhir","آخری تدوین کار","Son düzenleyen","마지막 편집자"],
        "metadata_document_modified" => ["Document modified","文档修改时间","Documento modificado","दस्तावेज़ संशोधित","تعديل المستند","Documento modificado","নথি পরিবর্তিত","Документ изменён","文書更新日時","Dokument geändert","Document modifié","Dokumen diubah","دستاویز میں ترمیم","Belge değiştirilme","문서 수정 시간"],
        "metadata_creator" => ["Creator","创建者","Creador","निर्माता","المنشئ","Criador","স্রষ্টা","Создатель","作成者","Ersteller","Créateur","Pembuat","تخلیق کار","Oluşturan","생성자"],
        "metadata_producer" => ["Producer","生成器","Productor","निर्माता","المنتج","Produtor","প্রযোজক","Производитель","生成元","Produzent","Producteur","Produser","پروڈیوسر","Üretici","제작자"],
        "metadata_size" => ["Size","大小","Tamaño","आकार","الحجم","Tamanho","আকার","Размер","サイズ","Größe","Taille","Ukuran","سائز","Boyut","크기"],
        "metadata_modified" => ["File modified","文件修改时间","Archivo modificado","फ़ाइल संशोधित","تعديل الملف","Arquivo modificado","ফাইল পরিবর্তিত","Файл изменён","ファイル更新日時","Datei geändert","Fichier modifié","Berkas diubah","فائل میں ترمیم","Dosya değiştirilme","파일 수정 시간"],
        "metadata_location" => ["Location","位置","Ubicación","स्थान","الموقع","Localização","অবস্থান","Местоположение","位置","Standort","Lieu","Lokasi","مقام","Konum","위치"],
        "tab_general" => ["General", "常规", "General", "सामान्य", "عام", "Geral", "সাধারণ", "Общие", "一般", "Allgemein", "Général", "Umum", "عمومی", "Genel", "일반"],
        "tab_folders" => ["Folders", "文件夹", "Carpetas", "फ़ोल्डर", "المجلدات", "Pastas", "ফোল্ডার", "Папки", "フォルダー", "Ordner", "Dossiers", "Folder", "فولڈرز", "Klasörler", "폴더"],
        "tab_database" => ["Database", "数据库", "Base de datos", "डेटाबेस", "قاعدة البيانات", "Banco de dados", "ডেটাবেস", "База данных", "データベース", "Datenbank", "Base de données", "Basis data", "ڈیٹا بیس", "Veritabanı", "데이터베이스"],
        "tab_search_engine" => ["Search Engine", "搜索引擎", "Motor de búsqueda", "खोज इंजन", "محرك البحث", "Motor de busca", "সার্চ ইঞ্জিন", "Поисковый движок", "検索エンジン", "Suchmaschine", "Moteur de recherche", "Mesin pencari", "سرچ انجن", "Arama motoru", "검색 엔진"],
        "tab_indexing_status" => ["Indexing status", "索引状态", "Estado de indexación", "इंडेक्सिंग स्थिति", "حالة الفهرسة", "Estado da indexação", "ইনডেক্সিং অবস্থা", "Состояние индексации", "索引の状態", "Indizierungsstatus", "État de l’indexation", "Status pengindeksan", "انڈیکسنگ کی حالت", "Dizinleme durumu", "색인 상태"],
        "group_app_search" => ["APP & SEARCH", "应用与搜索", "APP Y BÚSQUEDA", "ऐप और खोज", "التطبيق والبحث", "APP E BUSCA", "অ্যাপ ও অনুসন্ধান", "ПРИЛОЖЕНИЕ И ПОИСК", "アプリと検索", "APP UND SUCHE", "APP ET RECHERCHE", "APLIKASI & PENCARIAN", "ایپ اور تلاش", "UYGULAMA VE ARAMA", "앱 및 검색"],
        "group_sources" => ["SEARCH SOURCES", "搜索来源", "FUENTES DE BÚSQUEDA", "खोज स्रोत", "مصادر البحث", "FONTES DE BUSCA", "অনুসন্ধানের উৎস", "ИСТОЧНИКИ ПОИСКА", "検索対象", "SUCHQUELLEN", "SOURCES DE RECHERCHE", "SUMBER PENCARIAN", "تلاش کے ذرائع", "ARAMA KAYNAKLARI", "검색 소스"],
        "group_index_diagnostics" => ["INDEX & DIAGNOSTICS", "索引与诊断", "ÍNDICE Y DIAGNÓSTICO", "इंडेक्स और निदान", "الفهرس والتشخيص", "ÍNDICE E DIAGNÓSTICO", "সূচি ও ডায়াগনস্টিকস", "ИНДЕКС И ДИАГНОСТИКА", "インデックスと診断", "INDEX UND DIAGNOSE", "INDEX ET DIAGNOSTIC", "INDEKS & DIAGNOSTIK", "انڈیکس اور تشخیص", "DİZİN VE TANI", "색인 및 진단"],
        "tab_history" => ["History", "历史", "Historial", "इतिहास", "السجل", "Histórico", "ইতিহাস", "История", "履歴", "Verlauf", "Historique", "Riwayat", "تاریخ", "Geçmiş", "기록"],
        "copy" => ["Copy", "复制", "Copiar", "कॉपी करें", "نسخ", "Copiar", "কপি", "Копировать", "コピー", "Kopieren", "Copier", "Salin", "کاپی", "Kopyala", "복사"],
        "copy_answer" => ["Copy answer", "复制回答", "Copiar respuesta", "उत्तर कॉपी करें", "نسخ الإجابة", "Copiar resposta", "উত্তর কপি করুন", "Копировать ответ", "回答をコピー", "Antwort kopieren", "Copier la réponse", "Salin jawaban", "جواب کاپی کریں", "Yanıtı kopyala", "답변 복사"],
        "copied" => ["Copied", "已复制", "Copiado", "कॉपी किया गया", "تم النسخ", "Copiado", "কপি হয়েছে", "Скопировано", "コピーしました", "Kopiert", "Copié", "Tersalin", "کاپی ہو گئی", "Kopyalandı", "복사됨"],
        "search" => [
            "Search files or type a command…",
            "搜索文件或输入命令…",
            "Buscar archivos o escribir un comando…",
            "फ़ाइलें खोजें या कमांड लिखें…",
            "ابحث في الملفات أو اكتب أمرًا…",
            "Buscar arquivos ou digitar um comando…",
            "ফাইল খুঁজুন বা কমান্ড লিখুন…",
            "Поиск файлов или ввод команды…",
            "ファイルを検索またはコマンドを入力…",
            "Dateien suchen oder Befehl eingeben…",
            "Rechercher des fichiers ou saisir une commande…",
            "Cari file atau ketik perintah…",
            "فائلیں تلاش کریں یا کمانڈ لکھیں…",
            "Dosya arayın veya komut yazın…",
            "파일을 검색하거나 명령 입력…",
        ],
        "help" => ["Help", "帮助", "Ayuda", "सहायता", "المساعدة", "Ajuda", "সাহায্য", "Помощь", "ヘルプ", "Hilfe", "Aide", "Bantuan", "مدد", "Yardım", "도움말"],
        "settings" => [
            "Settings",
            "设置",
            "Configuración",
            "सेटिंग्स",
            "الإعدادات",
            "Configurações",
            "সেটিংস",
            "Настройки",
            "設定",
            "Einstellungen",
            "Paramètres",
            "Pengaturan",
            "ترتیبات",
            "Ayarlar",
            "설정",
        ],
        "language" => [
            "Language",
            "语言",
            "Idioma",
            "भाषा",
            "اللغة",
            "Idioma",
            "ভাষা",
            "Язык",
            "言語",
            "Sprache",
            "Langue",
            "Bahasa",
            "زبان",
            "Dil",
            "언어",
        ],
        "restart" => [
            "Restart Snapx to apply the language.",
            "重新启动 Snapx 以应用语言。",
            "Reinicia Snapx para aplicar el idioma.",
            "भाषा लागू करने के लिए Snapx पुनः शुरू करें।",
            "أعد تشغيل Snapx لتطبيق اللغة.",
            "Reinicie o Snapx para aplicar o idioma.",
            "ভাষা প্রয়োগ করতে Snapx পুনরায় চালু করুন।",
            "Перезапустите Snapx, чтобы применить язык.",
            "言語を適用するには Snapx を再起動してください。",
            "Snapx neu starten, um die Sprache anzuwenden.",
            "Redémarrez Snapx pour appliquer la langue.",
            "Mulai ulang Snapx untuk menerapkan bahasa.",
            "زبان لاگو کرنے کے لیے Snapx دوبارہ شروع کریں۔",
            "Dili uygulamak için Snapx'u yeniden başlatın.",
            "언어를 적용하려면 Snapx를 다시 시작하세요.",
        ],
        "save" => [
            "Save",
            "保存",
            "Guardar",
            "सहेजें",
            "حفظ",
            "Salvar",
            "সংরক্ষণ",
            "Сохранить",
            "保存",
            "Speichern",
            "Enregistrer",
            "Simpan",
            "محفوظ کریں",
            "Kaydet",
            "저장",
        ],
        "all" => [
            "All",
            "全部",
            "Todo",
            "सभी",
            "الكل",
            "Tudo",
            "সব",
            "Все",
            "すべて",
            "Alle",
            "Tout",
            "Semua",
            "سب",
            "Tümü",
            "전체",
        ],
        "images" => [
            "Images",
            "图片",
            "Imágenes",
            "चित्र",
            "الصور",
            "Imagens",
            "ছবি",
            "Изображения",
            "画像",
            "Bilder",
            "Images",
            "Gambar",
            "تصاویر",
            "Görseller",
            "이미지",
        ],
        "docs" => [
            "Docs",
            "文档",
            "Documentos",
            "दस्तावेज़",
            "المستندات",
            "Documentos",
            "নথি",
            "Документы",
            "文書",
            "Dokumente",
            "Documents",
            "Dokumen",
            "دستاویزات",
            "Belgeler",
            "문서",
        ],
        "audio" => [
            "Audio",
            "音频",
            "Audio",
            "ऑडियो",
            "الصوت",
            "Áudio",
            "অডিও",
            "Аудио",
            "音声",
            "Audio",
            "Audio",
            "Audio",
            "آڈیو",
            "Ses",
            "오디오",
        ],
        "video" => [
            "Video",
            "视频",
            "Vídeo",
            "वीडियो",
            "الفيديو",
            "Vídeo",
            "ভিডিও",
            "Видео",
            "動画",
            "Video",
            "Vidéo",
            "Video",
            "ویڈیو",
            "Video",
            "동영상",
        ],
        "code" => [
            "Code",
            "代码",
            "Código",
            "कोड",
            "البرمجة",
            "Código",
            "কোড",
            "Код",
            "コード",
            "Code",
            "Code",
            "Kode",
            "کوڈ",
            "Kod",
            "코드",
        ],
        "clipboard" => [
            "Clipboard",
            "剪贴板",
            "Portapapeles",
            "क्लिपबोर्ड",
            "الحافظة",
            "Área de transferência",
            "ক্লিপবোর্ড",
            "Буфер обмена",
            "クリップボード",
            "Zwischenablage",
            "Presse-papiers",
            "Papan klip",
            "کلپ بورڈ",
            "Pano",
            "클립보드",
        ],
        "type" => [
            "Type to search",
            "输入以搜索",
            "Escribe para buscar",
            "खोजने के लिए लिखें",
            "اكتب للبحث",
            "Digite para pesquisar",
            "খুঁজতে লিখুন",
            "Введите запрос",
            "入力して検索",
            "Suchbegriff eingeben",
            "Saisir pour rechercher",
            "Ketik untuk mencari",
            "تلاش کے لیے لکھیں",
            "Aramak için yazın",
            "검색어 입력",
        ],
        "system" => [
            "System language",
            "系统语言",
            "Idioma del sistema",
            "सिस्टम भाषा",
            "لغة النظام",
            "Idioma do sistema",
            "সিস্টেমের ভাষা",
            "Язык системы",
            "システム言語",
            "Systemsprache",
            "Langue du système",
            "Bahasa sistem",
            "سسٹم کی زبان",
            "Sistem dili",
            "시스템 언어",
        ],
        "appearance" => [
            "Appearance",
            "外观",
            "Apariencia",
            "दिखावट",
            "المظهر",
            "Aparência",
            "চেহারা",
            "Внешний вид",
            "外観",
            "Erscheinungsbild",
            "Apparence",
            "Tampilan",
            "ظاہری شکل",
            "Görünüm",
            "모양",
        ],
        "accent" => [
            "Accent",
            "强调色",
            "Color de acento",
            "मुख्य रंग",
            "لون التمييز",
            "Cor de destaque",
            "প্রধান রং",
            "Акцентный цвет",
            "アクセント",
            "Akzentfarbe",
            "Couleur d’accent",
            "Warna aksen",
            "نمایاں رنگ",
            "Vurgu rengi",
            "강조 색상",
        ],
        "endpoint" => [
            "Endpoint",
            "端点",
            "Punto de acceso",
            "एंडपॉइंट",
            "نقطة الاتصال",
            "Endpoint",
            "এন্ডপয়েন্ট",
            "Адрес сервиса",
            "エンドポイント",
            "Endpunkt",
            "Point d’accès",
            "Titik akhir",
            "اینڈ پوائنٹ",
            "Uç nokta",
            "엔드포인트",
        ],
        "model" => [
            "Model",
            "模型",
            "Modelo",
            "मॉडल",
            "النموذج",
            "Modelo",
            "মডেল",
            "Модель",
            "モデル",
            "Modell",
            "Modèle",
            "Model",
            "ماڈل",
            "Model",
            "모델",
        ],
        "model_name" => [
            "Model name",
            "模型名称",
            "Nombre del modelo",
            "मॉडल का नाम",
            "اسم النموذج",
            "Nome do modelo",
            "মডেলের নাম",
            "Имя модели",
            "モデル名",
            "Modellname",
            "Nom du modèle",
            "Nama model",
            "ماڈل کا نام",
            "Model adı",
            "모델 이름",
        ],
        "folders" => [
            "Search folders and indexing…",
            "搜索文件夹和索引…",
            "Carpetas de búsqueda e indexación…",
            "खोज फ़ोल्डर और इंडेक्सिंग…",
            "مجلدات البحث والفهرسة…",
            "Pastas de busca e indexação…",
            "অনুসন্ধানের ফোল্ডার ও ইনডেক্সিং…",
            "Папки поиска и индексирование…",
            "検索フォルダーとインデックス…",
            "Suchordner und Indizierung…",
            "Dossiers de recherche et indexation…",
            "Folder pencarian dan pengindeksan…",
            "تلاش کے فولڈر اور انڈیکسنگ…",
            "Arama klasörleri ve dizinleme…",
            "검색 폴더 및 색인…",
        ],
        "clipboard_settings" => [
            "Clipboard settings…",
            "剪贴板设置…",
            "Configuración del portapapeles…",
            "क्लिपबोर्ड सेटिंग्स…",
            "إعدادات الحافظة…",
            "Configurações da área de transferência…",
            "ক্লিপবোর্ড সেটিংস…",
            "Настройки буфера обмена…",
            "クリップボードの設定…",
            "Zwischenablage-Einstellungen…",
            "Paramètres du presse-papiers…",
            "Pengaturan papan klip…",
            "کلپ بورڈ کی ترتیبات…",
            "Pano ayarları…",
            "클립보드 설정…",
        ],
        "dark" => [
            "Dark",
            "深色",
            "Oscuro",
            "गहरा",
            "داكن",
            "Escuro",
            "গাঢ়",
            "Тёмная",
            "ダーク",
            "Dunkel",
            "Sombre",
            "Gelap",
            "گہرا",
            "Koyu",
            "어둡게",
        ],
        "light" => [
            "Light",
            "浅色",
            "Claro",
            "हल्का",
            "فاتح",
            "Claro",
            "হালকা",
            "Светлая",
            "ライト",
            "Hell",
            "Clair",
            "Terang",
            "ہلکا",
            "Açık",
            "밝게",
        ],
        "theme_system" => [
            "System", "系统", "Sistema", "सिस्टम", "النظام", "Sistema", "সিস্টেম", "Системная",
            "システム", "System", "Système", "Sistem", "سسٹم", "Sistem", "시스템",
        ],
        "theme_omarchy" => [
            "Omarchy coloring", "Omarchy 配色", "Colores de Omarchy", "Omarchy के रंग", "ألوان Omarchy",
            "Cores do Omarchy", "Omarchy-এর রং", "Цвета Omarchy", "Omarchy の配色", "Omarchy-Farben",
            "Couleurs d’Omarchy", "Warna Omarchy", "Omarchy کے رنگ", "Omarchy renkleri", "Omarchy 색상",
        ],
        "theme_omarchy_accent" => [
            "From Omarchy theme", "来自 Omarchy 主题", "Del tema de Omarchy", "Omarchy थीम से", "من سمة Omarchy",
            "Do tema do Omarchy", "Omarchy থিম থেকে", "Из темы Omarchy", "Omarchy のテーマから", "Aus dem Omarchy-Design",
            "Du thème Omarchy", "Dari tema Omarchy", "Omarchy تھیم سے", "Omarchy temasından", "Omarchy 테마에서",
        ],
        "theme_omarchy_unavailable" => [
            "Omarchy colors are unavailable. Using System appearance.",
            "Omarchy 配色不可用，正在使用系统外观。",
            "Los colores de Omarchy no están disponibles. Se usa la apariencia del sistema.",
            "Omarchy के रंग उपलब्ध नहीं हैं। सिस्टम का रूप इस्तेमाल हो रहा है।",
            "ألوان Omarchy غير متاحة. يُستخدم مظهر النظام.",
            "As cores do Omarchy estão indisponíveis. Usando a aparência do sistema.",
            "Omarchy-এর রং পাওয়া যায়নি। সিস্টেমের চেহারা ব্যবহার করা হচ্ছে।",
            "Цвета Omarchy недоступны. Используется системное оформление.",
            "Omarchy の配色を使用できないため、システムの外観を使用します。",
            "Omarchy-Farben sind nicht verfügbar. Das Systemdesign wird verwendet.",
            "Les couleurs d’Omarchy sont indisponibles. L’apparence du système est utilisée.",
            "Warna Omarchy tidak tersedia. Tampilan sistem digunakan.",
            "Omarchy کے رنگ دستیاب نہیں ہیں۔ سسٹم کی ظاہری شکل استعمال ہو رہی ہے۔",
            "Omarchy renkleri kullanılamıyor. Sistem görünümü kullanılıyor.",
            "Omarchy 색상을 사용할 수 없어 시스템 모양을 사용합니다.",
        ],
        "tab_theme" => [
            "Theme & Look", "主题与外观", "Tema y apariencia", "थीम और दिखावट", "السمة والمظهر", "Tema e aparência",
            "থিম ও চেহারা", "Тема и оформление", "テーマと外観", "Design und Aussehen", "Thème et apparence",
            "Tema dan tampilan", "تھیم اور ظاہری شکل", "Tema ve görünüm", "테마 및 모양",
        ],
        "theme_transparency" => [
            "Transparency", "透明度", "Transparencia", "पारदर्शिता", "الشفافية", "Transparência", "স্বচ্ছতা",
            "Прозрачность", "透明度", "Transparenz", "Transparence", "Transparansi", "شفافیت", "Saydamlık", "투명도",
        ],
        "theme_glass_strength" => [
            "Glass effect", "玻璃效果", "Efecto cristal", "ग्लास प्रभाव", "تأثير الزجاج", "Efeito de vidro", "গ্লাস প্রভাব",
            "Эффект стекла", "ガラス効果", "Glaseffekt", "Effet de verre", "Efek kaca", "شیشے کا اثر", "Cam efekti", "유리 효과",
        ],
        "theme_glass_off" => [
            "Off", "关闭", "Desactivado", "बंद", "إيقاف", "Desligado", "বন্ধ", "Выкл.", "オフ", "Aus", "Désactivé", "Mati", "بند", "Kapalı", "꺼짐",
        ],
        "theme_blur_unavailable" => [
            "Desktop blur is off. Glass remains opaque; transparency is unavailable.",
            "桌面模糊已关闭。玻璃保持不透明；透明度不可用。",
            "El desenfoque del escritorio está desactivado. El cristal permanece opaco y la transparencia no está disponible.",
            "डेस्कटॉप ब्लर बंद है। काँच अपारदर्शी रहेगा; पारदर्शिता उपलब्ध नहीं है।",
            "تمويه سطح المكتب متوقف. يبقى الزجاج معتمًا والشفافية غير متاحة.",
            "O desfoque da área de trabalho está desativado. O vidro permanece opaco e a transparência não está disponível.",
            "ডেস্কটপ ব্লার বন্ধ। কাচ অস্বচ্ছ থাকবে; স্বচ্ছতা উপলব্ধ নয়।",
            "Размытие рабочего стола отключено. Стекло непрозрачно; прозрачность недоступна.",
            "デスクトップのぼかしは無効です。ガラスは不透明になり、透明度は使用できません。",
            "Die Desktop-Unschärfe ist aus. Das Glas bleibt undurchsichtig; Transparenz ist nicht verfügbar.",
            "Le flou du bureau est désactivé. Le verre reste opaque et la transparence est indisponible.",
            "Efek buram desktop nonaktif. Kaca tetap buram; transparansi tidak tersedia.",
            "ڈیسک ٹاپ کا دھندلا پن بند ہے۔ شیشہ مبہم رہے گا؛ شفافیت دستیاب نہیں ہے۔",
            "Masaüstü bulanıklığı kapalı. Cam opak kalır; saydamlık kullanılamaz.",
            "데스크톱 흐림이 꺼져 있습니다. 유리는 불투명하게 유지되며 투명도를 사용할 수 없습니다.",
        ],
        "theme_omarchy_blur_fallback" => [
            "Desktop blur is off. Transparency is unavailable with Omarchy coloring.",
            "桌面模糊已关闭。Omarchy 配色下无法使用透明度。",
            "El desenfoque del escritorio está desactivado. La transparencia no está disponible con los colores de Omarchy.",
            "डेस्कटॉप ब्लर बंद है। Omarchy रंगों के साथ पारदर्शिता उपलब्ध नहीं है।",
            "تمويه سطح المكتب متوقف. الشفافية غير متاحة مع ألوان Omarchy.",
            "O desfoque da área de trabalho está desativado. A transparência não está disponível com as cores do Omarchy.",
            "ডেস্কটপ ব্লার বন্ধ। Omarchy রঙের সঙ্গে স্বচ্ছতা উপলব্ধ নয়।",
            "Размытие рабочего стола отключено. Прозрачность недоступна с цветами Omarchy.",
            "デスクトップのぼかしは無効です。Omarchy の配色では透明度を使用できません。",
            "Die Desktop-Unschärfe ist aus. Transparenz ist mit Omarchy-Farben nicht verfügbar.",
            "Le flou du bureau est désactivé. La transparence n’est pas disponible avec les couleurs Omarchy.",
            "Efek buram desktop nonaktif. Transparansi tidak tersedia dengan warna Omarchy.",
            "ڈیسک ٹاپ کا دھندلا پن بند ہے۔ Omarchy کے رنگوں کے ساتھ شفافیت دستیاب نہیں ہے۔",
            "Masaüstü bulanıklığı kapalı. Omarchy renkleriyle saydamlık kullanılamıyor.",
            "데스크톱 흐림이 꺼져 있습니다. Omarchy 색상에서는 투명도를 사용할 수 없습니다.",
        ],
        "theme_tint_fallback" => [
            "Desktop blur is off. This slider adjusts glass tint.",
            "桌面模糊已关闭。此滑块可调整玻璃色调。",
            "El desenfoque del escritorio está desactivado. El control ajusta el tinte del cristal.",
            "डेस्कटॉप ब्लर बंद है। यह स्लाइडर काँच का रंग बदलता है।",
            "تمويه سطح المكتب متوقف. يضبط شريط التمرير درجة لون الزجاج.",
            "O desfoque da área de trabalho está desativado. O controle ajusta a tonalidade do vidro.",
            "ডেস্কটপ ব্লার বন্ধ। এই স্লাইডার কাচের আভা বদলায়।",
            "Размытие рабочего стола отключено. Ползунок меняет оттенок стекла.",
            "デスクトップのぼかしは無効です。このスライダーはガラスの色合いを調整します。",
            "Die Desktop-Unschärfe ist aus. Der Regler passt die Glastönung an.",
            "Le flou du bureau est désactivé. Ce curseur ajuste la teinte du verre.",
            "Efek buram desktop nonaktif. Penggeser ini mengatur rona kaca.",
            "ڈیسک ٹاپ کا دھندلا پن بند ہے۔ یہ سلائیڈر شیشے کی رنگت بدلتا ہے۔",
            "Masaüstü bulanıklığı kapalı. Bu kaydırıcı camın renk tonunu ayarlar.",
            "데스크톱 흐림 효과가 꺼져 있습니다. 이 슬라이더는 유리 색조를 조절합니다.",
        ],
        "theme_custom_accent" => [
            "Custom accent", "自定义强调色", "Color de acento personalizado", "कस्टम ऐक्सेंट रंग", "لون تمييز مخصص",
            "Cor de destaque personalizada", "নিজস্ব অ্যাকসেন্ট রং", "Свой акцентный цвет", "カスタムアクセントカラー",
            "Eigene Akzentfarbe", "Couleur d’accentuation personnalisée", "Warna aksen khusus", "حسبِ پسند نمایاں رنگ",
            "Özel vurgu rengi", "사용자 지정 강조 색상",
        ],
        "add_buffer" => [
            "Add to buffer",
            "加入缓冲区",
            "Añadir al búfer",
            "बफ़र में जोड़ें",
            "إضافة إلى المخزن",
            "Adicionar ao buffer",
            "বাফারে যোগ করুন",
            "Добавить в буфер",
            "バッファーに追加",
            "Zum Puffer hinzufügen",
            "Ajouter au tampon",
            "Tambahkan ke penyangga",
            "بفر میں شامل کریں",
            "Tampona ekle",
            "버퍼에 추가",
        ],
        "remove_buffer" => [
            "Remove from buffer",
            "从缓冲区移除",
            "Quitar del búfer",
            "बफ़र से हटाएँ",
            "إزالة من المخزن",
            "Remover do buffer",
            "বাফার থেকে সরান",
            "Удалить из буфера",
            "バッファーから削除",
            "Aus Puffer entfernen",
            "Retirer du tampon",
            "Hapus dari penyangga",
            "بفر سے ہٹائیں",
            "Tampondan kaldır",
            "버퍼에서 제거",
        ],
        "review_buffer" => [
            "Review file buffer",
            "查看文件缓冲区",
            "Revisar búfer de archivos",
            "फ़ाइल बफ़र देखें",
            "مراجعة مخزن الملفات",
            "Revisar buffer de arquivos",
            "ফাইল বাফার দেখুন",
            "Просмотреть буфер файлов",
            "ファイルバッファーを確認",
            "Dateipuffer prüfen",
            "Voir le tampon de fichiers",
            "Tinjau penyangga file",
            "فائل بفر دیکھیں",
            "Dosya tamponunu incele",
            "파일 버퍼 검토",
        ],
        "show_folder" => [
            "Show in Folder",
            "在文件夹中显示",
            "Mostrar en carpeta",
            "फ़ोल्डर में दिखाएँ",
            "إظهار في المجلد",
            "Mostrar na pasta",
            "ফোল্ডারে দেখান",
            "Показать в папке",
            "フォルダーに表示",
            "Im Ordner anzeigen",
            "Afficher dans le dossier",
            "Tampilkan di folder",
            "فولڈر میں دکھائیں",
            "Klasörde göster",
            "폴더에서 보기",
        ],
        "no_matches" => [
            "No matches",
            "没有匹配项",
            "Sin coincidencias",
            "कोई मेल नहीं",
            "لا توجد نتائج مطابقة",
            "Nenhuma correspondência",
            "কোনো মিল নেই",
            "Совпадений нет",
            "一致なし",
            "Keine Treffer",
            "Aucun résultat",
            "Tidak ada kecocokan",
            "کوئی مماثلت نہیں",
            "Eşleşme yok",
            "일치하는 항목 없음",
        ],
        "searching" => [
            "Searching…",
            "正在搜索…",
            "Buscando…",
            "खोज रहे हैं…",
            "جارٍ البحث…",
            "Pesquisando…",
            "খোঁজা হচ্ছে…",
            "Поиск…",
            "検索中…",
            "Suche läuft…",
            "Recherche…",
            "Mencari…",
            "تلاش جاری ہے…",
            "Aranıyor…",
            "검색 중…",
        ],
        "no_results" => [
            "No results",
            "没有结果",
            "Sin resultados",
            "कोई परिणाम नहीं",
            "لا توجد نتائج",
            "Nenhum resultado",
            "কোনো ফলাফল নেই",
            "Нет результатов",
            "結果なし",
            "Keine Ergebnisse",
            "Aucun résultat",
            "Tidak ada hasil",
            "کوئی نتائج نہیں",
            "Sonuç yok",
            "결과 없음",
        ],
        "answer" => [
            "Answer",
            "回答",
            "Respuesta",
            "उत्तर",
            "الإجابة",
            "Resposta",
            "উত্তর",
            "Ответ",
            "回答",
            "Antwort",
            "Réponse",
            "Jawaban",
            "جواب",
            "Yanıt",
            "답변",
        ],
        "sources" => [
            "Sources",
            "来源",
            "Fuentes",
            "स्रोत",
            "المصادر",
            "Fontes",
            "উৎস",
            "Источники",
            "出典",
            "Quellen",
            "Sources",
            "Sumber",
            "ذرائع",
            "Kaynaklar",
            "출처",
        ],
        "close" => [
            "Close",
            "关闭",
            "Cerrar",
            "बंद करें",
            "إغلاق",
            "Fechar",
            "বন্ধ করুন",
            "Закрыть",
            "閉じる",
            "Schließen",
            "Fermer",
            "Tutup",
            "بند کریں",
            "Kapat",
            "닫기",
        ],
        "open" => [
            "Open",
            "打开",
            "Abrir",
            "खोलें",
            "فتح",
            "Abrir",
            "খুলুন",
            "Открыть",
            "開く",
            "Öffnen",
            "Ouvrir",
            "Buka",
            "کھولیں",
            "Aç",
            "열기",
        ],
        "actions" => [
            "Actions",
            "操作",
            "Acciones",
            "कार्रवाइयाँ",
            "الإجراءات",
            "Ações",
            "ক্রিয়া",
            "Действия",
            "操作",
            "Aktionen",
            "Actions",
            "Tindakan",
            "اقدامات",
            "İşlemler",
            "작업",
        ],
        "play" => [
            "Play preview",
            "播放预览",
            "Reproducir vista previa",
            "पूर्वावलोकन चलाएँ",
            "تشغيل المعاينة",
            "Reproduzir prévia",
            "প্রিভিউ চালান",
            "Воспроизвести предпросмотр",
            "プレビューを再生",
            "Vorschau abspielen",
            "Lire l’aperçu",
            "Putar pratinjau",
            "پیش نظارہ چلائیں",
            "Önizlemeyi oynat",
            "미리보기 재생",
        ],
        "copy_path" => [
            "Copy Path",
            "复制路径",
            "Copiar ruta",
            "पथ कॉपी करें",
            "نسخ المسار",
            "Copiar caminho",
            "পথ কপি করুন",
            "Копировать путь",
            "パスをコピー",
            "Pfad kopieren",
            "Copier le chemin",
            "Salin jalur",
            "راستہ کاپی کریں",
            "Yolu kopyala",
            "경로 복사",
        ],
        "copy_name" => [
            "Copy Filename",
            "复制文件名",
            "Copiar nombre de archivo",
            "फ़ाइल नाम कॉपी करें",
            "نسخ اسم الملف",
            "Copiar nome do arquivo",
            "ফাইলের নাম কপি করুন",
            "Копировать имя файла",
            "ファイル名をコピー",
            "Dateiname kopieren",
            "Copier le nom du fichier",
            "Salin nama file",
            "فائل کا نام کاپی کریں",
            "Dosya adını kopyala",
            "파일 이름 복사",
        ],
        "copy_uri" => [
            "Copy File URI",
            "复制文件 URI",
            "Copiar URI del archivo",
            "फ़ाइल URI कॉपी करें",
            "نسخ عنوان الملف URI",
            "Copiar URI do arquivo",
            "ফাইল URI কপি করুন",
            "Копировать URI файла",
            "ファイル URI をコピー",
            "Datei-URI kopieren",
            "Copier l’URI du fichier",
            "Salin URI file",
            "فائل URI کاپی کریں",
            "Dosya URI adresini kopyala",
            "파일 URI 복사",
        ],
        "amber" => [
            "Amber",
            "琥珀色",
            "Ámbar",
            "अंबर",
            "كهرماني",
            "Âmbar",
            "অ্যাম্বার",
            "Янтарный",
            "琥珀色",
            "Bernstein",
            "Ambre",
            "Amber",
            "عنبر",
            "Kehribar",
            "호박색",
        ],
        "blue" => [
            "Blue",
            "蓝色",
            "Azul",
            "नीला",
            "أزرق",
            "Azul",
            "নীল",
            "Синий",
            "青",
            "Blau",
            "Bleu",
            "Biru",
            "نیلا",
            "Mavi",
            "파랑",
        ],
        "green" => [
            "Green",
            "绿色",
            "Verde",
            "हरा",
            "أخضر",
            "Verde",
            "সবুজ",
            "Зелёный",
            "緑",
            "Grün",
            "Vert",
            "Hijau",
            "سبز",
            "Yeşil",
            "초록",
        ],
        "purple" => [
            "Purple",
            "紫色",
            "Morado",
            "बैंगनी",
            "بنفسجي",
            "Roxo",
            "বেগুনি",
            "Фиолетовый",
            "紫",
            "Lila",
            "Violet",
            "Ungu",
            "جامنی",
            "Mor",
            "보라",
        ],
        "black" => [
            "Black", "黑色", "Negro", "काला", "أسود", "Preto", "কালো", "Чёрный",
            "黒", "Schwarz", "Noir", "Hitam", "سیاہ", "Siyah", "검정",
        ],
        "custom" => [
            "Custom",
            "自定义",
            "Personalizado",
            "कस्टम",
            "مخصص",
            "Personalizado",
            "কাস্টম",
            "Другой",
            "カスタム",
            "Benutzerdefiniert",
            "Personnalisé",
            "Kustom",
            "حسب ضرورت",
            "Özel",
            "사용자 지정",
        ],
        "endpoint_note" => [
            "Queries and matching excerpts are sent to this local endpoint.",
            "查询和匹配的摘录会发送到此本地端点。",
            "Las consultas y los fragmentos coincidentes se envían a este punto local.",
            "प्रश्न और मिलते अंश इस स्थानीय एंडपॉइंट पर भेजे जाते हैं।",
            "تُرسل الاستعلامات والمقتطفات المطابقة إلى نقطة الاتصال المحلية هذه.",
            "Consultas e trechos correspondentes são enviados a este endpoint local.",
            "অনুসন্ধান ও মিলে যাওয়া অংশ এই স্থানীয় এন্ডপয়েন্টে পাঠানো হয়।",
            "Запросы и найденные фрагменты отправляются на этот локальный адрес.",
            "クエリと一致した抜粋はこのローカルエンドポイントに送信されます。",
            "Suchanfragen und passende Auszüge werden an diesen lokalen Endpunkt gesendet.",
            "Les requêtes et extraits correspondants sont envoyés à ce point local.",
            "Kueri dan kutipan yang cocok dikirim ke titik akhir lokal ini.",
            "سوالات اور مماثل اقتباسات اس مقامی اینڈ پوائنٹ پر بھیجے جاتے ہیں۔",
            "Sorgular ve eşleşen alıntılar bu yerel uç noktaya gönderilir.",
            "검색어와 일치하는 발췌문이 이 로컬 엔드포인트로 전송됩니다.",
        ],
        "custom_hint" => [
            "Custom accent (#RRGGBB); foreground colors adjust for contrast.",
            "自定义强调色（#RRGGBB）；前景色会调整以保持对比度。",
            "Color personalizado (#RRGGBB); el texto se ajusta para mantener el contraste.",
            "कस्टम रंग (#RRGGBB); कंट्रास्ट के लिए अग्रभूमि रंग बदलते हैं।",
            "لون تمييز مخصص (#RRGGBB)؛ تُضبط ألوان المقدمة للتباين.",
            "Cor personalizada (#RRGGBB); as cores de primeiro plano se ajustam ao contraste.",
            "কাস্টম রং (#RRGGBB); বৈসাদৃশ্যের জন্য সামনের রং বদলায়।",
            "Свой цвет (#RRGGBB); цвет текста подстраивается для контраста.",
            "カスタム色（#RRGGBB）。前景色はコントラストに合わせて調整されます。",
            "Eigene Akzentfarbe (#RRGGBB); Vordergrundfarben werden für den Kontrast angepasst.",
            "Couleur personnalisée (#RRGGBB) ; le premier plan est ajusté pour le contraste.",
            "Warna kustom (#RRGGBB); warna latar depan disesuaikan untuk kontras.",
            "حسب ضرورت رنگ (#RRGGBB)؛ نمایاں رنگ تضاد کے لیے بدلتے ہیں۔",
            "Özel vurgu (#RRGGBB); ön plan renkleri kontrasta göre ayarlanır.",
            "사용자 지정 강조색 (#RRGGBB); 대비에 맞춰 전경색이 조정됩니다.",
        ],
        _ => return "",
    };
    row[current()]
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn locale_parsing_and_fallback() {
        assert_eq!(index(Some("ar_EG.UTF-8")), 4);
        assert_eq!(index(Some("zh-CN")), 1);
        assert_eq!(index(Some("unknown")), 0);
    }
    #[test]
    fn system_selection_follows_locale() {
        assert_eq!(selection(None), 0);
        assert_eq!(selection(Some("system")), 0);
        assert_eq!(selection(Some("ar")), 5);
        assert_eq!(resolve_index(Some("system"), 4), 4);
        assert_eq!(resolve_index(Some("en"), 4), 0);
        assert_eq!(resolve_index(None, 4), 4);
        assert_eq!(resolve_index(Some(""), 4), 4);
    }
    #[test]
    fn first_supported_system_preference_wins() {
        assert_eq!(preferred_index(&["C.UTF-8".into(), "xx".into(), "ar-EG".into(), "en".into()]), 4);
        assert_eq!(preferred_index(&["fr-CA".into(), "ar".into()]), 10);
        assert_eq!(preferred_index(&[]), 0);
        assert_eq!(resolve_index(Some("ar"), 10), 4);
    }
    #[test]
    fn languages_are_unique() {
        for (i, (code, _)) in LANGUAGES.iter().enumerate() {
            assert_eq!(index(Some(code)), i);
        }
    }
}
