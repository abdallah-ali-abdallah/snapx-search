#!/bin/bash
# Decode and play with the relocated app, Finder PATH and an empty private cache.
set -euo pipefail
if [[ -z ${SNAPX_APP:-} ]]; then echo 'SKIP: preview runtime (set SNAPX_APP)'; exit 0; fi
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../../../.." && pwd)
work=$(mktemp -d "${TMPDIR:-/tmp}/snapx-preview-qa.XXXXXX")
trap 'if [[ ${SNAPX_PREVIEW_QA_KEEP:-0} == 1 ]]; then echo "Preview QA artifacts: $work"; else rm -rf "$work"; fi' EXIT
app=$work/Relocated\ العربية.app
ditto "$SNAPX_APP" "$app"
bin=$app/Contents/MacOS
resources=$app/Contents/Resources
mkdir -p "$work/home" "$work/cache"
run() {
  env -i HOME="$work/home" TMPDIR="$work" PATH=/usr/bin:/bin:/usr/sbin:/sbin \
    GSETTINGS_SCHEMA_DIR="$resources/share/glib-2.0/schemas" \
    XDG_DATA_DIRS="$resources/share" FONTCONFIG_PATH="$resources/etc/fonts" \
    GDK_PIXBUF_MODULE_FILE="$resources/lib/gdk-pixbuf-2.0/2.10.0/loaders.cache" \
    GDK_PIXBUF_MODULEDIR="$resources/lib/gdk-pixbuf-2.0/2.10.0/loaders" \
    GIO_EXTRA_MODULES="$resources/lib/gio/modules" \
    GTK_MEDIA=gstreamer GST_PLUGIN_SYSTEM_PATH_1_0="$resources/lib/gstreamer-1.0" \
    GST_PLUGIN_PATH_1_0="$resources/lib/gstreamer-1.0" \
    GST_PLUGIN_SCANNER_1_0="$bin/gst-plugin-scanner" GST_REGISTRY_1_0="$work/cache/registry.bin" \
    "$@"
}
for tool in snapx-pdf-text ffmpeg ffprobe ffplay pdftoppm pdftotext pdfinfo pdfimages ddjvu bsdtar gst-inspect-1.0 gst-discoverer-1.0 snapx-preview-render; do
  [[ -x $bin/$tool ]] || { echo "missing preview helper: $tool" >&2; exit 1; }
done
run "$bin/snapx-pdf-text" "$root/tests/fixtures/office/cjk-character-map.pdf" 1 1 > "$work/cjk.txt" 2> "$work/cjk-errors"
grep -Fq '电池' "$work/cjk.txt" && [[ ! -s $work/cjk-errors ]] || { echo 'CJK PDF text extraction failed' >&2; exit 1; }
for element in playbin3 giostreamsrc scaletempo qtdemux matroskademux avidemux videoconvert audioconvert osxaudiosink; do
  run "$bin/gst-inspect-1.0" "$element" > /dev/null
done
run "$bin/snapx-preview-render" image "$root/tests/fixtures/rotated.heic" "$work/heic.png"
run "$bin/snapx-preview-render" pdf "$root/tests/fixtures/office/mixed-page.pdf" "$work/pdf.png" 1
run "$bin/pdftotext" "$root/tests/fixtures/office/mixed-page.pdf" "$work/pdf.txt"
[[ -s $work/heic.png && -s $work/pdf.png && -s $work/pdf.txt ]]
printf '%s\n' '{\rtf1\ansi\deff0 {\fonttbl {\f0 Helvetica;}}\f0\fs32 Snapx document preview\par Native Quick Look rendering.}' > "$work/document.rtf"
textutil -convert docx -output "$work/document.docx" "$work/document.rtf"
run "$bin/snapx-preview-render" document "$work/document.rtf" "$work/rtf.png"
run "$bin/snapx-preview-render" document "$work/document.docx" "$work/docx.png"
for ext in png jpg webp bmp tiff avif; do
  echo "Checking image: $ext"
  run "$bin/ffmpeg" -v error -nostdin -f lavfi -i testsrc2=s=160x90 -frames:v 1 "$work/image.$ext"
  if ! run "$bin/snapx-preview-render" image "$work/image.$ext" "$work/$ext.png"; then
    # Match readable_image(): ImageIO first, bundled FFmpeg for image variants
    # that the OS decoder cannot read. Validate the fallback pixels as PNG.
    echo "Using bundled FFmpeg image fallback: $ext"
    run "$bin/ffmpeg" -v error -nostdin -i "$work/image.$ext" -frames:v 1 -y "$work/$ext.png"
    run "$bin/snapx-preview-render" image "$work/$ext.png" "$work/checked-$ext.png"
  fi
done
frameworks=$app/Contents/Frameworks
clang -O2 -fobjc-arc -mmacosx-version-min=13.0 "$root/scripts/package/macos/tests/preview-playback.c" \
  "$root/scripts/package/macos/tests/preview-accessory.m" -framework AppKit -o "$bin/snapx-preview-playback" \
  "$frameworks/libgtk-4.1.dylib" "$frameworks/libglib-2.0.0.dylib" "$frameworks/libgobject-2.0.0.dylib" \
  -Wl,-rpath,@executable_path/../Frameworks
for spec in 'mp4:h264_videotoolbox' 'mov:hevc_videotoolbox' 'webm:libvpx-vp9' 'mkv:ffv1' 'avi:mpeg4'; do
  ext=${spec%%:*}; codec=${spec#*:}
  echo "Checking video: $ext ($codec)"
  audio=aac
  case $ext in webm) audio=libopus ;; mkv|avi) audio=pcm_s16le ;; esac
  run "$bin/ffmpeg" -v error -nostdin -f lavfi -i testsrc2=s=160x90:r=12 \
    -f lavfi -i sine=frequency=440 -t 3 -c:v "$codec" -c:a "$audio" "$work/sample.$ext"
  run "$bin/snapx-preview-playback" "$work/sample.$ext"
done
run "$bin/ffmpeg" -v error -nostdin -f lavfi -i testsrc2=s=160x90:r=6 -t 2 "$work/animated.gif"
run "$bin/snapx-preview-playback" "$work/animated.gif"
for ext in wav mp3 m4a flac ogg aiff; do
  echo "Checking audio: $ext"
  run "$bin/ffmpeg" -v error -nostdin -f lavfi -i sine=frequency=440:duration=0.3 "$work/sample.$ext"
  run "$bin/ffplay" -v error -nodisp -autoexit "$work/sample.$ext"
done
echo 'PASS: relocated images/PDFs/DOCX/RTF, PDF text, five video containers and GIF with seek/play, six audio formats'
