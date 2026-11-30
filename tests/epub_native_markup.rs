#[path = "../src/epub_native_markup.rs"]
mod markup;
use std::process::Command;

#[test]
fn package_xml_rejects_dtd_and_unknown_entities() {
    assert!(markup::validate_xml(br#"<package><title>One &amp; Two</title></package>"#).is_ok());
    for bad in [br#"<!DOCTYPE a [<!ENTITY x "test">]><a>&x;</a>"#.as_slice(), br#"<a>&unknown;</a>"#, br#"<a><b></a>"#] {
        assert!(markup::validate_xml(bad).is_err());
    }
}

#[test]
fn sections_match_existing_python_for_representative_html() {
    let html = "<html><head><title>hidden</title></head><body><h1 id='one'>الفصل &amp; One</h1><p>First<br>line</p><script>hidden evil</script><h2 id='two'>Next</h2><p>Second</p><img src='picture.png'/></body></html>";
    let source = include_str!("reference/epub_reader.py");
    let parser = source.split("\ntry:\n    if len(sys.argv)").next().unwrap();
    let script = format!("{parser}\np=Content(); p.feed(sys.argv[1]); p.close(); p.finish_section(); print(json.dumps(p.sections,ensure_ascii=False))\n");
    let out = Command::new("python3").args(["-I", "-c", &script, html]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let expected: Vec<(String, String, String, Vec<String>)> = serde_json::from_slice(&out.stdout).unwrap();
    let actual: Vec<_> = markup::sections(html).unwrap().into_iter().map(|s| (s.title,s.anchor,s.text,s.images)).collect();
    assert_eq!(actual, expected);
}
#[test]
fn xml_rejects_unknown_entities_in_attributes() {
    assert!(markup::validate_xml(b"<package href='&unknown;'/>").is_err());
    assert!(markup::validate_xml(b"<package href='a&amp;b'/>").is_ok());
}

#[test]
fn package_xml_keeps_elementtree_well_formedness_checks() {
    for malformed in ["<a/><b/>", "before<a/>", "<a/>after", "<a>&#0;</a>", "<a>\0</a>",
        "<a><unknown:b/></a>", "<a unknown:attr='x'/>", "<a attr='&#0;'/>", "<a><?xml version='1.0'?></a>", ""] {
        assert!(markup::validate_xml(malformed.as_bytes()).is_err(), "{malformed:?}");
    }
    assert!(markup::validate_xml(b"<a xmlns:x='urn:x'><x:b x:href='safe'/></a>").is_ok());
}

#[test]
fn uncommon_html_keeps_the_existing_section_and_image_semantics() {
    let cases = [
        "<h1>A</h1><script>if (a < b) { hidden = '</nav>'; }</script><p>Visible</p>",
        "<h1>A</h1><style>.a:before { content: '</head>'; }</style><p>Visible</p>",
        "<h1 id='first' id='last'>Title</h1><p>Body</p>",
        "<image href='fallback.png' src='preferred.png'/>",
        "<img src='' href='fallback.png'/>",
        "<img src='first.png' src='last.png'/>",
        "<p>A\u{2028}B\u{85}C\u{b}D\u{c}E\rF\r\nG</p>",
        "<p>A\u{1c}B\u{1d}C\u{1e}D\u{1f}E</p>",
        "<p>A\0B</p>",
        "<h1>Heading<br/>End</h1><p>Text &notit; &amp nosemicolon</p>",
        "<h1/>Intro<p>First</p><h2 id='second'/>Second",
        "<p>Text</", "<p>Text<", "<p>Text<!-- unfinished", "<p>Text&unknown;",
        "<head><nav>hidden</head>still hidden</nav><p>visible</p>",
        "<p>&#13;&#10;&#x2028;line</p>",
        "<p>A&#11;B&#x1c;C&#x7f;D&#xfffe;E&#x10ffff;F&#0;G</p>",
        "<h1 id='a&copyyear'>Title</h1><img src='a&notit;.png'/><img src='a&amp;notit;.png'/>",
        "\u{feff}<p>Text</p>",
    ];
    let source = include_str!("reference/epub_reader.py");
    let parser = source.split("\ntry:\n    if len(sys.argv)").next().unwrap();
    let script = format!("{parser}\nall=[]\nfor html in json.loads(sys.stdin.read()):\n p=Content(); p.feed(html); p.close(); p.finish_section(); all.append(p.sections)\nprint(json.dumps(all,ensure_ascii=False))\n");
    use std::io::Write;
    let mut child = Command::new("python3").args(["-I", "-c", &script])
        .stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(serde_json::to_string(&cases).unwrap().as_bytes()).unwrap();
    let output = child.wait_with_output().unwrap(); assert!(output.status.success());
    let expected: Vec<Vec<(String,String,String,Vec<String>)>> = serde_json::from_slice(&output.stdout).unwrap();
    let mut differences = Vec::new();
    for (case, expected) in cases.into_iter().zip(expected) {
        let actual: Vec<_> = markup::sections(case).unwrap().into_iter().map(|s|(s.title,s.anchor,s.text,s.images)).collect();
        if actual != expected { differences.push(format!("{case:?}\nexpected {expected:?}\nactual {actual:?}")); }
    }
    assert!(differences.is_empty(), "{}", differences.join("\n"));
}
