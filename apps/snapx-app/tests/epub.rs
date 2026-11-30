//! EPUB reading order, Arabic text, chapter metadata and index preservation without touching the user's index.
use std::path::{Path, PathBuf};
use std::io::{BufRead, BufReader, Write};
use std::process::Stdio;
use std::process::Command;
use snapx::embed::{Embedder, Embedding, WorkerError, WorkerInfo};
use snapx::indexer::Indexer;
use snapx::model::IndexOptions;
use snapx::searcher::Searcher;
use snapx::store::{Store, MAIN_FILE};
use snapx::vectors::DIMENSION;

fn fixture(path: &Path, mode: &str) {
    let script = r#"
import zipfile,sys,struct,zlib
p,mode=sys.argv[1:]
container='''<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="OPS/book.opf"/></rootfiles></container>'''
opf='''<package xmlns="http://www.idpf.org/2007/opf"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Art Book</dc:title></metadata><manifest><item id="one" href="first.xhtml" media-type="application/xhtml+xml"/><item id="two" href="second.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="two"/><itemref idref="one"/></spine></package>'''
if mode == 'traversal':
    opf=opf.replace('second.xhtml','../../secret.xhtml')
with zipfile.ZipFile(p,'w') as z:
    z.writestr('META-INF/container.xml',container)
    z.writestr('OPS/book.opf',opf)
    first='<html><head><title>NOT BODY</title></head><body><h1>Chapter One</h1><p>The rainbow pencil draws a green tree.</p><script>hidden evil</script>'
    if mode == 'multi': first += '<h2 id="branches">Branches</h2><p>Carefully draw the branches.</p>'
    z.writestr('OPS/first.xhtml', first+'</body></html>')
    if mode in ('picture', 'broken', 'many'):
        source = 'missing.png' if mode == 'broken' else 'picture.png'
        count = 50 if mode == 'many' else 1
        z.writestr('OPS/second.xhtml','<html><body>' + (('<img src="'+source+'"/>') * count) + '</body></html>')
        if mode != 'broken':
            def block(kind, data):
                return struct.pack('>I',len(data))+kind+data+struct.pack('>I',zlib.crc32(kind+data)&0xffffffff)
            rgb = b''.join(b'\0'+bytes([20,100,30])*300 for _ in range(300))
            png = b'\x89PNG\r\n\x1a\n'+block(b'IHDR',struct.pack('>IIBBBBB',300,300,8,2,0,0,0))+block(b'IDAT',zlib.compress(rgb))+block(b'IEND',b'')
            z.writestr('OPS/picture.png',png)
    else:
        z.writestr('OPS/second.xhtml','<html><body><h1>الفصل الثاني</h1><p>تعلم رسم شجرة بالقلم الرصاص والخطوات المهمة.</p></body></html>')
"#;
    assert!(Command::new("python3").args(["-c", script, &path.to_string_lossy(), mode]).status().unwrap().success());
}

struct Fake(WorkerInfo);
impl Embedder for Fake {
    fn info(&self) -> &WorkerInfo { &self.0 }
    fn embed_texts(&mut self, texts: &[String]) -> Result<Vec<Vec<f32>>, WorkerError> {
        Ok(texts.iter().map(|_| { let mut v=vec![0.0; DIMENSION]; v[0]=1.0; v }).collect())
    }
    fn embed_images(&mut self, paths: &[String], _: u32) -> Result<Vec<Embedding>, WorkerError> {
        Ok(paths.iter().map(|_| { let mut v=vec![0.0; DIMENSION]; v[0]=1.0; Embedding { vector:Some(v), error:None } }).collect())
    }
    fn embed_audio(&mut self, _: &[String]) -> Result<Vec<Embedding>, WorkerError> { unreachable!() }
    fn close(&mut self) {}
}
fn indexer(path: &Path) -> Indexer {
    Indexer::new(Store::open(path, MAIN_FILE).unwrap(), IndexOptions::default(), Box::new(|| {
        Ok(Box::new(Fake(WorkerInfo { model:"fake".into(), revision:"test".into(), runtime:"test".into(),
            dtype:"f32".into(), dim:DIMENSION, text_only:false, load_seconds:None })) as Box<dyn Embedder>)
    })).unwrap()
}

