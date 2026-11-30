//! The `webtext` command.

use std::io::{self, Read, Write};
use std::process::ExitCode;

use clap::{Parser, Subcommand};

/// The input was not a document the command can convert.
const EXIT_INVALID_INPUT: u8 = 2;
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
    /// Convert the HTML document on standard input to Markdown on standard
    /// output.
    Convert,
}

/// Why the command failed, with the exit status it maps to.
#[derive(Debug)]
enum Failure {
    Input(io::Error),
    Convert(webtext::ConvertError),
    Output(io::Error),
}

impl Failure {
    const fn exit_code(&self) -> u8 {
        match self {
            Self::Input(_) => EXIT_INVALID_INPUT,
            Self::Convert(_) | Self::Output(_) => EXIT_INTERNAL,
        }
    }

    fn message(&self) -> String {
        match self {
            Self::Input(error) => format!("standard input could not be read as UTF-8: {error}"),
            Self::Convert(error) => error.to_string(),
            Self::Output(error) => format!("standard output could not be written: {error}"),
        }
    }
}

fn main() -> ExitCode {
    let Cli { command } = Cli::parse();
    let outcome = match command {
        Command::Convert => convert(),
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

fn convert() -> Result<(), Failure> {
    let mut html = String::new();
    io::stdin()
        .lock()
        .read_to_string(&mut html)
        .map_err(Failure::Input)?;
    let markdown = webtext::html_to_markdown(&html).map_err(Failure::Convert)?;
    let mut stdout = io::stdout().lock();
    writeln!(stdout, "{markdown}").map_err(Failure::Output)
}
