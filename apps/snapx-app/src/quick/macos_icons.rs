//! Native bundle icons as PNGs, shared by CLI, IPC and GTK. Discovery calls this on its workers;
//! neither search matching nor row rendering needs to contact AppKit or decode ICNS/asset catalogs.
use std::{
    ffi::CString,
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::{Path, PathBuf},
    sync::Mutex,
};

use sha2::{Digest, Sha256};

// App and settings discovery have separate workers. Serialize native drawing and bundle access.
static RENDER: Mutex<()> = Mutex::new(());
// Keep enough source pixels for the 256-point preview on Retina displays.
const SIZE: u32 = 1024;

unsafe extern "C" {
    fn snapx_macos_bundle_icon(
        bundle: *const libc::c_char,
        output: *const libc::c_char,
        size: u32,
    ) -> bool;
}

pub(super) fn bundle_icon(bundle: &Path, info: &plist::Dictionary, fallback: &str) -> String {
    cached_icon(bundle, info, &crate::paths::cache().join("macos-icons-v3"))
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_else(|| fallback.to_string())
}

fn cached_icon(bundle: &Path, info: &plist::Dictionary, cache: &Path) -> Option<PathBuf> {
    let key = fingerprint(bundle, info)?;
    let output = cache.join(format!("{key}.png"));
    let valid = || {
        image::ImageReader::open(&output)
            .ok()?
            .into_dimensions()
            .ok()
            .filter(|size| *size == (SIZE, SIZE))
    };
    if valid().is_some() {
        return Some(output);
    }
    let _guard = RENDER.lock().unwrap_or_else(|error| error.into_inner());
    if valid().is_some() {
        return Some(output);
    }
    std::fs::create_dir_all(cache).ok()?;
    let source = CString::new(bundle.as_os_str().as_bytes()).ok()?;
    let destination = CString::new(output.as_os_str().as_bytes()).ok()?;
    // Both C strings outlive the call. The bridge owns its autorelease pool and writes atomically.
    if unsafe { snapx_macos_bundle_icon(source.as_ptr(), destination.as_ptr(), SIZE) } {
        Some(output)
    } else {
        None // Do not cache failures: a later discovery can retry.
    }
}