#[test]
fn reads_spine_order_and_rejects_unsafe_paths() {
    let dir=tempfile::tempdir().unwrap();
    let p=dir.path().join("book.epub"); fixture(&p,"normal");
    let book=snapx::epub::read(&p).unwrap();
    assert_eq!(book.title,"Art Book");
    assert_eq!(book.parts.len(),2);
    assert_eq!(book.parts[0].title,"الفصل الثاني");
    assert_eq!(book.parts[0].href,"OPS/second.xhtml");
    assert!(book.parts[0].text.contains("رسم شجرة"));
    assert!(!book.parts[1].text.contains("hidden evil"));
    assert!(!book.parts[1].text.contains("NOT BODY"));
    fixture(&p,"multi");
    let book=snapx::epub::read(&p).unwrap();
    assert_eq!(book.parts[2].title,"Branches");
    assert_eq!(book.parts[2].href,"OPS/first.xhtml#branches");
    assert!(book.parts[2].text.contains("draw the branches"));
    assert!(!book.parts[1].text.contains("draw the branches"));
    fixture(&p,"traversal");
    assert!(snapx::epub::read(&p).is_err());
}

#[test]
fn indexed_epub_keeps_chapter_source_and_existing_rows() {
    let dir=tempfile::tempdir().unwrap();
    let files=dir.path().join("books"); std::fs::create_dir(&files).unwrap();
    let book=files.join("guide.epub"); fixture(&book,"normal");
    let old=files.join("existing.txt"); std::fs::write(&old,"ordinary old reference").unwrap();
    let db=dir.path().join("index");
    let mut writer=indexer(&db);
    writer.sync(&[PathBuf::from(&files)]).unwrap();
    writer.run(None,None,&mut ||false,&mut |_|{}).unwrap();
    let count:i64=writer.store.db.query_row("SELECT count(*) FROM files",[],|r|r.get(0)).unwrap();
    assert_eq!(count,2);
    drop(writer);
    let store=Store::open(&db,MAIN_FILE).unwrap();
    let mut searcher=Searcher::new(store,true).unwrap();
    let hits=searcher.search("rainbow pencil",None,None,10,2.0,None,true).unwrap();
    let hit=hits.iter().find(|hit|hit.path==book.to_string_lossy()).expect("EPUB search result");
    assert_eq!(hit.info.get("chapter").map(String::as_str),Some("Chapter One"));
    assert_eq!(hit.info.get("title").map(String::as_str),Some("Art Book"));
    assert_eq!(hit.info.get("source_href").map(String::as_str),Some("OPS/first.xhtml"));
    assert!(searcher.text_of_segment(hit.segment_id).unwrap().unwrap().contains("green tree"));
    let arabic=searcher.search("رسم شجرة",None,None,10,2.0,None,true).unwrap();
    let hit=arabic.iter().find(|hit|hit.path==book.to_string_lossy()).expect("Arabic EPUB hit");
    assert_eq!(hit.info.get("chapter").map(String::as_str),Some("الفصل الثاني"));
    assert!(searcher.store.db.query_row("SELECT COUNT(*) FROM files WHERE path = ?",[old.to_string_lossy().as_ref()],|r|r.get::<_,i64>(0)).unwrap()==1);
    drop(searcher);
    // Exercise the actual MCP server in isolation, including the exposed chapter and archive href.
    let config=dir.path().join("profile/config/settings.json");
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    std::fs::write(config,serde_json::json!({"roots":[files]}).to_string()).unwrap();
    let mut child=Command::new(env!("CARGO_BIN_EXE_snapx")).args(["mcp", "--index", db.to_str().unwrap()])
        .env_clear().env("HOME",dir.path()).env("SNAPX_ROOT",dir.path().join("profile")).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    let mut input=child.stdin.take().unwrap();
    let mut out=BufReader::new(child.stdout.take().unwrap());
    let mut call=|request:serde_json::Value| {
        writeln!(input,"{request}").unwrap(); input.flush().unwrap();
        let mut line=String::new(); out.read_line(&mut line).unwrap();
        serde_json::from_str::<serde_json::Value>(&line).unwrap()
    };
    call(serde_json::json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}));
    let result=call(serde_json::json!({"jsonrpc":"2.0","id":2,"method":"tools/call",
        "params":{"name":"search","arguments":{"query":"rainbow pencil","kinds":["doc"]}}}));
    let rows=result["result"]["structuredContent"]["results"].as_array().unwrap();
    let row=rows.iter().find(|row|row["path"]==book.to_string_lossy().as_ref()).unwrap();
    assert_eq!(row["chapter"],"Chapter One");
    assert_eq!(row["source_href"],"OPS/first.xhtml");
    assert!(row["place"].as_str().unwrap().contains("Chapter One"));
    let segment=row["segment_id"].as_i64().unwrap();
    let passage=call(serde_json::json!({"jsonrpc":"2.0","id":3,"method":"tools/call",
        "params":{"name":"read_passage","arguments":{"segment_id":segment}}}));
    assert!(passage["result"]["structuredContent"]["text"].as_str().unwrap().contains("green tree"));
    drop(input); assert!(child.wait().unwrap().success());
}

