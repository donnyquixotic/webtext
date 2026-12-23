//! The webtext benchmark.
//!
//! `cargo run --release -- fetch` stores each page of `corpus.json` in
//! `pages/`: what `webtext::fetch` receives, and the HTML a browser-style
//! request receives, for the baselines. `cargo run --release -- run` converts
//! every page with webtext (`main` and `full`) and each baseline at its
//! defaults, and reports the facts found, the output size and any script or
//! style text that leaked. `cargo run --release -- misses` lists each fact
//! webtext `main` misses.

use std::error::Error;
use std::fs;
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use webtext::{Content, Input, Limits, Options, Url};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const PAGES: &str = "pages";
const TOOLS: [&str; 5] = [
    "webtext main",
    "webtext full",
    "htmd",
    "html-to-markdown-rs",
    "fast_html2md",
];

#[derive(Deserialize)]
struct Page {
    id: String,
    group: String,
    url: String,
    facts: Vec<Fact>,
}

/// Something a correct conversion of the page contains.
#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Fact {
    /// A line of code, as text.
    Code(String),
    /// A heading's text, on a Markdown heading line.
    Heading(String),
    /// A table cell beside its row label, on one line.
    Row(String, String),
    /// A link's absolute target, as a link destination.
    Link(String),
}

/// What `webtext::fetch` received besides the body.
#[derive(Serialize, Deserialize)]
struct Fetched {
    content_type: Option<String>,
    final_url: String,
    body_cut: bool,
}

fn main() -> Result<()> {
    let corpus: Vec<Page> = serde_json::from_str(&fs::read_to_string("corpus.json")?)?;
    match std::env::args().nth(1).as_deref() {
        Some("fetch") => fetch(&corpus),
        Some("run") => run(&corpus),
        Some("misses") => misses(&corpus),
        _ => Err("usage: webtext-bench fetch | run | misses".into()),
    }
}

fn fetch(corpus: &[Page]) -> Result<()> {
    fs::create_dir_all(PAGES)?;
    let limits = Limits {
        timeout: Duration::from_secs(60),
        allow_private: false,
    };
    let agent = ureq::Agent::new_with_config(
        ureq::Agent::config_builder()
            .user_agent("Mozilla/5.0 (X11; Linux x86_64) webtext-bench")
            .accept("text/html,application/xhtml+xml;q=0.9,*/*;q=0.8")
            .timeout_global(Some(Duration::from_secs(60)))
            .build(),
    );
    for page in corpus {
        let path = Path::new(PAGES).join(&page.id);
        match webtext::fetch(&webtext::Url::parse(&page.url)?, &limits) {
            Ok(fetched) => {
                fs::write(path.with_extension("webtext"), &fetched.bytes)?;
                let meta = Fetched {
                    content_type: fetched.content_type.clone(),
                    final_url: fetched.final_url.to_string(),
                    body_cut: fetched.body_cut,
                };
                fs::write(
                    path.with_extension("json"),
                    serde_json::to_vec_pretty(&meta)?,
                )?;
            }
            Err(error) => eprintln!("{}: webtext: {error}", page.id),
        }
        let html = agent.get(&page.url).call().and_then(|mut response| {
            response
                .body_mut()
                .with_config()
                .limit(32 << 20)
                .read_to_vec()
        });
        match html {
            Ok(html) => fs::write(path.with_extension("html"), html)?,
            Err(error) => eprintln!("{}: html: {error}", page.id),
        }
        eprintln!("{}: fetched", page.id);
    }
    Ok(())
}

/// One tool's result on one page.
struct Outcome {
    facts: usize,
    bytes: usize,
    leaked: bool,
}

