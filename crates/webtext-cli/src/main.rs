//! The `webtext` command.

mod json;

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use clap::error::ErrorKind;
use clap::{Args, Parser, Subcommand, ValueEnum};
use webtext::{
    ConvertError, Document, FetchError, Input, Limits, Options, Refused, RenderError, Url, Warning,
};

/// Web documents as Markdown.
#[derive(Parser)]
#[command(name = "webtext", version, about)]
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
        url: Url,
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
    /// Render one http or https URL in an installed Chrome, Chromium or Edge,
    /// letting its scripts run, and write the result as Markdown on standard
    /// output.
    Render {
        /// The URL to render.
        url: Url,
        /// The browser to run; without it, the first Chrome, Chromium or Edge
        /// installed.
        #[arg(long, value_name = "PATH")]
        browser: Option<PathBuf>,
        #[command(flatten)]
        output: OutputArgs,
        /// The seconds the whole render may take.
        #[arg(long, value_name = "SECONDS", default_value_t = 45)]
        timeout: u64,
        /// Allow loopback, private and other local addresses, as for a
        /// developer's own server.
        #[arg(long)]
        allow_private: bool,
    },
}

/// What every command writes, and how much of it.
#[derive(Args)]
struct OutputArgs {
    /// Which part of an HTML page to convert.
    #[arg(long, value_enum, default_value_t = ContentArg::Main)]
    content: ContentArg,
    /// The most bytes of Markdown to write; a longer document is cut at a
    /// paragraph.
    #[arg(long, value_name = "N", default_value_t = Options::default().max_output_bytes)]
    max_bytes: usize,
    /// Write one JSON object with the document, where it came from and what
    /// was lost, errors included.
    #[arg(long)]
    json: bool,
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

/// What a command found: where the document came from, and the document or
/// why there is none.
struct Report {
    /// Absent when the arguments name no command.
    acquisition: Option<Acquisition>,
    source: Source,
    result: Result<Document, Failure>,
}

/// How the document was obtained.
#[derive(Clone, Copy)]
enum Acquisition {
    /// Given on standard input.
    Provided,
    /// Fetched over HTTP.
    Static,
    /// Rendered by a browser.
    Dynamic,
}

/// What is known about where the document came from.
#[derive(Default)]
struct Source {
    requested_url: Option<Url>,
    final_url: Option<Url>,
    http_status: Option<u16>,
    /// The type and subtype of the `Content-Type` given, without parameters.
    media_type: Option<String>,
}

/// Why there is no document.
#[derive(Debug)]
enum Failure {
    Arguments(clap::Error),
    Input(io::Error),
    Fetch(FetchError),
    Render(RenderError),
    Convert(ConvertError),
}

/// The stable code of a failure, and the exit status it maps to.
#[derive(Clone, Copy)]
enum Code {
    InvalidInput,
    PolicyDenied,
    NetworkError,
    HttpError,
    ProviderUnavailable,
    UnsupportedMedia,
    Timeout,
    InternalError,
}

impl Code {
    const fn name(self) -> &'static str {
        match self {
            Self::InvalidInput => "invalid_input",
            Self::PolicyDenied => "policy_denied",
            Self::NetworkError => "network_error",
            Self::HttpError => "http_error",
            Self::ProviderUnavailable => "provider_unavailable",
            Self::UnsupportedMedia => "unsupported_media",
            Self::Timeout => "timeout",
            Self::InternalError => "internal_error",
        }
    }

    const fn exit_status(self) -> u8 {
        match self {
            Self::InvalidInput => 2,
            Self::PolicyDenied => 3,
            Self::NetworkError | Self::HttpError | Self::ProviderUnavailable => 4,
            Self::UnsupportedMedia => 5,
            Self::Timeout => 6,
            Self::InternalError => 7,
        }
    }
}

