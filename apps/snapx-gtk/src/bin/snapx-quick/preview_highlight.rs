//! OCR word marks and semantic sentence bands, prepared and painted outside GTK's thread.
use std::{collections::HashSet, ops::Range, path::{Path, PathBuf}, rc::Rc, time::Duration};
use image::RgbaImage;
use gtk4::prelude::*;
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};
use super::{Ui, PreviewMsg, preview_cache_path, preview_key_for, preview_temp, publish_preview};

const SEMANTIC_PREVIEW_DELAY: Duration = Duration::from_millis(120);

#[derive(Clone, Debug)]
struct Word { text: String, bounds: [f64; 4] }
#[derive(Clone, Debug)]
struct Unit { text: String, words: Range<usize> }
pub(super) struct Job { base: PathBuf, cached: PathBuf, words: Vec<Word>, units: Vec<Unit>, query: String, wanted: HashSet<String>, crop: bool }
pub(super) struct Pending { generation: u64, work: Work }
enum Work { Image(Job), Text { text: String, query: String, spans: Vec<Range<usize>>, label: gtk4::glib::WeakRef<gtk4::Label> } }

fn fold(text: &str) -> String { text.to_lowercase().nfkd().filter(|ch| !is_combining_mark(*ch)).collect() }
fn terms(query: &str) -> HashSet<String> {
    const STOP: &str = "a an the of in on at to for with and or my me that this these those from about where what which who when is was are were be it its some any find show file files photo picture image did screenshot video pdf document recording how why they we our their does do has have must should can code";
    query.split(|ch: char| !(ch.is_alphanumeric() || matches!(ch, '-' | '.')))
        .map(fold).map(|text| text.trim_matches(['.', '-']).to_string())
        .filter(|text| (text.chars().count() >= 3 && !STOP.split_whitespace().any(|stop| stop == text))
            || (text.chars().count() >= 2 && text.chars().any(|ch| ch.is_ascii_digit())))
        .take(128).collect()
}
/// Search snippets carry the actual FTS word between «…» (for example jumping for jump).
/// These words augment literal marks only; the engine still ranks against the original query.
pub(super) fn literal_query(query:&str,excerpt:&str)->String {
    let mut literal=query.to_string();
    let found=regex::Regex::new(r"«([^»]+)»").expect("snippet markers");
    for item in found.captures_iter(excerpt).take(128) {
        literal.push(' ');literal.push_str(snapx::text::prefix(&item[1],1000));
    }
    literal
}
fn selected_literal_query(ui:&Rc<Ui>,query:&str)->String {
    let state=ui.state.borrow();
    let excerpt=state.rows.get(state.selected).and_then(|row|match &row.target {
        super::Target::File(hit)=>Some(hit.excerpt.as_str()),_=>None,
    }).unwrap_or("");
    literal_query(query,excerpt)
}
fn matches(word: &str, wanted: &HashSet<String>) -> bool {
    let word = fold(word); let word = word.trim_matches(|ch| ".,;:!?()[]\"'«»“”".contains(ch));
    !word.is_empty() && wanted.iter().any(|target| word == target
        || (target.chars().count() >= 5 && word.chars().count() >= 5 && word.chars().take(5).eq(target.chars().take(5)))
        || (target.contains('-') && word.contains(target)))
}
fn valid(bounds: &[f64; 4]) -> bool { bounds.iter().all(|n| n.is_finite()) && bounds[2] > bounds[0] && bounds[3] > bounds[1] }
fn sentences(words: &[Word]) -> Vec<Unit> {
    let mut units = Vec::new(); let mut start = 0;
    for (index, word) in words.iter().enumerate() {
        if index + 1 == words.len() || ((word.text.ends_with(['.', '!', '?', ';', ':'])) && index - start >= 5) || index - start >= 60 {
            let text = words[start..=index].iter().map(|word| word.text.as_str()).collect::<Vec<_>>().join(" ");
            if text.chars().count() >= 12 { units.push(Unit { text, words: start..index + 1 }); }
            start = index + 1;
        }
    }
    units.truncate(400); units
}
fn from_ocr(lines: &[snapx::ocr::OcrLine]) -> (Vec<Word>, Vec<Unit>) {
    let mut words = Vec::new(); let mut units = Vec::new();
    for line in lines.iter().take(400) {
        if !valid(&line.bounds) || line.text.is_empty() { continue; }
        let first = words.len(); let count = line.text.chars().count().max(1) as f64;
        let step = (line.bounds[2] - line.bounds[0]) / count;
        let mut start = None;
        let chars: Vec<char> = line.text.chars().collect();
        for index in 0..=chars.len() {
            let whitespace = chars.get(index).is_none_or(|ch| ch.is_whitespace());
            if whitespace {
                if let Some(begin) = start.take() {
                    words.push(Word { text: chars[begin..index].iter().collect(),
                        bounds: [line.bounds[0] + step * begin as f64, line.bounds[1], line.bounds[0] + step * index as f64, line.bounds[3]] });
                }
            } else if start.is_none() { start = Some(index); }
        }
        if words.len() > first { units.push(Unit { text: line.text.clone(), words: first..words.len() }); }
    }
    (words, units)
}
fn ocr_lines(path: &Path) -> Vec<snapx::ocr::OcrLine> {
    let key = preview_key_for(&path.to_string_lossy(), 0, "ocr-lines-v1");
    let cache = preview_cache_path("ocr", &key).with_extension("json");
    if std::fs::metadata(&cache).is_ok_and(|meta| meta.len() <= 4 * 1024 * 1024) {
        if let Ok(bytes) = std::fs::read(&cache) {
            if let Ok(lines) = serde_json::from_slice::<Vec<snapx::ocr::OcrLine>>(&bytes) {
                return lines.into_iter().filter(|line| valid(&line.bounds)).take(400).collect();
            }
        }
    }
    let lines = snapx::ocr::lines(path);
    // Do not cache an unavailable helper: installing OCR should make the next selection work.
    if !lines.is_empty() {
        if let Ok(bytes) = serde_json::to_vec(&lines) {
            let temporary = cache.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
            if std::fs::write(&temporary, bytes).is_ok() { let _ = std::fs::rename(&temporary, &cache); }
            let _ = std::fs::remove_file(temporary);
        }
    }
    lines
}
pub(super) fn prepare_image(base: &Path, source: &str, query: &str, literal: &str) -> Job {
    let (words, units) = from_ocr(&ocr_lines(base));
    Job { base: base.into(), cached: preview_cache_path("marked-v2", &preview_key_for(source, 0, literal)),
        words, units, query: query.into(), wanted:terms(literal), crop: false }
}
pub(super) fn prepare_pdf(base: &Path, source: &str, page: i32, query: &str, literal: &str) -> Job {
    let output = snapx::comic::bounded_command("pdftotext", &["-bbox", "-f", &page.to_string(), "-l", &page.to_string(), source, "-"], 8 * 1024 * 1024).unwrap_or_default();
    let html = String::from_utf8_lossy(&output);
    let scale = image::image_dimensions(base).ok().and_then(|(width, _)| super::pdf_page_width(&html).filter(|n| n.is_finite() && *n > 0.0).map(|points| f64::from(width) / f64::from(points)));
    let mut words: Vec<Word> = scale.map(|scale| super::pdf_words(&html).into_iter().take(30_000).map(|word| Word {
        text: word.text, bounds: [f64::from(word.x0) * scale, f64::from(word.y0) * scale, f64::from(word.x1) * scale, f64::from(word.y1) * scale],
    }).filter(|word| valid(&word.bounds)).collect()).unwrap_or_default();
    let units = if words.is_empty() { let (ocr, units) = from_ocr(&ocr_lines(base)); words = ocr; units } else { sentences(&words) };
    Job { base: base.into(), cached: preview_cache_path("marked-v2", &preview_key_for(source, page as u64, literal)),
        words, units, query: query.into(), wanted:terms(literal), crop: true }
}
fn best(scores: &[f64], count: usize) -> Option<usize> {
    scores.iter().take(count).enumerate().filter(|(_, score)| score.is_finite())
        .max_by(|(a, x), (b, y)| x.total_cmp(y).then_with(|| b.cmp(a))).map(|(index, _)| index)
}