#[test]
fn image_only_epub_is_indexed_and_broken_images_are_reported() {
    let dir=tempfile::tempdir().unwrap();
    let files=dir.path().join("books"); std::fs::create_dir(&files).unwrap();
    let book=files.join("illustrated.epub"); fixture(&book,"picture");
    let broken=files.join("broken.epub"); fixture(&broken,"broken");
    let db=dir.path().join("index");
    let mut writer=indexer(&db);
    writer.sync(&[files]).unwrap();
    writer.run(None,None,&mut ||false,&mut |_|{}).unwrap();
    let (image_id,modality):(i64,String)=writer.store.db.query_row(
        "SELECT s.id, s.modality FROM segments s JOIN files f ON s.file=f.id WHERE f.path=? AND s.modality='image'",
        [book.to_string_lossy().as_ref()],|r|Ok((r.get(0)?,r.get(1)?))).unwrap();
    assert_eq!(modality,"image");
    let (chapter,href,source_modality)=writer.store.chunk_location(image_id).unwrap().unwrap();
    assert_eq!(source_modality,"image");
    assert!(chapter.is_empty());
    assert_eq!(href,"OPS/second.xhtml");
    let detail:String=writer.store.db.query_row("SELECT detail FROM files WHERE path=?",[broken.to_string_lossy().as_ref()],|r|r.get(0)).unwrap();
    assert!(detail.contains("images could not be indexed"),"{detail}");
}

#[test]
fn many_image_pages_are_processed_in_bounded_steps() {
    let dir=tempfile::tempdir().unwrap();
    let files=dir.path().join("books"); std::fs::create_dir(&files).unwrap();
    let book=files.join("many.epub"); fixture(&book,"many");
    let mut writer=indexer(&dir.path().join("index"));
    writer.sync(&[files]).unwrap();
    writer.run(None,None,&mut ||false,&mut |_|{}).unwrap();
    let (count,state):(i64,String)=writer.store.db.query_row("SELECT (SELECT count(*) FROM segments WHERE modality='image'),state FROM files WHERE path=?",[book.to_string_lossy().as_ref()],|r|Ok((r.get(0)?,r.get(1)?))).unwrap();
    assert_eq!(count,8); assert_eq!(state,"partial");
    writer.finish_long_files(&mut ||false,&mut |_|{}).unwrap();
    let count:i64=writer.store.db.query_row("SELECT count(*) FROM segments WHERE modality='image'",[],|r|r.get(0)).unwrap();
    // The second and later scheduled batches must not skip units past the old 40-chunk boundary.
    assert_eq!(count,50);
}

#[test]
fn native_reader_matches_python_on_existing_fixtures() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fixture.epub");
    for mode in ["normal", "multi", "picture", "broken", "many", "traversal"] {
        fixture(&path, mode);
        let output = Command::new("python3").arg("-I").arg("-c").arg(include_str!("../../../tests/reference/epub_reader.py")).arg(&path).output().unwrap();
        let native = snapx::epub::read(&path);
        assert_eq!(native.is_ok(),output.status.success(),"{mode}");
        if let Ok(book) = native {
            let actual = serde_json::json!({"title":book.title,"parts":book.parts.into_iter().map(|p| serde_json::json!({"title":p.title,"href":p.href,"text":p.text,"images":p.images})).collect::<Vec<_>>()});
            assert_eq!(actual, serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap(),"{mode}");
        }
    }
}