impl Failure {
    const fn code(&self) -> Code {
        match self {
            Self::Arguments(_) | Self::Input(_) | Self::Convert(ConvertError::TooDeep) => {
                Code::InvalidInput
            }
            Self::Fetch(
                FetchError::Refused(_)
                | FetchError::Downgrade { .. }
                | FetchError::TooManyRedirects { .. },
            )
            | Self::Render(RenderError::Refused(_)) => Code::PolicyDenied,
            Self::Fetch(FetchError::Network { .. })
            | Self::Render(RenderError::Lookup { .. } | RenderError::NoDocument { .. }) => {
                Code::NetworkError
            }
            Self::Fetch(FetchError::Http { .. }) => Code::HttpError,
            Self::Render(RenderError::NoBrowser { .. } | RenderError::Browser { .. }) => {
                Code::ProviderUnavailable
            }
            Self::Fetch(FetchError::Timeout { .. }) | Self::Render(RenderError::Timeout { .. }) => {
                Code::Timeout
            }
            Self::Convert(ConvertError::UnsupportedMedia(_)) => Code::UnsupportedMedia,
            Self::Convert(ConvertError::Converter(_)) => Code::InternalError,
        }
    }

    fn message(&self) -> String {
        match self {
            // clap's first line, without its `error: ` lead and its advice.
            Self::Arguments(error) => {
                let rendered = escape_controls(&error.to_string());
                let first = rendered.lines().next().unwrap_or_default();
                first.strip_prefix("error: ").unwrap_or(first).to_owned()
            }
            Self::Input(error) => format!("standard input could not be read: {error}"),
            Self::Fetch(FetchError::Refused(error @ Refused::PrivateAddress { .. }))
            | Self::Render(RenderError::Refused(error @ Refused::PrivateAddress { .. })) => {
                format!("{error}; --allow-private allows it")
            }
            Self::Fetch(error) => error.to_string(),
            Self::Render(error) => error.to_string(),
            Self::Convert(error) => error.to_string(),
        }
    }
}

fn main() -> ExitCode {
    let Cli { command } = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(error) => return refuse_arguments(error),
    };
    let (report, json) = match command {
        Command::Convert {
            base_url,
            media_type,
            output,
        } => (
            convert(base_url.as_ref(), media_type.as_deref(), output.options()),
            output.json,
        ),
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
            (fetch(&url, &limits, output.options()), output.json)
        }
        Command::Render {
            url,
            browser,
            output,
            timeout,
            allow_private,
        } => {
            let limits = Limits {
                timeout: Duration::from_secs(timeout),
                allow_private,
            };
            let report = render(&url, browser.as_deref(), &limits, output.options());
            (report, output.json)
        }
    };
    finish(&report, json)
}

/// Writes clap's help, version or error as clap would, unless `--json` was
/// asked for and the arguments are wrong: then the error is the object.
fn refuse_arguments(error: clap::Error) -> ExitCode {
    // An argument need not be UTF-8, and clap has already refused it.
    let json = std::env::args_os().any(|argument| argument == "--json");
    let shown = matches!(
        error.kind(),
        ErrorKind::DisplayHelp
            | ErrorKind::DisplayVersion
            | ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand
    );
    if shown {
        // Nothing is left to report to if the standard streams are closed.
        let _ = error.print();
        return ExitCode::from(u8::try_from(error.exit_code()).unwrap_or(2));
    }
    if !json {
        // clap echoes the argument it refuses, which may hold anything.
        let _ = write!(
            io::stderr().lock(),
            "{}",
            escape_controls(&error.to_string())
        );
        return ExitCode::from(Code::InvalidInput.exit_status());
    }
    let acquisition = std::env::args_os()
        .skip(1)
        .find_map(|argument| match argument.to_str() {
            Some("convert") => Some(Acquisition::Provided),
            Some("fetch") => Some(Acquisition::Static),
            Some("render") => Some(Acquisition::Dynamic),
            _ => None,
        });
    let report = Report {
        acquisition,
        source: Source::default(),
        result: Err(Failure::Arguments(error)),
    };
    finish(&report, true)
}

