//! An ssh connection from a build to a host that runs one command there,
//! which says `held` and then runs until the connection ends, however it ends:
//! `keep_host_awake` (awake.rs) holds the host's power assertions that way,
//! and `host_guard` holds a checkout's build guard. The connection is the
//! lifetime of what the command holds.

use crate::fail::Result;
use crate::host::Host;

/// What the command on the host prints once it holds what it holds.
pub const HELD: &str = "held";

/// The host side of the connection: writes `HELD` and a newline to <out>, then
/// reads <input> until it ends, which holds whatever the caller took before
/// calling for as long as the connection lasts.
pub fn say_held_until_input_ends(
    input: &mut dyn std::io::Read,
    out: &mut dyn std::io::Write,
) -> Result<()> {
    use crate::fail::Context;

    writeln!(out, "{HELD}")
        .and_then(|()| out.flush())
        .context(|| "Builds could not say that it holds what the connection asked".into())?;
    std::io::copy(input, &mut std::io::sink())
        .context(|| "Builds could not read the connection that holds what it asked".into())?;
    Ok(())
}

/// A connection to a host that holds something there until it is dropped.
#[derive(Debug)]
pub struct HeldConnection {
    child: std::process::Child,
}

impl HeldConnection {
    /// Connects to <host> and runs <script> there, which must print `HELD`
    /// and then run until its input ends; returns once it has printed it.
    /// <purpose>, with the host's name in place of `{}`, says what the
    /// connection does, for the failures.
    pub fn open(
        ssh: &crate::host::Ssh,
        host: &Host,
        script: &str,
        purpose: &str,
    ) -> Result<HeldConnection> {
        use std::io::{BufRead, Read};
        use std::process::Stdio;

        use crate::fail::Context;

        let purpose = purpose.replace("{}", &host.name);
        let mut command = crate::host::command_at(ssh, host, script, crate::host::Terminal::None)?;
        let child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context(|| format!("starting the connection that {purpose}"))?;
        // From here a failure drops the connection, which ends it.
        let mut held = HeldConnection { child };
        let stdout = held.child.stdout.take().expect("stdout is piped");
        let mut first = String::new();
        std::io::BufReader::new(stdout)
            .read_line(&mut first)
            .context(|| {
                format!(
                    "reading what host {} said to the connection that {purpose}",
                    host.name
                )
            })?;
        if first.trim() == HELD {
            return Ok(held);
        }
        drop(held.child.stdin.take());
        held.child
            .wait()
            .context(|| format!("waiting for the connection that {purpose}"))?;
        let mut said = String::new();
        held.child
            .stderr
            .take()
            .expect("stderr is piped")
            .read_to_string(&mut said)
            .context(|| format!("reading what host {} said to stderr", host.name))?;
        crate::fail!(
            "builds could not have the connection that {purpose} for the build: it printed {:?} where it should say {HELD}{}",
            first.trim(),
            if said.trim().is_empty() {
                String::new()
            } else {
                format!(": {}", said.trim())
            }
        )
    }
}

impl Drop for HeldConnection {
    /// Ends the connection: closing its input releases what the host holds,
    /// and ending ssh ends the connection if that does not. SIGTERM, not a
    /// kill: the child may be the process that holds ssh's session slot
    /// (ssh_sessions.rs), which passes SIGTERM on to ssh and waits for it.
    fn drop(&mut self) {
        drop(self.child.stdin.take());
        // SAFETY: kill(2) takes any pid and signal.
        unsafe { libc::kill(self.child.id() as libc::pid_t, libc::SIGTERM) };
        let _ = self.child.wait();
    }
}
