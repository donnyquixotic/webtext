//! `webtext --version`, run as a user runs it.

use std::error::Error;
use std::process::Command;

#[test]
fn the_version_names_the_command() -> Result<(), Box<dyn Error>> {
    let output = Command::new(env!("CARGO_BIN_EXE_webtext"))
        .arg("--version")
        .output()?;
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout)?,
        concat!("webtext ", env!("CARGO_PKG_VERSION"), "\n")
    );
    Ok(())
}