#[test]
fn native_reader_keeps_oracle_chunks_locations_and_resume_fingerprint() {
    let dir = tempfile::tempdir().unwrap(); let files = dir.path().join("books"); std::fs::create_dir(&files).unwrap();
    let path = files.join("long.epub");
    let paragraphs = (0..180).map(|i| format!("<p>Paragraph {i}: drawing green branches with a rainbow pencil. تعلم رسم شجرة بالقلم الرصاص.</p>")).collect::<String>();
    let chapter = format!("<h1 id='first chapter'>First &amp; main</h1>{paragraphs}<h2 id='last'>Last chapter</h2><p>Final words.</p>");
    let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
    for (name, content) in [("META-INF/container.xml", "<container><rootfile full-path='OPS/book.opf'/></container>"),
        ("OPS/book.opf", "<package><title>Long Book</title><item id='a' href='chapter.xhtml' media-type='application/xhtml+xml'/><itemref idref='a'/></package>"),
        ("OPS/chapter.xhtml", chapter.as_str())] {
        zip.start_file(name, zip::write::SimpleFileOptions::default()).unwrap(); zip.write_all(content.as_bytes()).unwrap();
    }
    zip.finish().unwrap();
    let oracle = Command::new("python3").args(["-I", "-c", include_str!("../../../tests/reference/epub_reader.py")]).arg(&path).output().unwrap();
    assert!(oracle.status.success());
    let oracle: snapx::epub::Book = serde_json::from_slice(&oracle.stdout).unwrap();
    let expected: Vec<_> = oracle.parts.into_iter().flat_map(|part|
        snapx::docs::chunks(&part.text, 1800, 200, 1000).into_iter().map(move |text| (text, part.title.clone(), part.href.clone()))).collect();
    assert!(expected.len() > 4);
    let db = dir.path().join("index");
    let mut writer = indexer(&db); writer.options.doc_step = 2;
    writer.sync(&[files]).unwrap(); writer.run(None,None,&mut ||false,&mut |_|{}).unwrap();
    let first_ids: Vec<i64> = writer.store.db.prepare("SELECT id FROM segments WHERE kind='chunk' ORDER BY loc").unwrap()
        .query_map([], |row| row.get(0)).unwrap().map(Result::unwrap).collect();
    assert_eq!(first_ids.len(), 2);
    let fingerprint = writer.store.meta("fingerprint").unwrap();
    assert!(fingerprint.is_some()); drop(writer);
    // A new process resumes the stable unit sequence without replacing the already committed chunks.
    let mut writer = indexer(&db); writer.options.doc_step = 2;
    writer.finish_long_files(&mut ||false,&mut |_|{}).unwrap();
    assert_eq!(writer.store.meta("fingerprint").unwrap(), fingerprint);
    let ids: Vec<(i64,f64)> = writer.store.db.prepare("SELECT id,loc FROM segments WHERE kind='chunk' ORDER BY loc").unwrap()
        .query_map([], |row| Ok((row.get(0)?,row.get(1)?))).unwrap().map(Result::unwrap).collect();
    assert_eq!(ids.len(), expected.len());
    assert_eq!(ids.iter().take(2).map(|(id,_)| *id).collect::<Vec<_>>(), first_ids);
    drop(writer);
    let searcher = Searcher::new(Store::open(&db, MAIN_FILE).unwrap(), false).unwrap();
    for (index, ((id, location), (text, chapter, href))) in ids.into_iter().zip(expected).enumerate() {
        assert_eq!(location, (index + 1) as f64);
        assert_eq!(searcher.text_of_segment(id).unwrap().as_deref(), Some(text.as_str()));
        let actual = searcher.store.chunk_location(id).unwrap().unwrap();
        assert_eq!((actual.0, actual.1), (chapter, href));
    }
}