fn can_rank(ui: &Rc<Ui>) -> bool {
    let state = ui.state.borrow();
    state.meaning_ready && state.search.is_some() && super::query_session::current(ui).is_some()
}

pub(super) fn queue(ui: &Rc<Ui>, generation: u64, job: Job) {
    if generation != ui.preview_generation.get() { return; }
    let sender = ui.preview_sender.clone();
    if job.query.trim().is_empty() || !can_rank(ui) {
        finish(job, None, generation, sender);
        return;
    }
    match job.units.len() {
        0 => finish(job, None, generation, sender),
        1 => finish(job, Some(0), generation, sender),
        _ => {
            // Publish literal marks before asking for scores, so a quick reply cannot paint underneath them.
            super::preview_workers::submit("highlight", move || {
                let path = render(&job, None).filter(|path| *path != job.base);
                let _ = sender.send(PreviewMsg::LiteralHighlightReady { generation, path, job });
            });
        }
    }
}

pub(super) fn queue_image_rank(ui: &Rc<Ui>, generation: u64, job: Job) {
    if can_rank(ui) {
        defer_rank(ui, generation, job.query.clone(), Work::Image(job));
    }
}

fn defer_rank(ui: &Rc<Ui>, generation: u64, query: String, work: Work) {
    let query_generation = ui.state.borrow().debounce_generation;
    let weak = Rc::downgrade(ui);
    gtk4::glib::timeout_add_local_once(SEMANTIC_PREVIEW_DELAY, move || {
        let Some(ui) = weak.upgrade() else { return; };
        if !ui.window.is_visible() || ui.preview_generation.get() != generation
            || ui.state.borrow().debounce_generation != query_generation || !can_rank(&ui)
        {
            return;
        }
        let texts: Vec<String> = match &work {
            Work::Image(job) => job.units.iter()
                .map(|unit| snapx::text::prefix(&unit.text, 1000).to_string()).collect(),
            Work::Text { text, spans, label, .. } => {
                if label.upgrade().is_none() { return; }
                spans.iter().map(|span| snapx::text::prefix(text[span.clone()].trim(), 1000).to_string()).collect()
            }
        };
        let id = ui.workers.with_serve(|search| search.rank(generation, &query, &texts)).flatten();
        if let Some(id) = id {
            ui.highlight_pending.borrow_mut().insert(id, Pending { generation, work });
        }
    });
}
pub(super) fn accept_reply(ui: &Rc<Ui>, value: &serde_json::Value) -> bool {
    let Some(id) = value.get("id").and_then(serde_json::Value::as_u64) else { return false };
    let Some(pending) = ui.highlight_pending.borrow_mut().remove(&id) else { return false };
    if pending.generation != ui.preview_generation.get() { return true; }
    let scores = value.get("scores").and_then(serde_json::Value::as_array).map(|scores| scores.iter().map(|score| score.as_f64().unwrap_or(f64::NAN)).collect::<Vec<_>>()).unwrap_or_default();
    match pending.work {
        Work::Image(job) => {
            if let Some(unit) = best(&scores, job.units.len()) {
                finish(job, Some(unit), pending.generation, ui.preview_sender.clone());
            }
        }
        Work::Text {text, query, spans, label} => {
            if let Some(label) = label.upgrade() {
                let selected = best(&scores, spans.len()).and_then(|index| spans.get(index).cloned());
                label.set_markup(&text_markup(&text, &query, selected));
            }
        }
    }
    true
}
/// A failed engine must still publish available keyword marks, without retaining abandoned jobs.
pub(super) fn disconnected(ui:&Rc<Ui>) {
    let pending:Vec<_>=ui.highlight_pending.borrow_mut().drain().map(|(_,work)|work).collect();
    for pending in pending {
        if pending.generation!=ui.preview_generation.get(){continue;}
        match pending.work {
            Work::Image(_) => {} // The image already has its literal marks.
            Work::Text{text,query,label,..}=>{if let Some(label)=label.upgrade(){label.set_markup(&text_markup(&text,&query,None));}},
        }
    }
}
/// Plain passages get the same semantic sentence selection as page images.
pub(super) fn queue_text(ui: &Rc<Ui>, label: &gtk4::Label, text: &str, query: &str) {
    let literal = selected_literal_query(ui, query);
    let spans = if !query.trim().is_empty() && can_rank(ui) { text_spans(text) } else { Vec::new() };
    let selected = match spans.as_slice() {
        [span] => Some(span.clone()),
        _ => None,
    };
    label.set_markup(&text_markup(text, &literal, selected));
    if spans.len() > 1 {
        defer_rank(ui, ui.preview_generation.get(), query.to_string(), Work::Text {
            text: text.into(), query: literal, spans, label: label.downgrade(),
        });
    }
}
fn text_spans(text: &str) -> Vec<Range<usize>> {
    let expression = regex::Regex::new(r"[^.!?\n]+(?:[.!?]+|$)").expect("sentence regex");
    expression.find_iter(text).filter(|found| found.as_str().trim().chars().count()>15).take(400).map(|found|found.range()).collect()
}
pub(super) fn marked_words(text: &str, query: &str) -> String {
    let wanted=terms(query);let mut output=String::new();let mut previous=0;
    let expression=regex::Regex::new(r"\S+").expect("word regex");
    for found in expression.find_iter(text) {
        output.push_str(&gtk4::glib::markup_escape_text(&text[previous..found.start()]));
        let escaped=gtk4::glib::markup_escape_text(found.as_str());
        if matches(found.as_str(),&wanted) {output.push_str(&format!(r##"<span background="#FFD60A66">{escaped}</span>"##));}
        else {output.push_str(&escaped);}
        previous=found.end();
    }
    output.push_str(&gtk4::glib::markup_escape_text(&text[previous..]));output
}
fn text_markup(text: &str, query: &str, selected: Option<Range<usize>>) -> String {
    let wanted=terms(query);
    let first=selected.as_ref().map(|range|range.start).or_else(||regex::Regex::new(r"\S+").ok()?.find_iter(text).find(|found|matches(found.as_str(),&wanted)).map(|found|found.start())).unwrap_or(0);
    let chars:Vec<usize>=text.char_indices().map(|(index,_)|index).chain(std::iter::once(text.len())).collect();
    let at=chars.partition_point(|offset|*offset<first);let start=chars[at.saturating_sub(160)];let end=chars[(at.saturating_sub(160)+900).min(chars.len()-1)];
    let body=if let Some(range)=selected.map(|range|range.start.max(start)..range.end.min(end)).filter(|range|range.start<range.end) {
        format!(r##"{}<span background="#F2A22A55">{}</span>{}"##,marked_words(&text[start..range.start],query),marked_words(&text[range.clone()],query),marked_words(&text[range.end..end],query))
    }else{marked_words(&text[start..end],query)};
    format!("{}{}{}",if start>0{"…"}else{""},body,if end<text.len(){"…"}else{""})
}
pub(super) fn code_markup(text:&str,query:&str,first:u64,focus:Option<u64>)->String {
    text.lines().enumerate().map(|(index,line)|{
        let number=first.saturating_add(index as u64);let content=marked_words(line,query);
        let content=if focus==Some(number){format!(r##"<span background="#F2A22A40">{content}</span>"##)}else{content};
        format!(r#"<span alpha="50%">{number:>5}</span>  {content}"#)
    }).collect::<Vec<_>>().join("\n")
}
fn finish(job: Job, selected: Option<usize>, generation: u64, sender: super::reply_wake::Sender<PreviewMsg>) {
    super::preview_workers::submit("highlight", move || {
        let path = render(&job, selected).unwrap_or(job.base);
        let _ = sender.send(PreviewMsg::Ready { generation, path });
    });
}
fn line_boxes(boxes: &[[f64; 4]]) -> Vec<[f64; 4]> {
    let mut boxes = boxes.to_vec(); boxes.sort_by(|a, b| ((a[1]+a[3])/8.0).round().total_cmp(&((b[1]+b[3])/8.0).round()).then_with(|| a[0].total_cmp(&b[0])));
    let mut lines: Vec<[f64; 4]> = Vec::new();
    for bounds in boxes {
        if let Some(last) = lines.last_mut().filter(|last| ((last[1]+last[3])/2.0 - (bounds[1]+bounds[3])/2.0).abs() < (bounds[3]-bounds[1])*0.6) {
            last[0] = last[0].min(bounds[0]); last[1] = last[1].min(bounds[1]); last[2] = last[2].max(bounds[2]); last[3] = last[3].max(bounds[3]);
        } else { lines.push(bounds); }
    }
    lines
}
fn rectangle(image: &mut RgbaImage, bounds: [f64; 4], color: [u8; 4], pad: f64) {
    if !valid(&bounds) { return; }
    let x0 = (bounds[0]-pad).floor().clamp(0.0, f64::from(image.width())) as u32;
    let y0 = (bounds[1]-pad).floor().clamp(0.0, f64::from(image.height())) as u32;
    let x1 = (bounds[2]+pad).ceil().clamp(0.0, f64::from(image.width())) as u32;
    let y1 = (bounds[3]+pad).ceil().clamp(0.0, f64::from(image.height())) as u32;
    let alpha = u32::from(color[3]);
    for y in y0..y1 { for x in x0..x1 {
        let pixel = image.get_pixel_mut(x,y);
        for component in 0..3 { pixel[component] = ((u32::from(pixel[component])*(255-alpha)+u32::from(color[component])*alpha)/255) as u8; }
    } }
}
fn crop_top(width: u32, height: u32, bounds: &[[f64; 4]]) -> Option<(u32, u32)> {
    let band = (f64::from(width)/1.9).max(1.0) as u32;
    if bounds.is_empty() || height <= band { return None; }
    let first = bounds.iter().filter(|bounds| valid(bounds)).min_by(|a,b| a[1].total_cmp(&b[1]))?;
    let top = (first[1] - f64::from(band)*0.3).clamp(0.0, f64::from(height-band)) as u32;
    Some((top, band))
}
fn render_cache_path(cached:&Path,selected:Option<usize>)->PathBuf {
    selected.map(|unit|cached.with_extension(format!("unit-{unit}.png"))).unwrap_or_else(||cached.into())
}
fn render(job: &Job, selected: Option<usize>) -> Option<PathBuf> {
    let cached=render_cache_path(&job.cached,selected);
    if cached.is_file(){return Some(cached);}
    let boxes: Vec<_> = job.words.iter().filter(|word| matches(&word.text, &job.wanted)).map(|word| word.bounds).collect();
    let band: Vec<_> = selected.and_then(|index| job.units.get(index)).and_then(|unit| job.words.get(unit.words.clone()))
        .unwrap_or_default().iter().map(|word| word.bounds).collect();
    if boxes.is_empty() && band.is_empty() { return Some(job.base.clone()); }
    let (width,height) = image::image_dimensions(&job.base).ok()?;
    if width == 0 || height == 0 || u64::from(width)*u64::from(height) > 50_000_000 { return None; }
    let mut image = image::open(&job.base).ok()?.to_rgba8(); let pad = f64::from((width/400).max(2));
    for line in line_boxes(&band) {
        rectangle(&mut image, line, [242,162,42,70], pad);
        rectangle(&mut image, [line[0]-pad*4.0,line[1]-pad,line[0]-pad*3.0,line[3]+pad], [232,160,0,255], 0.0);
    }
    for bounds in &boxes { rectangle(&mut image, *bounds, [255,214,10,120], pad); }
    if job.crop {
        let marks: Vec<_> = band.into_iter().chain(boxes).collect();
        if let Some((top, height)) = crop_top(width,height,&marks) { image = image::imageops::crop_imm(&image,0,top,width,height).to_image(); }
    }
    let output = preview_temp("marked").with_extension("png"); image.save(&output).ok()?;
    Some(publish_preview(&output, &cached))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;
    fn word(text: &str, x:f64, y:f64) -> Word { Word {text:text.into(), bounds:[x,y,x+10.0,y+10.0]} }
    #[test]
    fn text_and_code_highlights_escape_markup_and_select_unicode_sentences() {
        let text="A résumé sentence with a contract. A second sentence with <literal> & content.";
        let spans=text_spans(text);assert_eq!(spans.len(),2);
        let markup=text_markup(text,"contract",Some(spans[1].clone()));
        assert!(markup.contains("#F2A22A55"));assert!(markup.contains("&lt;literal&gt; &amp;"));assert!(markup.contains("#FFD60A66"));
        let code=code_markup("first\n<literal> contract", "contract", 40, Some(41));
        assert!(code.contains("   40"));assert!(code.contains("   41"));assert!(code.contains("#F2A22A40"));assert!(code.contains("&lt;literal&gt;"));
        assert!(text_markup("", "", None).is_empty());
    }
    #[test]
    fn actual_fts_words_augment_marks_without_changing_semantic_query() {
        let semantic="jump";let literal=literal_query(semantic,"The fox is «jumping» over a fence.");
        assert!(!matches("jumping",&terms(semantic)));assert!(matches("jumping",&terms(&literal)));
        assert_eq!(semantic,"jump");assert_eq!(literal_query("résumé","no matches"),"résumé");
        let markup=text_markup("A jumping fox escapes the fence.",&literal,None);assert!(markup.contains("#FFD60A66"));
    }
    #[test]
    fn query_matching_preserves_accents_numbers_codes_and_five_letter_stems() {
        let wanted=terms("show the résumé INV-42 termination 12 of the PDF");
        assert!(matches("Résumé,",&wanted)); assert!(matches("INV-42",&wanted)); assert!(matches("terminate",&wanted)); assert!(matches("12",&wanted));
        assert!(!matches("the",&wanted)); assert!(!matches("unrelated",&wanted)); assert!(!matches("",&wanted));
        assert!(terms("the of a").is_empty()); assert_eq!(fold("CAFÉ"),"cafe");
    }
    #[test]
    fn ocr_word_boxes_use_unicode_character_positions_and_keep_line_units() {
        let lines=[snapx::ocr::OcrLine {text:"été كتاب".into(),bounds:[0.,0.,80.,10.]},snapx::ocr::OcrLine{text:String::new(),bounds:[0.,0.,1.,1.]}];
        let(words,units)=from_ocr(&lines); assert_eq!(words.len(),2); assert_eq!(words[0].bounds,[0.,0.,30.,10.]);
        assert_eq!(words[1].bounds,[40.,0.,80.,10.]); assert_eq!(units[0].text,"été كتاب"); assert_eq!(units[0].words,0..2);
    }
    #[test]
    fn sentences_keep_headings_with_following_sentence_and_limit_long_units() {
        let mut words=vec![word("4.",0.,0.),word("Term",0.,0.),word("and",0.,0.),word("termination",0.,0.),word("The",0.,0.),word("agreement",0.,0.),word("ends.",0.,0.)];
        let units=sentences(&words);assert_eq!(units.len(),1);assert!(units[0].text.starts_with("4. Term"));assert_eq!(units[0].words,0..7);
        words=vec![word("unbroken",0.,0.);125];assert_eq!(sentences(&words).len(),3);assert_eq!(sentences(&words)[0].words,0..61);
        assert!(sentences(&[]).is_empty());assert!(sentences(&[word("tiny",0.,0.)]).is_empty());
    }
    #[test]
    fn semantic_selection_rejects_nonfinite_and_out_of_range_scores() {
        assert_eq!(best(&[f64::NAN,0.2,0.8],3),Some(2)); assert_eq!(best(&[0.2,0.8],1),Some(0));
        assert_eq!(best(&[0.5,0.5],2),Some(0)); assert_eq!(best(&[f64::INFINITY],1),None);assert_eq!(best(&[],0),None);
    }
    #[test]
    fn line_merging_crop_and_pixel_overlay_are_bounded() {
        assert_eq!(line_boxes(&[[0.,10.,10.,20.],[12.,10.,22.,20.],[0.,30.,5.,40.]]),[[0.,10.,22.,20.],[0.,30.,5.,40.]]);
        assert_eq!(crop_top(190,500,&[[0.,450.,10.,460.]]),Some((400,100)));assert_eq!(crop_top(190,50,&[[0.,0.,1.,1.]]),None);
        assert_eq!(crop_top(190,500,&[]),None);
        let mut image=RgbaImage::from_pixel(10,10,Rgba([255,255,255,255]));
        rectangle(&mut image,[-5.,-5.,5.,5.],[255,214,10,120],2.);assert!(image.get_pixel(0,0)[2]<255);assert_eq!(image.get_pixel(9,9),&Rgba([255,255,255,255]));
        rectangle(&mut image,[0.,0.,f64::NAN,10.],[0,0,0,255],0.);
    }
    #[test]
    fn render_marks_words_and_semantic_band_then_crops_pdf_without_touching_source() {
        let directory=tempfile::tempdir().unwrap();let base=directory.path().join("base.png");let cached=directory.path().join("marked.png");
        RgbaImage::from_pixel(190,500,Rgba([255,255,255,255])).save(&base).unwrap();
        let job=Job{base:base.clone(),cached:cached.clone(),words:vec![word("contract",50.,450.)],units:vec![Unit{text:"contract".into(),words:0..1}],query:"contract".into(),wanted:terms("contract"),crop:true};
        let semantic=render_cache_path(&cached,Some(0));
        assert_ne!(semantic,cached);assert_eq!(render(&job,Some(0)),Some(semantic.clone()));assert_eq!(image::image_dimensions(&semantic).unwrap(),(190,100));assert_eq!(image::image_dimensions(&base).unwrap(),(190,500));
        let empty=Job{query:"unrelated".into(),wanted:terms("unrelated"),..job};assert_eq!(render(&empty,None),Some(base));
    }
}

#[cfg(test)]
mod graphical_tests {
    use super::*;
    #[test]
    #[ignore = "requires a graphical GTK session"]
    fn semantic_text_replies_update_only_the_selected_preview() {
        gtk4::init().expect("GTK display");
        let directory=tempfile::tempdir().unwrap();
        let launcher=super::super::Launcher::new(Vec::new(),None,
            snapx_app::quick::snippets::Snippets::load(&directory.path().join("snippets.json")),Default::default(),Default::default(),None);
        let app=gtk4::Application::builder().application_id("com.example.SnapxSemanticPreviewTest").build();
        app.register(None::<&gtk4::gio::Cancellable>).unwrap();
        let supervisor=Rc::new(snapx::launcher_runtime::index_supervisor::Supervisor::new(
            super::super::snapx_program(),directory.path().join("settings.json"),directory.path().join("index"),std::process::Stdio::null));
        let ui=super::super::build_ui(&app,Rc::new(launcher),super::super::WorkerSupervisor::from_index(supervisor.clone()));
        ui.preview_generation.set(7);
        let label=gtk4::Label::new(Some("unchanged"));let text="The first sentence is long enough. The second sentence is the relevant result.";
        ui.highlight_pending.borrow_mut().insert(10,Pending{generation:7,work:Work::Text{
            text:text.into(),query:"relevant".into(),spans:text_spans(text),label:label.downgrade(),
        }});
        assert!(accept_reply(&ui,&serde_json::json!({"id":10,"scores":[0.1,0.9]})));
        assert!(label.label().contains("#F2A22A55"));assert!(label.label().contains("#FFD60A66"));
        label.set_text("new selection");
        ui.highlight_pending.borrow_mut().insert(11,Pending{generation:6,work:Work::Text{
            text:text.into(),query:"relevant".into(),spans:text_spans(text),label:label.downgrade(),
        }});
        assert!(accept_reply(&ui,&serde_json::json!({"id":11,"scores":[0.1,0.9]})));
        assert_eq!(label.text(),"new selection");assert!(!accept_reply(&ui,&serde_json::json!({"id":99})));
        assert!(!accept_reply(&ui,&serde_json::json!({"error":"no id"})));
        ui.highlight_pending.borrow_mut().insert(12,Pending{generation:7,work:Work::Text{
            text:text.into(),query:"relevant".into(),spans:text_spans(text),label:label.downgrade(),
        }});
        disconnected(&ui);assert!(ui.highlight_pending.borrow().is_empty());
        assert!(label.label().contains("#FFD60A66"));assert!(!label.label().contains("#F2A22A55"));
        ui.window.close();
    }
}

#[cfg(test)]
mod pass_transition_tests {
    use super::*;
    use image::Rgba;
    use std::time::Instant;

    fn pump_until(mut condition: impl FnMut() -> bool) {
        let context = gtk4::glib::MainContext::default();
        let deadline = Instant::now() + Duration::from_secs(3);
        while !condition() {
            assert!(Instant::now() < deadline, "preview event did not arrive");
            if !context.iteration(false) { std::thread::sleep(Duration::from_millis(2)); }
        }
    }

    #[test]
    #[ignore = "requires a graphical GTK session"]
    fn one_passage_highlights_directly_and_only_a_settled_multi_passage_preview_ranks() {
        gtk4::init().expect("GTK display");let directory=tempfile::tempdir().unwrap();
        let base=directory.path().join("base.png");let cached=directory.path().join("words.png");
        RgbaImage::from_pixel(100,100,Rgba([255,255,255,255])).save(&base).unwrap();
        let single=||Job{base:base.clone(),cached:cached.clone(),words:vec![Word{text:"contract".into(),bounds:[10.,10.,40.,20.]}],
            units:vec![Unit{text:"The contract is the relevant sentence.".into(),words:0..1}],query:"contract".into(),wanted:terms("contract"),crop:false};
        let multiple = || {
            let mut job = single();
            job.words.push(Word { text: "renewal".into(), bounds: [60., 10., 80., 20.] });
            job.units.push(Unit { text: "Another passage discusses annual renewal.".into(), words: 1..2 });
            job
        };
        assert_eq!(render(&single(),None),Some(cached.clone()));
        let launcher=super::super::Launcher::new(Vec::new(),None,
            snapx_app::quick::snippets::Snippets::load(&directory.path().join("snippets.json")),Default::default(),Default::default(),None);
        let app=gtk4::Application::builder().application_id("com.example.SnapxPreviewPassTest").build();app.register(None::<&gtk4::gio::Cancellable>).unwrap();
        let supervisor=Rc::new(snapx::launcher_runtime::index_supervisor::Supervisor::new(super::super::snapx_program(),directory.path().join("settings.json"),directory.path().join("index"),std::process::Stdio::null));
        let ui = super::super::build_ui(&app, Rc::new(launcher), super::super::WorkerSupervisor::from_index(supervisor.clone()));
        // Skip the build_ui prewarm while the test installs its own ranking transport.
        ui.state.borrow_mut().search_off = true;
        ui.window.set_visible(true);
        let ready = Rc::new(std::cell::Cell::new(false));
        gtk4::glib::idle_add_local_once({ let ready = ready.clone(); move || ready.set(true) });
        // Process the default-priority startup source before the idle source.
        pump_until(|| ready.get());
        ui.state.borrow_mut().search_off = false;
        ui.preview_generation.set(7);
        let requests=directory.path().join("requests.jsonl");
        let mut child=std::process::Command::new("sh").args(["-c","exec cat > \"$1\"","snapx-rank-fixture"]).arg(&requests)
            .stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::null()).spawn().unwrap();
        let stdin=child.stdin.take().unwrap();let(_sender,lines)=std::sync::mpsc::channel();
        ui.workers.install_fixture(super::super::Search::fixture(child,stdin,lines));
        ui.state.borrow_mut().search=Some(());
        queue(&ui, 7, single());
        let message = ui.previews.borrow().recv_timeout(Duration::from_secs(3)).unwrap();
        assert!(matches!(message, PreviewMsg::Ready { generation: 7, path } if path == cached));
        let label = gtk4::Label::new(None);
        let passage = "A single passage explains contract renewal.";
        queue_text(&ui, &label, passage, "contract");
        assert!(label.label().contains("#FFD60A66"));
        assert!(!label.label().contains("#F2A22A55"));
        ui.state.borrow_mut().meaning_ready=true;
        queue_text(&ui, &label, passage, "contract");
        assert!(label.label().contains("#F2A22A55"));
        assert!(label.label().contains("#FFD60A66"));
        queue(&ui, 7, single());
        let message = ui.previews.borrow().recv_timeout(Duration::from_secs(3)).unwrap();
        let PreviewMsg::Ready{generation,path}=message else{panic!("a marked image must be delivered")};
        assert_eq!(generation,7);assert_ne!(path,cached);
        let words=image::open(&cached).unwrap().to_rgba8();let semantic=image::open(&path).unwrap().to_rgba8();
        assert_ne!(words.get_pixel(20,15),semantic.get_pixel(20,15),"semantic band must change the pixels");
        assert_eq!(ui.workers.serve_ref().as_ref().unwrap().next_id, 0);

        let prepare_multiple = |generation| {
            queue(&ui, generation, multiple());
            let message = ui.previews.borrow().recv_timeout(Duration::from_secs(3)).unwrap();
            let PreviewMsg::LiteralHighlightReady { generation: current, path, job } = message else {
                panic!("literal marks must be ready before ranking")
            };
            assert_eq!(current, generation);
            assert_eq!(path.as_ref(), Some(&cached));
            queue_image_rank(&ui, generation, job);
        };
        prepare_multiple(7);
        assert!(ui.highlight_pending.borrow().is_empty());
        super::super::clear_preview(&ui);
        prepare_multiple(8);
        assert!(ui.highlight_pending.borrow().is_empty());
        pump_until(|| ui.highlight_pending.borrow().contains_key(&1));
        assert_eq!(ui.highlight_pending.borrow()[&1].generation, 8);
        assert!(accept_reply(&ui, &serde_json::json!({"id":1,"scores":[0.1, 0.9]})));
        let message = ui.previews.borrow().recv_timeout(Duration::from_secs(3)).unwrap();
        assert!(matches!(message, PreviewMsg::Ready { generation: 8, path }
            if path == render_cache_path(&cached, Some(1))));

        prepare_multiple(8);
        pump_until(|| ui.highlight_pending.borrow().contains_key(&2));
        super::super::clear_preview(&ui);
        assert!(ui.highlight_pending.borrow().is_empty());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        let messages: Vec<serde_json::Value> = loop {
            let messages: Vec<_> = std::fs::read_to_string(&requests).unwrap_or_default()
                .lines().filter_map(|line| serde_json::from_str(line).ok()).collect();
            if messages.len() >= 3 { break messages; }
            assert!(std::time::Instant::now() < deadline, "preview invalidation did not reach the worker");
            std::thread::sleep(std::time::Duration::from_millis(2));
        };
        assert_eq!(messages[0]["preview_generation"], 8);
        assert_eq!(messages[0]["texts"].as_array().unwrap().len(), 2);
        assert_eq!(messages[1]["preview_generation"], 8);
        assert_eq!(messages[2], serde_json::json!({"op":"invalidate_preview","preview_generation":9}));
        ui.workers.close_serve();ui.state.borrow_mut().search.take();ui.window.close();
    }
}