fn run(corpus: &[Page]) -> Result<()> {
    let mut totals: [(usize, Vec<usize>, usize); TOOLS.len()] =
        std::array::from_fn(|_| (0, Vec::new(), 0));
    // The same facts, split by whether webtext converted HTML or was served Markdown or text.
    let mut by_input = [[0_usize; TOOLS.len()]; 2];
    let mut facts_by_input = [0_usize; 2];
    let mut all_facts = 0;
    println!("| page | group | facts | {} |", TOOLS.join(" | "));
    println!("| --- | --- | --- |{}", " --- |".repeat(TOOLS.len()));
    for page in corpus {
        let path = Path::new(PAGES).join(&page.id);
        let html = String::from_utf8_lossy(&fs::read(path.with_extension("html"))?).into_owned();
        let hidden = hidden_lines(&html)?;
        let outputs = outputs(&path, &html)?;
        all_facts += page.facts.len();
        let meta: Fetched = serde_json::from_slice(&fs::read(path.with_extension("json"))?)?;
        let served = usize::from(
            !meta
                .content_type
                .as_deref()
                .unwrap_or("text/html")
                .starts_with("text/html"),
        );
        facts_by_input[served] += page.facts.len();
        let mut cells = Vec::new();
        for (index, output) in outputs.iter().enumerate() {
            let outcome = Outcome {
                facts: page.facts.iter().filter(|fact| found(fact, output)).count(),
                bytes: output.len(),
                leaked: leaked(&hidden, output),
            };
            totals[index].0 += outcome.facts;
            by_input[served][index] += outcome.facts;
            totals[index].1.push(outcome.bytes);
            totals[index].2 += usize::from(outcome.leaked);
            cells.push(format!(
                "{}/{} {}k{}",
                outcome.facts,
                page.facts.len(),
                outcome.bytes / 1024,
                if outcome.leaked { " leak" } else { "" }
            ));
        }
        println!(
            "| {} | {} | {} | {} |",
            page.id,
            page.group,
            page.facts.len(),
            cells.join(" | ")
        );
    }
    println!();
    println!("| tool | facts | share | median bytes | pages leaking |");
    println!("| --- | --- | --- | --- | --- |");
    for (tool, (facts, mut bytes, leaks)) in TOOLS.iter().zip(totals) {
        bytes.sort_unstable();
        let median = median(&bytes);
        let share = facts as f64 * 100.0 / all_facts as f64;
        println!("| {tool} | {facts}/{all_facts} | {share:.1}% | {median} | {leaks} |");
    }
    println!();
    println!("| tool | webtext converted HTML | webtext was served Markdown or text |");
    println!("| --- | --- | --- |");
    for (index, tool) in TOOLS.iter().enumerate() {
        let share =
            |input: usize| by_input[input][index] as f64 * 100.0 / facts_by_input[input] as f64;
        println!(
            "| {tool} | {}/{} {:.1}% | {}/{} {:.1}% |",
            by_input[0][index],
            facts_by_input[0],
            share(0),
            by_input[1][index],
            facts_by_input[1],
            share(1)
        );
    }
    Ok(())
}

/// Each tool's Markdown for one page, in the order of `TOOLS`.
fn outputs(path: &Path, html: &str) -> Result<Vec<String>> {
    let bytes = fs::read(path.with_extension("webtext"))?;
    let meta: Fetched = serde_json::from_slice(&fs::read(path.with_extension("json"))?)?;
    let base = Url::parse(&meta.final_url)?;
    let input = Input {
        bytes: &bytes,
        media_type: meta.content_type.as_deref(),
        base_url: Some(&base),
    };
    let mut outputs = Vec::new();
    for content in [Content::Main, Content::Full] {
        let options = Options {
            content,
            ..Options::default()
        };
        outputs.push(webtext::convert(&input, &options)?.body);
    }
    outputs.push(htmd::convert(html)?);
    outputs.push(
        html_to_markdown_rs::convert(html, None)?
            .content
            .unwrap_or_default(),
    );
    outputs.push(html2md::rewrite_html(html, false));
    Ok(outputs)
}

/// Lines of script and style text the page shows nowhere else, so that
/// finding one in an output means it leaked. A line needs a letter or digit:
/// punctuation alone could be the output's own Markdown.
fn hidden_lines(html: &str) -> Result<Vec<String>> {
    let tree = htmd::HtmlToMarkdown::new().html_to_tree(html)?;
    let (mut hidden, mut shown) = (String::new(), String::new());
    tree.root().find(|node| {
        if let Some(text) = node.text() {
            let code = node
                .parent()
                .is_some_and(|parent| matches!(parent.tag_name(), Some("script" | "style")));
            // Highlighted code splits a line into a node per token, so shown
            // text joins without a break; each script is one node.
            if code {
                hidden.push_str(&text);
                hidden.push('\n');
            } else {
                shown.push_str(&text);
            }
        }
        false
    });
    let shown = normalize(&shown);
    Ok(hidden
        .lines()
        .map(|line| normalize(line.trim()))
        .filter(|line| line.chars().any(char::is_alphanumeric) && !shown.contains(line.as_str()))
        .collect())
}

/// Whether the output holds a hidden line, read past its Markdown escapes.
fn leaked(hidden: &[String], output: &str) -> bool {
    let output = normalize(output);
    hidden.iter().any(|line| output.contains(line.as_str()))
}