/// The text with each control character but the newline written as its
/// escape, so none of them reaches a terminal.
fn escape_controls(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        if character.is_control() && character != '\n' {
            escaped.extend(character.escape_default());
        } else {
            escaped.push(character);
        }
    }
    escaped
}

/// Writes the report and maps it to the command's exit status.
fn finish(report: &Report, json: bool) -> ExitCode {
    let written = if json {
        json::write(report)
    } else {
        write_text(report)
    };
    if let Err(error) = written {
        // Nothing is left to report to if standard error is closed too.
        let _ = writeln!(
            io::stderr().lock(),
            "webtext: standard output could not be written: {error}"
        );
        return ExitCode::from(Code::InternalError.exit_status());
    }
    match &report.result {
        Ok(_) => ExitCode::SUCCESS,
        Err(failure) => ExitCode::from(failure.code().exit_status()),
    }
}

fn convert(base_url: Option<&Url>, media_type: Option<&str>, options: Options) -> Report {
    let mut bytes = Vec::new();
    let result = io::stdin()
        .lock()
        .read_to_end(&mut bytes)
        .map_err(Failure::Input)
        .and_then(|_| {
            let input = Input {
                bytes: &bytes,
                media_type,
                base_url,
            };
            webtext::convert(&input, &options).map_err(Failure::Convert)
        });
    Report {
        acquisition: Some(Acquisition::Provided),
        source: Source {
            media_type: media_type.map(essence),
            ..Source::default()
        },
        result,
    }
}

fn fetch(url: &Url, limits: &Limits, options: Options) -> Report {
    let fetched = match webtext::fetch(url, limits) {
        Ok(fetched) => fetched,
        Err(error) => {
            return Report {
                acquisition: Some(Acquisition::Static),
                source: Source::default(),
                result: Err(Failure::Fetch(error)),
            };
        }
    };
    let result = webtext::convert(&Input::from(&fetched), &options)
        .map(|mut document| {
            if fetched.body_cut {
                // The input was cut before anything else was found.
                document.warnings.insert(0, Warning::InputTruncated);
            }
            document
        })
        .map_err(Failure::Convert);
    Report {
        acquisition: Some(Acquisition::Static),
        source: Source {
            media_type: fetched.content_type.as_deref().map(essence),
            requested_url: Some(url.clone()),
            final_url: Some(fetched.final_url),
            http_status: Some(fetched.status),
        },
        result,
    }
}

fn render(url: &Url, browser: Option<&Path>, limits: &Limits, options: Options) -> Report {
    let (source, result) = match webtext::render(url, browser, limits) {
        Ok(rendered) => {
            let result =
                webtext::convert(&Input::from(&rendered), &options).map_err(Failure::Convert);
            let source = Source {
                requested_url: Some(rendered.url),
                ..Source::default()
            };
            (source, result)
        }
        Err(error) => (Source::default(), Err(Failure::Render(error))),
    };
    Report {
        acquisition: Some(Acquisition::Dynamic),
        source,
        result,
    }
}

/// A `Content-Type` value's type and subtype, lowercased, without its
/// parameters.
fn essence(media_type: &str) -> String {
    let essence = media_type.split(';').next().unwrap_or_default();
    essence.trim().to_ascii_lowercase()
}

/// Writes the body, if any, as lines on standard output, and each warning or
/// the failure on standard error.
fn write_text(report: &Report) -> io::Result<()> {
    let mut stderr = io::stderr().lock();
    let document = match &report.result {
        Ok(document) => document,
        Err(failure) => {
            // Nothing is left to report to if standard error is closed too.
            let _ = writeln!(stderr, "webtext: {}", failure.message());
            return Ok(());
        }
    };
    if !document.body.is_empty() {
        writeln!(io::stdout().lock(), "{}", document.body)?;
    }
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
