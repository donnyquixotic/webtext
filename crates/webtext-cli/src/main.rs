//! The `webtext` command.

use std::io::{self, Read, Write};
use std::process::ExitCode;

use clap::{Parser, Subcommand, ValueEnum};
use webtext::{ConvertError, Document, Input, Options, Url, Warning};

/// Standard input could not be read.
const EXIT_INVALID_INPUT: u8 = 2;
/// The input is not HTML, Markdown or plain text.
const EXIT_UNSUPPORTED_MEDIA: u8 = 5;
/// The command itself failed.
const EXIT_INTERNAL: u8 = 7;

/// Web documents as Markdown.
#[derive(Parser)]
#[command(version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Convert the document on standard input to Markdown on standard output.
    Convert {
        /// The URL the document came from, which its relative links resolve
        /// against.
        #[arg(long, value_name = "URL")]
        base_url: Option<Url>,
        /// The document's `Content-Type`, such as `text/html; charset=utf-8`;
        /// without it the document is HTML.
        #[arg(long, value_name = "TYPE")]
        media_type: Option<String>,
        /// Which part of an HTML page to convert.
        #[arg(long, value_enum, default_value_t = ContentArg::Main)]
        content: ContentArg,
        /// The most bytes of Markdown to write; a longer document is cut at a
        /// paragraph.
        #[arg(long, value_name = "N", default_value_t = Options::default().max_output_bytes)]
        max_bytes: usize,
    },
}

/// The values of `--content`.
#[derive(Clone, Copy, ValueEnum)]
enum ContentArg {
    /// The page's marked main content, else the body without its navigation.
    Main,
    /// Everything in the body.
    Full,
}

impl From<ContentArg> for webtext::Content {
    fn from(content: ContentArg) -> Self {
        match content {
            ContentArg::Main => Self::Main,
            ContentArg::Full => Self::Full,
        }
    }
}

/// Why the command failed, with the exit status it maps to.
#[derive(Debug)]
enum Failure {
    Input(io::Error),
    Convert(ConvertError),
    Output(io::Error),
}

impl Failure {
    const fn exit_code(&self) -> u8 {
        match self {
            Self::Input(_) => EXIT_INVALID_INPUT,
            Self::Convert(ConvertError::UnsupportedMedia(_)) => EXIT_UNSUPPORTED_MEDIA,
            Self::Convert(ConvertError::Converter(_)) | Self::Output(_) => EXIT_INTERNAL,
        }
    }

    fn message(&self) -> String {
        match self {
            Self::Input(error) => format!("standard input could not be read: {error}"),
            Self::Convert(error) => error.to_string(),
            Self::Output(error) => format!("standard output could not be written: {error}"),
        }
    }
}

fn main() -> ExitCode {
    let Cli { command } = Cli::parse();
    let outcome = match command {
        Command::Convert {
            base_url,
            media_type,
            content,
            max_bytes,
        } => convert(
            base_url.as_ref(),
            media_type.as_deref(),
            Options {
                content: content.into(),
                // The newline that ends a document counts toward the limit.
                max_output_bytes: max_bytes.saturating_sub(1),
            },
        ),
    };
    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(failure) => {
            // Nothing is left to report to if standard error is closed too.
            let _ = writeln!(io::stderr().lock(), "webtext: {}", failure.message());
            ExitCode::from(failure.exit_code())
        }
    }
}

fn convert(
    base_url: Option<&Url>,
    media_type: Option<&str>,
    options: Options,
) -> Result<(), Failure> {
    let mut bytes = Vec::new();
    io::stdin()
        .lock()
        .read_to_end(&mut bytes)
        .map_err(Failure::Input)?;
    let input = Input {
        bytes: &bytes,
        media_type,
        base_url,
    };
    let document = webtext::convert(&input, &options).map_err(Failure::Convert)?;
    write(&document)
}

/// Writes the body, if any, as lines on standard output and each warning on
/// standard error.
fn write(document: &Document) -> Result<(), Failure> {
    if !document.body.is_empty() {
        writeln!(io::stdout().lock(), "{}", document.body).map_err(Failure::Output)?;
    }
    let mut stderr = io::stderr().lock();
    for warning in &document.warnings {
        let detail = if *warning == Warning::OutputTruncated {
            format!(" ({} bytes left out)", document.omitted_bytes)
        } else {
            String::new()
        };
        // A warning that cannot be shown does not undo the document written.
        let _ = writeln!(stderr, "webtext: warning: {warning}{detail}");
    }
    Ok(())
}