/// The median of sorted sizes: the mean of the middle two for an even count.
fn median(sorted: &[usize]) -> usize {
    match sorted.len() {
        0 => 0,
        len if len % 2 == 0 => (sorted[len / 2 - 1] + sorted[len / 2]) / 2,
        len => sorted[len / 2],
    }
}

fn found(fact: &Fact, output: &str) -> bool {
    let output = normalize(output);
    match fact {
        Fact::Code(line) => output.contains(&normalize(line)),
        Fact::Heading(text) => {
            let text = normalize(text);
            output
                .lines()
                .any(|line| line.trim_start().starts_with('#') && line.contains(&text))
        }
        Fact::Row(label, cell) => {
            let (label, cell) = (normalize(label), normalize(cell));
            // The cell must match outside the label, which may contain it.
            output
                .lines()
                .any(|line| line.contains(&label) && line.replacen(&label, "", 1).contains(&cell))
        }
        // The destination must end where the target does.
        Fact::Link(target) => ["(", "<", "]: "].iter().any(|lead| {
            let destination = format!("{lead}{target}");
            output.match_indices(&destination).any(|(at, _)| {
                output[at + destination.len()..]
                    .chars()
                    .next()
                    .is_none_or(|next| matches!(next, ')' | '>' | ' ' | '\n'))
            })
        }),
    }
}

/// Markdown with its backslash escapes undone and runs of spaces collapsed,
/// so converters that escape differently compare alike.
fn normalize(text: &str) -> String {
    let mut normalized = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut space = false;
    while let Some(character) = chars.next() {
        if character == '\\' && chars.peek().is_some_and(char::is_ascii_punctuation) {
            continue;
        }
        if character == ' ' || character == '\t' || character == '\u{a0}' {
            if !space {
                normalized.push(' ');
            }
            space = true;
            continue;
        }
        space = false;
        normalized.push(character);
    }
    normalized
}

/// Each fact webtext `main` misses, and how many baselines found it.
fn misses(corpus: &[Page]) -> Result<()> {
    for page in corpus {
        let path = Path::new(PAGES).join(&page.id);
        let html = String::from_utf8_lossy(&fs::read(path.with_extension("html"))?).into_owned();
        let outputs = outputs(&path, &html)?;
        for fact in &page.facts {
            if !found(fact, &outputs[0]) {
                let baselines = outputs[2..]
                    .iter()
                    .filter(|output| found(fact, output))
                    .count();
                println!("{} | {} | baselines {baselines}/3", page.id, describe(fact));
            }
        }
    }
    Ok(())
}

fn describe(fact: &Fact) -> String {
    match fact {
        Fact::Code(text) => format!("code {text:?}"),
        Fact::Heading(text) => format!("heading {text:?}"),
        Fact::Row(label, cell) => format!("row {label:?} {cell:?}"),
        Fact::Link(target) => format!("link {target}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_needs_its_cell_outside_the_label() {
        let fact = Fact::Row("BLOB no datatype specified".into(), "BLOB".into());
        assert!(!found(&fact, "| BLOB no datatype specified | |"));
        assert!(found(&fact, "| BLOB no datatype specified | BLOB |"));
    }

    #[test]
    fn a_link_needs_its_whole_destination() {
        let fact = Fact::Link("https://example.com/index.html".into());
        assert!(!found(&fact, "[a](https://example.com/index.html.bak)"));
        assert!(found(&fact, "[a](https://example.com/index.html)"));
        assert!(found(&fact, "[a]: https://example.com/index.html"));
    }

    #[test]
    fn a_short_or_escaped_script_line_is_a_leak() -> Result<()> {
        let hidden = hidden_lines("<p>Text.</p><script>alert(1)\nlet a_b = 1;</script>")?;
        assert!(leaked(&hidden, "Text.\n\nalert(1)"));
        assert!(leaked(&hidden, "Text.\n\nlet a\\_b = 1;"));
        assert!(!leaked(&hidden, "Text."));
        Ok(())
    }

    #[test]
    fn script_text_the_page_also_shows_is_not_a_leak() -> Result<()> {
        let hidden = hidden_lines(
            "<pre><span>}</span> <span>else</span> {</pre><script>} else {\n})();</script>",
        )?;
        assert!(hidden.is_empty());
        Ok(())
    }

    #[test]
    fn an_even_count_has_the_mean_of_the_middle_two_as_median() {
        assert_eq!(median(&[1, 2, 4, 9]), 3);
        assert_eq!(median(&[1, 2, 9]), 2);
    }
}
