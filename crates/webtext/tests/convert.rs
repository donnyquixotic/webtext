//! Conversion as a caller sees it, pinned by small hand-written fixtures.

use std::error::Error;

use webtext::{Content, ConvertError, Document, Input, Options, Representation, Url, Warning};

type TestResult = Result<(), Box<dyn Error>>;

fn convert(
    bytes: &[u8],
    media_type: Option<&str>,
    content: Content,
) -> Result<Document, ConvertError> {
    let input = Input {
        bytes,
        media_type,
        base_url: None,
    };
    webtext::convert(&input, &Options { content })
}

/// A document as a snapshot: what a caller learns about it, then its body.
fn render(document: &Document) -> String {
    format!(
        "title: {:?}\ncontent: {:?}\nwarnings: {:?}\n\n{}\n",
        document.title, document.content, document.warnings, document.body
    )
}

fn snapshot(name: &str, content: Content) -> Result<String, Box<dyn Error>> {
    snapshot_at(name, content, None)
}

/// A fixture converted as if fetched from `base_url`.
fn snapshot_at(
    name: &str,
    content: Content,
    base_url: Option<&str>,
) -> Result<String, Box<dyn Error>> {
    let path = format!("{}/tests/fixtures/{name}.html", env!("CARGO_MANIFEST_DIR"));
    let bytes = std::fs::read(path)?;
    let base_url = base_url.map(Url::parse).transpose()?;
    let input = Input {
        bytes: &bytes,
        media_type: None,
        base_url: base_url.as_ref(),
    };
    Ok(render(&webtext::convert(&input, &Options { content })?))
}

#[test]
fn main_element_without_its_navigation() -> TestResult {
    insta::assert_snapshot!(snapshot("main_element", Content::Main)?);
    Ok(())
}

#[test]
fn full_content_is_the_whole_body() -> TestResult {
    insta::assert_snapshot!(snapshot("main_element", Content::Full)?);
    Ok(())
}

#[test]
fn role_main() -> TestResult {
    insta::assert_snapshot!(snapshot("role_main", Content::Main)?);
    Ok(())
}

#[test]
fn a_single_article_is_the_main_content() -> TestResult {
    insta::assert_snapshot!(snapshot("single_article", Content::Main)?);
    Ok(())
}

#[test]
fn two_articles_leave_main_content_unmarked() -> TestResult {
    insta::assert_snapshot!(snapshot("two_articles", Content::Main)?);
    Ok(())
}

#[test]
fn code_styling_and_embedded_documents_leave_no_text() -> TestResult {
    insta::assert_snapshot!(snapshot("never_text", Content::Full)?);
    Ok(())
}

#[test]
fn a_script_only_shell_is_flagged() -> TestResult {
    insta::assert_snapshot!(snapshot("js_shell", Content::Main)?);
    Ok(())
}

#[test]
fn a_pre_without_code_is_a_code_block_of_its_text() -> TestResult {
    insta::assert_snapshot!(snapshot("pre_without_code", Content::Main)?);
    Ok(())
}

#[test]
fn a_code_block_takes_its_language_from_a_class() -> TestResult {
    insta::assert_snapshot!(snapshot("code_languages", Content::Main)?);
    Ok(())
}

#[test]
fn a_fence_is_longer_than_the_backticks_inside() -> TestResult {
    insta::assert_snapshot!(snapshot("code_backticks", Content::Main)?);
    Ok(())
}

#[test]
fn a_table_with_a_header_is_a_pipe_table() -> TestResult {
    insta::assert_snapshot!(snapshot("table_simple", Content::Main)?);
    Ok(())
}

#[test]
fn a_spanning_cell_is_written_once_in_its_first_position() -> TestResult {
    insta::assert_snapshot!(snapshot("table_spanning", Content::Main)?);
    Ok(())
}

#[test]
fn a_table_in_a_cell_is_written_as_its_text() -> TestResult {
    insta::assert_snapshot!(snapshot("table_nested", Content::Main)?);
    Ok(())
}

#[test]
fn a_table_without_a_header_is_written_as_its_content() -> TestResult {
    insta::assert_snapshot!(snapshot("table_layout", Content::Main)?);
    Ok(())
}

#[test]
fn links_and_images_resolve_against_the_base_url() -> TestResult {
    let base = Some("https://docs.example.org/guide/start.html");
    insta::assert_snapshot!(snapshot_at("links", Content::Main, base)?);
    Ok(())
}

#[test]
fn without_a_base_url_links_stay_as_written() -> TestResult {
    insta::assert_snapshot!(snapshot("links", Content::Main)?);
    Ok(())
}

#[test]
fn a_base_href_wins_over_the_base_url() -> TestResult {
    let base = Some("https://docs.example.org/guide/start.html");
    insta::assert_snapshot!(snapshot_at("base_href", Content::Main, base)?);
    Ok(())
}

#[test]
fn main_content_inside_never_text_elements_is_not_selected() -> TestResult {
    let html = b"<object><main>Fallback</main></object><main><p>The story.</p></main>";
    let document = convert(html, None, Content::Main)?;
    assert_eq!(document.body, "The story.");
    Ok(())
}

