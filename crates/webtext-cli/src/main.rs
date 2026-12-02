//! The `webtext` command.

use std::io::{self, Read, Write};
use std::process::ExitCode;
use std::time::Duration;

use clap::{Args, Parser, Subcommand, ValueEnum};
use webtext::{ConvertError, Document, FetchError, Input, Limits, Options, Url, Warning};

/// A bad URL, or standard input could not be read.
const EXIT_INVALID_INPUT: u8 = 2;
/// A scheme, address or redirect the fetch rules refuse.
const EXIT_POLICY_DENIED: u8 = 3;
/// The fetch failed: the connection, or a status outside 2xx.
const EXIT_FETCH_FAILED: u8 = 4;
/// The input is not HTML, Markdown or plain text.
const EXIT_UNSUPPORTED_MEDIA: u8 = 5;
/// The fetch's time limit passed.
const EXIT_TIMEOUT: u8 = 6;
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
        #[command(flatten)]
        output: OutputArgs,
    },
    /// Fetch one http or https URL and write it as Markdown on standard
    /// output.
    Fetch {
        /// The URL to fetch.
        url: String,
        #[command(flatten)]
        output: OutputArgs,
        /// The seconds the whole fetch may take.
        #[arg(long, value_name = "SECONDS", default_value_t = Limits::default().timeout.as_secs())]
        timeout: u64,
        /// Allow loopback, private and other local addresses, as for a
        /// developer's own server.
        #[arg(long)]
        allow_private: bool,
    },
}

/// What both commands write, and how much of it.
#[derive(Args)]
struct OutputArgs {
    /// Which part of an HTML page to convert.
    #[arg(long, value_enum, default_value_t = ContentArg::Main)]
    content: ContentArg,
    /// The most bytes of Markdown to write; a longer document is cut at a
    /// paragraph.
    #[arg(long, value_name = "N", default_value_t = Options::default().max_output_bytes)]
    max_bytes: usize,
}

impl OutputArgs {
    fn options(&self) -> Options {
        Options {
            content: self.content.into(),
            // The newline that ends a document counts toward the limit.
            max_output_bytes: self.max_bytes.saturating_sub(1),
        }
    }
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
    Fetch(FetchError),
    Convert(ConvertError),
    Output(io::Error),
}

impl Failure {
    const fn exit_code(&self) -> u8 {
        match self {
            Self::Input(_) | Self::Fetch(FetchError::InvalidUrl { .. }) => EXIT_INVALID_INPUT,
            Self::Fetch(
                FetchError::Scheme { .. }
                | FetchError::Credentials { .. }
                | FetchError::PrivateAddress { .. }
                | FetchError::Downgrade { .. }
                | FetchError::TooManyRedirects { .. },
            ) => EXIT_POLICY_DENIED,
            Self::Fetch(FetchError::Http { .. } | FetchError::Network { .. }) => EXIT_FETCH_FAILED,
            Self::Fetch(FetchError::Timeout { .. }) => EXIT_TIMEOUT,
            Self::Convert(ConvertError::UnsupportedMedia(_)) => EXIT_UNSUPPORTED_MEDIA,
            Self::Convert(ConvertError::Converter(_)) | Self::Output(_) => EXIT_INTERNAL,
        }
    }

    fn message(&self) -> String {
        match self {
            Self::Input(error) => format!("standard input could not be read: {error}"),
            Self::Fetch(error @ FetchError::PrivateAddress { .. }) => {
                format!("{error}; --allow-private allows it")
            }
            Self::Fetch(error) => error.to_string(),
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
            output,
        } => convert(base_url.as_ref(), media_type.as_deref(), output.options()),
        Command::Fetch {
            url,
            output,
            timeout,
            allow_private,
        } => {
            let limits = Limits {
                timeout: Duration::from_secs(timeout),
                allow_private,
            };
            fetch(&url, &limits, output.options())
        }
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

fn fetch(url: &str, limits: &Limits, options: Options) -> Result<(), Failure> {
    let fetched = webtext::fetch(url, limits).map_err(Failure::Fetch)?;
    let mut document =
        webtext::convert(&Input::from(&fetched), &options).map_err(Failure::Convert)?;
    if fetched.body_cut {
        // The input was cut before anything else was found.
        document.warnings.insert(0, Warning::InputTruncated);
    }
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
