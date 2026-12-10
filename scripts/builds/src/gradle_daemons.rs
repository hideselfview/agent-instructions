//! The builds daemon's stop of builds' idle Gradle and Kotlin daemons.
//!
//! A Gradle build starts a Gradle daemon when every compatible one is busy, so
//! a Mac runs one daemon for each Gradle build that ran there at once, and
//! Gradle and Kotlin end each one only after their own idle timeout. An idle
//! daemon holds no core token but keeps its memory, and a host's token pool
//! hands out no token while the host's memory pressure is not normal
//! (token_pool.rs), so idle daemons could hold every job on the host for
//! hours.
//!
//! Each round, on each host where a daemon that a job of builds started runs
//! (it carries the job's reservation id in its environment, `ID_VARIABLE`;
//! the person's own daemons carry none) and whose memory pressure is not
//! normal, the builds daemon holds the host's Gradle daemons alone when no
//! Gradle step holds or waits for them (reservations.rs
//! `hold_gradle_daemons`), so no step builds in a daemon it stops, and stops
//! each such daemon. A Gradle step that asks for the host meanwhile waits for
//! the stop, and starts its own daemon after it.
//!
//! A daemon keeps what it resolved from Gradle's cache for its next build, so
//! the floor deletes no entry of that cache while a daemon of builds runs on
//! its host (`run_here`, floor.rs).

use crate::fail::{Context, Fail, Result};
use crate::host_memory::{Memory, Pressure};
use crate::host_platform::Os;
use crate::places::Places;

/// The script that prints the host's OS (`os=`), its memory as the probe
/// prints it (host_memory.rs `SCRIPT`), then a `daemon=<pid>` line for each
/// Gradle and Kotlin daemon that a job of builds started. The brackets keep
/// the script's own command line out of its match.
fn look_script() -> String {
    format!(
        "os=$(uname -s)\necho os=$os\n{}\n{}",
        crate::host_memory::SCRIPT,
        daemons_script("print \"daemon=\" $1")
    )
}

/// The script that runs the awk action <action> on each line of `ps` that
/// names a Gradle or Kotlin daemon of builds, with its pid in `$1`.
fn daemons_script(action: &str) -> String {
    format!(
        "list=$(ps axeww -o pid=,command=) || exit 1\nprintf '%s\\n' \"$list\" | awk '/[G]radleDaemon|[K]otlinCompileDaemon/ && /{}=/ {{{action}}}'",
        crate::reservations::ID_VARIABLE
    )
}

/// The script that stops each daemon `daemons_script` finds.
fn stop_script() -> String {
    format!(
        "pids=$({}) || exit 1\n[ -z \"$pids\" ] || kill $pids",
        daemons_script("print $1")
    )
}

/// What `look_script` printed: the host's memory pressure and the pids of
/// builds' daemons there.
fn read_look(text: &str) -> Result<(Pressure, Vec<i32>)> {
    let Some(os) = crate::host::answer_value(text, "os") else {
        crate::fail!("the host's answer names no OS: {text:?}");
    };
    let memory = Memory::parse(text, Os::parse(os)?)?;
    let mut daemons = Vec::new();
    for line in text.lines() {
        if let Some(pid) = line.strip_prefix("daemon=") {
            match pid.trim().parse() {
                Ok(pid) => daemons.push(pid),
                Err(_) => crate::fail!("the host names a daemon by no pid: {line:?}"),
            }
        }
    }
    Ok((memory.pressure, daemons))
}

/// Whether a Gradle or Kotlin daemon that a job of builds started runs on
/// this host, as `ps` lists the processes. The floor reads it (floor.rs).
pub fn run_here() -> Result<bool> {
    let listed = std::process::Command::new("sh")
        .arg("-c")
        .arg(daemons_script("print $1"))
        .output()
        .context(|| "listing the Gradle daemons of builds".to_string())?;
    if !listed.status.success() {
        crate::fail!(
            "listing the Gradle daemons of builds failed: {}",
            String::from_utf8_lossy(&listed.stderr).trim()
        );
    }
    Ok(!listed.stdout.trim_ascii().is_empty())
}

/// Stops builds' Gradle and Kotlin daemons on <host>, reached with <ssh>,
/// when its memory pressure is not normal and no Gradle step there holds or
/// waits for them (the module's doc).
pub fn stop_idle(places: &Places, ssh: &crate::host::Ssh, host: &crate::host::Host) -> Result<()> {
    let run = |script: &str, what: &str| {
        crate::host::output_at(ssh, host, script, what).map_err(Fail::Message)
    };
    let (pressure, daemons) = read_look(&run(
        &look_script(),
        "looking for the Gradle daemons of builds",
    )?)?;
    // With no daemon to stop the round holds nothing: each hold changes the
    // ledger, which wakes every job that waits.
    if daemons.is_empty() || pressure == Pressure::Normal {
        return Ok(());
    }
    let what = "the builds daemon's stop of idle Gradle daemons";
    let Some(_hold) = crate::reservations::hold_gradle_daemons(places, &host.name, what)? else {
        return Ok(());
    };
    run(&stop_script(), "stopping the idle Gradle daemons").map(|_| ())
}

#[cfg(test)]
#[path = "gradle_daemons_tests.rs"]
mod tests;