#[test]
fn only_a_meta_element_declares_a_charset() -> TestResult {
    let spaced = b"<meta charset = \"windows-1252\"><p>r\xe9sum\xe9</p>";
    assert_eq!(convert(spaced, None, Content::Full)?.body, "résumé");
    for undeclared in [
        b"<!-- <meta charset=\"windows-1252\"> --><p>r\xc3\xa9sum\xc3\xa9</p>".as_slice(),
        b"<meta name=\"description\" content=\"charset=windows-1252\"><p>r\xc3\xa9sum\xc3\xa9</p>",
    ] {
        let document = convert(undeclared, None, Content::Full)?;
        assert_eq!(document.body, "résumé");
        assert_eq!(document.warnings, []);
    }
    Ok(())
}

#[test]
fn a_script_inside_a_pre_leaves_no_text() -> TestResult {
    let html = b"<pre>keep<script>secret()</script>this</pre>";
    assert_eq!(
        convert(html, None, Content::Full)?.body,
        "```\nkeepthis\n```"
    );
    Ok(())
}

#[test]
fn row_spans_stop_at_their_row_group() -> TestResult {
    let html = b"<table><thead><tr><th>A</th><th>B</th></tr></thead>\
        <tbody><tr><td rowspan=\"0\">X</td><td>1</td></tr><tr><td>2</td></tr></tbody>\
        <tbody><tr><td rowspan=\"5\">Y</td><td>3</td></tr></tbody>\
        <tbody><tr><td>4</td><td>5</td></tr></tbody></table>";
    let document = convert(html, None, Content::Full)?;
    assert_eq!(
        document.body,
        "| A | B |\n| --- | --- |\n| X | 1 |\n|  | 2 |\n| Y | 3 |\n| 4 | 5 |"
    );
    assert_eq!(document.warnings, [Warning::ComplexTable]);
    Ok(())
}

#[test]
fn a_linked_card_is_one_link() -> TestResult {
    let html = b"<a href=\"/docs\"><h2>Install</h2><p>Get started.</p></a>";
    assert_eq!(
        convert(html, None, Content::Full)?.body,
        "[Install Get started.](/docs)"
    );
    Ok(())
}

/// "résumé" in windows-1252 is "r\xe9sum\xe9".
#[test]
fn windows_1252_declared_three_ways() -> TestResult {
    let declarations = [
        (b"<p>r\xe9sum\xe9</p>".as_slice(), Some("text/html; charset=windows-1252")),
        (b"<meta charset=\"windows-1252\"><p>r\xe9sum\xe9</p>", None),
        (
            b"<meta http-equiv=\"Content-Type\" content=\"text/html; charset=windows-1252\"><p>r\xe9sum\xe9</p>",
            None,
        ),
    ];
    for (bytes, media_type) in declarations {
        let document = convert(bytes, media_type, Content::Full)?;
        assert_eq!(document.body, "résumé");
        assert_eq!(document.warnings, []);
    }
    Ok(())
}

#[test]
fn the_media_type_charset_wins_over_meta_and_a_byte_order_mark_over_both() -> TestResult {
    let meta_says_utf8 = b"<meta charset=utf-8><p>r\xe9sum\xe9</p>";
    let document = convert(
        meta_says_utf8,
        Some("text/html; charset=windows-1252"),
        Content::Full,
    )?;
    assert_eq!(document.body, "résumé");

    let with_bom = b"\xef\xbb\xbf<p>r\xc3\xa9sum\xc3\xa9</p>";
    let document = convert(
        with_bom,
        Some("text/html; charset=windows-1252"),
        Content::Full,
    )?;
    assert_eq!(document.body, "résumé");
    Ok(())
}

#[test]
fn undecodable_bytes_become_replacement_characters() -> TestResult {
    let document = convert(b"<p>r\xe9sum\xe9</p>", None, Content::Full)?;
    assert_eq!(document.body, "r\u{fffd}sum\u{fffd}");
    assert_eq!(document.warnings, [Warning::EncodingLoss]);
    Ok(())
}

#[test]
fn markdown_and_plain_text_pass_through() -> TestResult {
    for (media_type, representation) in [
        (
            "text/markdown; charset=utf-8",
            Representation::NativeMarkdown,
        ),
        ("text/plain", Representation::PlainText),
    ] {
        let document = convert(
            b"# Title\n\n<b>not html</b>",
            Some(media_type),
            Content::Main,
        )?;
        assert_eq!(document.body, "# Title\n\n<b>not html</b>");
        assert_eq!(document.representation, representation);
        assert_eq!(document.content, None);
        assert_eq!(document.warnings, []);
    }
    Ok(())
}

#[test]
fn other_media_types_are_refused() {
    let input = Input {
        bytes: b"%PDF-1.7",
        media_type: Some("application/pdf"),
        base_url: None,
    };
    let error = webtext::convert(&input, &Options::default()).unwrap_err();
    assert!(
        matches!(error, ConvertError::UnsupportedMedia(media_type) if media_type == "application/pdf")
    );
}
