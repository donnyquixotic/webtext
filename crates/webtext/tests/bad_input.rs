//! Conversion returns, within its output limit, whatever bytes it is given.

use std::error::Error;
use std::fs;

use webtext::{Content, ConvertError, Input, Options, Warning};

const MAX_OUTPUT_BYTES: usize = 2048;
const MUTATIONS_PER_FIXTURE: usize = 20;
/// Elements that nest the converter's handlers: blocks, tables, lists,
/// code and links.
const NESTING: &[u8] = b"<div><table><tr><th>h</th></tr><tr><td><ul><li><pre><a href=\"x\">";
const MAX_NESTING_DEPTH: usize = 32;

/// A xorshift generator, so every run mutates the same way.
struct Seeded(usize);

impl Seeded {
    fn below(&mut self, bound: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % bound.max(1)
    }
}

/// The fixture cut short, with bits flipped, or with deep nesting inserted.
fn mutate(fixture: &[u8], random: &mut Seeded) -> Vec<u8> {
    let at = random.below(fixture.len() + 1);
    match random.below(3) {
        0 => fixture[..at].to_vec(),
        1 => {
            let mut flipped = fixture.to_vec();
            for _ in 0..16 {
                let index = random.below(flipped.len());
                if let Some(byte) = flipped.get_mut(index) {
                    *byte ^= 1 << random.below(8);
                }
            }
            flipped
        }
        _ => {
            let depth = random.below(MAX_NESTING_DEPTH + 1);
            [&fixture[..at], &NESTING.repeat(depth), &fixture[at..]].concat()
        }
    }
}

#[test]
fn mutated_fixtures_convert_within_the_output_limit() -> Result<(), Box<dyn Error>> {
    let mut paths = fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures"))?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<Result<Vec<_>, _>>()?;
    paths.sort();
    let mut random = Seeded(0x9e37_79b9_7f4a_7c15);
    for path in paths {
        let fixture = fs::read(&path)?;
        for _ in 0..MUTATIONS_PER_FIXTURE {
            let bytes = mutate(&fixture, &mut random);
            for content in [Content::Main, Content::Full] {
                let input = Input {
                    bytes: &bytes,
                    media_type: None,
                    base_url: None,
                };
                let options = Options {
                    content,
                    max_output_bytes: MAX_OUTPUT_BYTES,
                };
                let document = webtext::convert(&input, &options)?;
                assert!(
                    document.body.len() <= MAX_OUTPUT_BYTES,
                    "{} bytes from a mutation of {}",
                    document.body.len(),
                    path.display()
                );
            }
        }
    }
    Ok(())
}

fn convert(html: &str) -> Result<webtext::Document, ConvertError> {
    let input = Input {
        bytes: html.as_bytes(),
        media_type: None,
        base_url: None,
    };
    webtext::convert(&input, &Options::default())
}

#[test]
fn nesting_beyond_what_a_browser_keeps_is_an_error_not_a_crash() -> Result<(), Box<dyn Error>> {
    // The parser adds `html` and `body` above the first `div`, and the text
    // is a level below the last.
    let nested = |levels: usize| format!("{}deep", "<div>".repeat(levels));
    assert_eq!(convert(&nested(509))?.body, "deep");
    assert!(matches!(convert(&nested(510)), Err(ConvertError::TooDeep)));
    let far_too_deep = "<b>".repeat(200_000);
    assert!(matches!(convert(&far_too_deep), Err(ConvertError::TooDeep)));
    Ok(())
}

/// Asserts the page converts to text without one pipe table, flagged.
fn assert_left_as_text(html: &str) -> Result<(), Box<dyn Error>> {
    let document = convert(html)?;
    assert!(document.warnings.contains(&Warning::ComplexTable));
    assert!(!document.body.contains('|'), "{:.80}", document.body);
    Ok(())
}

#[test]
fn tables_too_large_to_lay_out_are_left_as_their_text() -> Result<(), Box<dyn Error>> {
    let spanning = format!(
        "<tr>{}</tr>",
        "<td rowspan=65534 colspan=1000>cell</td>".repeat(30)
    );
    assert_left_as_text(&format!("<table>{}</table>", spanning.repeat(300)))?;
    // One wide row, and thousands of rows to pad to its width.
    let ragged = format!("<table><tr>{}{}", "<td>".repeat(5000), "<tr>".repeat(5000));
    assert_left_as_text(&ragged)?;
    let with_header = format!(
        "<table><tr>{}{}",
        "<th>head".repeat(5000),
        "<tr><td>cell".repeat(5000)
    );
    assert_left_as_text(&with_header)
}

#[test]
fn the_tables_of_one_page_share_what_may_be_laid_out() -> Result<(), Box<dyn Error>> {
    let table = format!("<table>{}<td colspan=1000>cell</table>", "<tr>".repeat(100));
    let page = table.repeat(40);
    let input = Input {
        bytes: page.as_bytes(),
        media_type: None,
        base_url: None,
    };
    let options = Options {
        max_output_bytes: usize::MAX,
        ..Options::default()
    };
    let document = webtext::convert(&input, &options)?;
    assert!(document.warnings.contains(&Warning::ComplexTable));
    // Each table is 100 rows of 1,000 columns, so twenty fit in what a
    // page may claim.
    assert_eq!(document.body.matches("| cell |").count(), 20);
    Ok(())
}