fn fingerprint(bundle: &Path, info: &plist::Dictionary) -> Option<String> {
    let resources = bundle.join("Contents/Resources");
    let mut sources = vec![
        bundle.to_path_buf(),
        bundle.join("Contents/Info.plist"),
        resources.clone(),
        resources.join("Assets.car"),
    ];
    let settings = info
        .get("EXAppExtensionAttributes")
        .and_then(plist::Value::as_dictionary)
        .and_then(|attributes| attributes.get("SettingsExtensionAttributes"))
        .and_then(plist::Value::as_dictionary);
    for name in [
        info.get("CFBundleIconFile"),
        info.get("CFBundleIconName"),
        settings.and_then(|settings| settings.get("IconName")),
    ]
    .into_iter()
    .flatten()
    .filter_map(plist::Value::as_string)
    {
        sources.push(resources.join(name));
        for extension in ["icns", "png", "tiff", "pdf"] {
            sources.push(resources.join(format!("{name}.{extension}")));
        }
    }
    std::fs::metadata(&sources[1]).ok()?;
    let mut hash = Sha256::new();
    for source in sources {
        let bytes = source.as_os_str().as_bytes();
        hash.update((bytes.len() as u64).to_le_bytes());
        hash.update(bytes);
        if let Ok(meta) = std::fs::metadata(source) {
            hash.update([1]);
            for number in [
                meta.dev(),
                meta.ino(),
                meta.len(),
                meta.mtime() as u64,
                meta.mtime_nsec() as u64,
                meta.ctime() as u64,
                meta.ctime_nsec() as u64,
            ] {
                hash.update(number.to_le_bytes());
            }
        } else {
            hash.update([0]);
        }
    }
    Some(format!("{:x}", hash.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_bundle_icons_are_decodable_cached_and_refresh_when_the_resource_changes() {
        let root = tempfile::tempdir().unwrap();
        let bundle = super::super::apps_macos::test_bundle(
            root.path(),
            "Icon test العربية",
            "com.example.IconTest",
            "Test",
            false,
            "APPL",
        );
        let resources = bundle.join("Contents/Resources");
        std::fs::create_dir(&resources).unwrap();
        let mut info = plist::Value::from_file(bundle.join("Contents/Info.plist"))
            .unwrap()
            .into_dictionary()
            .unwrap();
        info.insert("CFBundleIconFile".into(), "TestIcon.png".into());
        plist::Value::Dictionary(info.clone())
            .to_file_xml(bundle.join("Contents/Info.plist"))
            .unwrap();
        let source = resources.join("TestIcon.png");
        image::RgbaImage::from_pixel(48, 48, image::Rgba([240, 10, 30, 255]))
            .save(&source)
            .unwrap();
        let cache = root.path().join("cache");
        // Exercise the same background-thread path as application discovery.
        let bundle_copy = bundle.clone();
        let info_copy = info.clone();
        let cache_copy = cache.clone();
        let first = std::thread::spawn(move || cached_icon(&bundle_copy, &info_copy, &cache_copy))
            .join()
            .unwrap()
            .unwrap();
        let image = image::open(&first).unwrap().to_rgba8();
        assert_eq!(image.dimensions(), (SIZE, SIZE));
        assert_eq!(image.get_pixel(128, 128).0, [240, 10, 30, 255]);
        let modified = std::fs::metadata(&first).unwrap().modified().unwrap();
        assert_eq!(cached_icon(&bundle, &info, &cache), Some(first.clone()));
        assert_eq!(
            std::fs::metadata(&first).unwrap().modified().unwrap(),
            modified
        );

        // A readable thumbnail still lacks the pixels needed by the Retina preview.
        image::RgbaImage::new(256, 256).save(&first).unwrap();
        assert_eq!(cached_icon(&bundle, &info, &cache), Some(first.clone()));
        assert_eq!(image::image_dimensions(&first).unwrap(), (SIZE, SIZE));

        image::RgbaImage::from_pixel(60, 60, image::Rgba([10, 200, 30, 255]))
            .save(&source)
            .unwrap();
        let second = cached_icon(&bundle, &info, &cache).unwrap();
        assert_ne!(second, first);
        assert_eq!(
            image::open(&second)
                .unwrap()
                .to_rgba8()
                .get_pixel(128, 128)
                .0,
            [10, 200, 30, 255]
        );
        // A truncated cache entry is regenerated; cache IO failure leaves the caller's fallback.
        std::fs::write(&second, b"broken").unwrap();
        assert_eq!(cached_icon(&bundle, &info, &cache), Some(second.clone()));
        assert!(image::open(second).is_ok());
        let blocked = root.path().join("file");
        std::fs::write(&blocked, b"not a directory").unwrap();
        assert!(cached_icon(&bundle, &info, &blocked).is_none());
        image::RgbaImage::new(48, 48).save(&source).unwrap();
        assert!(
            cached_icon(&bundle, &info, &cache).is_none(),
            "an invisible icon must use the symbolic fallback"
        );
        assert_eq!(
            bundle_icon(&root.path().join("missing.app"), &info, "fallback"),
            "fallback"
        );
    }

    #[test]
    fn named_icon_precedes_the_legacy_file_and_loose_resources_still_refresh() {
        let root = tempfile::tempdir().unwrap();
        let bundle = super::super::apps_macos::test_bundle(
            root.path(),
            "Named icon",
            "com.example.NamedIcon",
            "Test",
            false,
            "APPL",
        );
        let resources = bundle.join("Contents/Resources");
        std::fs::create_dir(&resources).unwrap();
        let mut info = plist::Value::from_file(bundle.join("Contents/Info.plist"))
            .unwrap()
            .into_dictionary()
            .unwrap();
        info.insert("CFBundleIconFile".into(), "Legacy.png".into());
        info.insert("CFBundleIconName".into(), "Current.png".into());
        plist::Value::Dictionary(info.clone())
            .to_file_xml(bundle.join("Contents/Info.plist"))
            .unwrap();
        image::RgbaImage::from_pixel(48, 48, image::Rgba([240, 10, 30, 255]))
            .save(resources.join("Legacy.png"))
            .unwrap();
        let cache = root.path().join("cache");
        for color in [[10, 200, 30, 255], [10, 30, 200, 255]] {
            image::RgbaImage::from_pixel(1024, 1024, image::Rgba(color))
                .save(resources.join("Current.png"))
                .unwrap();
            let output = cached_icon(&bundle, &info, &cache).unwrap();
            assert_eq!(
                image::open(output)
                    .unwrap()
                    .to_rgba8()
                    .get_pixel(512, 512)
                    .0,
                color
            );
        }
    }

    #[test]
    fn high_resolution_icns_preserves_detail_instead_of_upscaling_a_thumbnail() {
        let root = tempfile::tempdir().unwrap();
        let bundle = super::super::apps_macos::test_bundle(
            root.path(),
            "Retina icon",
            "com.example.RetinaIcon",
            "Test",
            false,
            "APPL",
        );
        let resources = bundle.join("Contents/Resources");
        std::fs::create_dir(&resources).unwrap();
        let mut info = plist::Value::from_file(bundle.join("Contents/Info.plist"))
            .unwrap()
            .into_dictionary()
            .unwrap();
        info.insert("CFBundleIconFile".into(), "Retina.icns".into());
        plist::Value::Dictionary(info.clone())
            .to_file_xml(bundle.join("Contents/Info.plist"))
            .unwrap();

        let detailed = image::RgbaImage::from_fn(1024, 1024, |x, _| {
            let value = if x % 8 < 4 { 0 } else { 255 };
            image::Rgba([value, value, value, 255])
        });
        let mut png = std::io::Cursor::new(Vec::new());
        detailed
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let png = png.into_inner();
        let mut icns = b"icns".to_vec();
        icns.extend_from_slice(&((16 + png.len()) as u32).to_be_bytes());
        icns.extend_from_slice(b"ic10"); // 512 points at 2x: 1024 source pixels.
        icns.extend_from_slice(&((8 + png.len()) as u32).to_be_bytes());
        icns.extend_from_slice(&png);
        std::fs::write(resources.join("Retina.icns"), icns).unwrap();

        let output = cached_icon(&bundle, &info, &root.path().join("cache")).unwrap();
        let rendered = image::open(output).unwrap().to_rgba8();
        assert_eq!(rendered.dimensions(), (1024, 1024));
        for x in 500..524 {
            assert_eq!(
                rendered.get_pixel(x, 512),
                detailed.get_pixel(x, 512),
                "fine source detail must survive native rendering at pixel {x}"
            );
        }
    }

    #[test]
    fn settings_graphic_icons_render_without_an_icon_file() {
        let root = tempfile::tempdir().unwrap();
        let bundle = root.path().join("WiFi.appex");
        std::fs::create_dir_all(bundle.join("Contents")).unwrap();
        let info: plist::Dictionary = plist::from_bytes(br#"<?xml version="1.0"?><plist version="1.0"><dict>
            <key>CFBundleIdentifier</key><string>com.example.WiFi</string>
            <key>CFBundleIcons</key><dict><key>ISGraphicIconConfiguration</key><dict>
              <key>ISSymbolName</key><string>wifi</string><key>ISEnclosureColor</key><string>blue</string>
              <key>ISSymbolColor</key><string>white</string>
            </dict></dict></dict></plist>"#).unwrap();
        plist::Value::Dictionary(info.clone())
            .to_file_xml(bundle.join("Contents/Info.plist"))
            .unwrap();
        let icon = cached_icon(&bundle, &info, &root.path().join("cache")).unwrap();
        let image = image::open(icon).unwrap().to_rgba8();
        assert_eq!(image.dimensions(), (SIZE, SIZE));
        assert!(
            image
                .pixels()
                .any(|pixel| pixel[2] > pixel[0] && pixel[3] > 0),
            "blue tile"
        );
        assert!(
            image
                .pixels()
                .any(|pixel| pixel[0] > 240 && pixel[1] > 240 && pixel[2] > 240 && pixel[3] > 0),
            "white Wi-Fi symbol"
        );
    }

    #[test]
    fn settings_graphic_icon_takes_precedence_over_a_legacy_resource() {
        let root = tempfile::tempdir().unwrap();
        let bundle = root.path().join("Network.appex");
        let resources = bundle.join("Contents/Resources");
        std::fs::create_dir_all(&resources).unwrap();
        let info_file = bundle.join("Contents/Info.plist");
        plist::to_file_xml(&info_file, &serde_json::json!({
            "CFBundleIdentifier": "com.example.Network",
            "EXAppExtensionAttributes": {"SettingsExtensionAttributes": {"IconName": "legacy.png"}},
            "CFBundleIcons": {"ISGraphicIconConfiguration": {
                "ISSymbolName": "network", "ISEnclosureColor": "Blue", "ISSymbolColor": "White"
            }}
        })).unwrap();
        let info = plist::Value::from_file(&info_file)
            .unwrap()
            .into_dictionary()
            .unwrap();
        let cache = root.path().join("cache");
        let expected = image::open(cached_icon(&bundle, &info, &cache).unwrap())
            .unwrap()
            .to_rgba8();
        // Network ships an older icon in addition to its current graphic configuration.
        image::RgbaImage::from_pixel(48, 48, image::Rgba([240, 10, 30, 255]))
            .save(resources.join("legacy.png"))
            .unwrap();
        let actual = image::open(cached_icon(&bundle, &info, &cache).unwrap())
            .unwrap()
            .to_rgba8();
        assert_eq!(
            actual, expected,
            "adding a legacy resource must not replace the sidebar graphic"
        );
        assert!(actual
            .pixels()
            .any(|pixel| pixel[2] > pixel[0] && pixel[3] > 0));
    }
}
