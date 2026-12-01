//! Running a command with its stdout and stderr in one stream, which `builds
//! land` and the main checkout step (main_checkout.rs) use.

use std::io::Read;
use std::process::{Child, Command, Stdio};

/// Starts <command> with stdin closed and stdout and stderr in one pipe, and
/// returns the pipe's read end with the running command.
fn start_merged(mut command: Command) -> std::io::Result<(std::io::PipeReader, Child)> {
    let (reader, writer) = std::io::pipe()?;
    let again = writer.try_clone()?;
    command
        .stdin(Stdio::null())
        .stdout(Stdio::from(writer))
        .stderr(Stdio::from(again));
    let child = command.spawn();
    // The command holds the write ends until it is dropped; the reader sees
    // the end of the stream only once they are closed.
    drop(command);
    Ok((reader, child?))
}

/// Runs <command> with stdin closed and stdout and stderr in one stream.
/// Says whether it succeeded and what it printed, without trailing newlines.
pub fn merged(command: Command) -> (bool, String) {
    let (mut reader, mut child) = match start_merged(command) {
        Ok(started) => started,
        Err(error) => return (false, error.to_string()),
    };
    let mut bytes = Vec::new();
    let read = reader.read_to_end(&mut bytes);
    let waited = child.wait();
    let mut text = String::from_utf8_lossy(&bytes)
        .trim_end_matches('\n')
        .to_string();
    if let Err(error) = read {
        text.push_str(&format!(
            "\nreading what the command printed failed: {error}"
        ));
        return (false, text);
    }
    match waited {
        Ok(status) => (status.success(), text),
        Err(error) => {
            text.push_str(&format!("\nwaiting for the command failed: {error}"));
            (false, text)
        }
    }
}
