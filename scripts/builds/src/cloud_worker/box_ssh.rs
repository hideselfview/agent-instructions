//! ssh to a box, with the tunnel's key and the box's own host key.

use std::process::{Command, Stdio};

use crate::cloud_worker::Files;
use crate::fail::Result;
use crate::system::{Program, System};

/// The user of the Debian image, whom the boxes' sshd lets in.
const USER: &str = "admin";

/// How ssh checks the box's host key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostKey {
    /// The one `setup` recorded.
    Recorded,
    /// Records the key of a box that has none recorded, as `setup` connects
    /// to a box's volume for the first time.
    Record,
}

/// `ssh <options> <flags> admin@<ip> [<command>]` to box <number> at <ip>.
pub fn command(
    system: &System,
    files: &Files,
    number: usize,
    ip: &str,
    host_key: HostKey,
    flags: &[&str],
    command: Option<&str>,
) -> Result<Command> {
    let checking = match host_key {
        HostKey::Recorded => "yes",
        HostKey::Record => "accept-new",
    };
    let mut ssh = system.command(Program::Ssh)?;
    // The person's and the system's configs add nothing.
    ssh.args(["-F", "/dev/null", "-i"])
        .arg(files.key())
        .arg("-o")
        .arg(format!(
            "UserKnownHostsFile=\"{}\"",
            files.known_hosts(number).display()
        ));
    for option in [
        "GlobalKnownHostsFile=/dev/null".to_string(),
        format!("StrictHostKeyChecking={checking}"),
        format!("HostKeyAlias={}", host_alias(number)),
        "IdentitiesOnly=yes".to_string(),
        "BatchMode=yes".to_string(),
        "ConnectTimeout=5".to_string(),
        "ServerAliveInterval=10".to_string(),
    ] {
        ssh.arg("-o").arg(option);
    }
    ssh.args(flags).arg(format!("{USER}@{ip}"));
    if let Some(command) = command {
        ssh.arg(command);
    }
    ssh.stdin(Stdio::null());
    Ok(ssh)
}

/// The ssh that keeps box <number>'s tunnel up: its forwards give the box's
/// worker the scheduler and the store on the box's 127.0.0.1, and it ends
/// when the box takes no forward. Its socket (`Files::socket`) carries the
/// other connections to the box (`over_tunnel`).
pub fn tunnel(system: &System, files: &Files, number: usize, ip: &str) -> Result<Command> {
    let forward = |port: u16| format!("127.0.0.1:{port}:127.0.0.1:{port}");
    let client = forward(crate::nativelink_service::CLIENT_PORT);
    let worker = forward(crate::nativelink_service::WORKER_PORT);
    let socket = control_path(files, number);
    command(
        system,
        files,
        number,
        ip,
        HostKey::Recorded,
        &[
            "-N",
            "-R",
            &client,
            "-R",
            &worker,
            "-o",
            "ExitOnForwardFailure=yes",
            "-o",
            "ControlMaster=yes",
            "-o",
            &socket,
        ],
        None,
    )
}

/// <command> on box <number> through the tunnel's connection. With no tunnel
/// up it fails: `ProxyCommand=false` keeps ssh from opening a connection of
/// its own, so the destination names no address.
pub fn over_tunnel(system: &System, files: &Files, number: usize, run: &str) -> Result<Command> {
    let socket = control_path(files, number);
    command(
        system,
        files,
        number,
        &host_alias(number),
        HostKey::Recorded,
        &["-o", &socket, "-o", "ProxyCommand=false"],
        Some(run),
    )
}

/// The name ssh knows box <number> by, whatever address its instance has.
fn host_alias(number: usize) -> String {
    format!("builds-cloud-{number}")
}

fn control_path(files: &Files, number: usize) -> String {
    format!("ControlPath=\"{}\"", files.socket(number).display())
}
