//! Keeping macOS's fseventsd small. fseventsd keeps the file events of every
//! volume that has no `no_log` file (fsevents_log.rs) in memory, and an agent's
//! builds change files fast enough to grow it to gigabytes and a full core,
//! and memory pressure makes the worker take no action.
//! `builds fix` restarts it when its resident memory passes `LIMIT_KIB`:
//! launchd starts a new one that is small. `builds host setup` lets the
//! Mac's user run exactly that restart through sudo with no password, because
//! `builds fix` never asks for one.

use crate::fail;
use crate::fail::Result;
use crate::host::{self, Host, Ssh, sh_quote};

/// The resident memory, in KiB, past which `builds fix` restarts fseventsd:
/// 1 GiB. A fresh fseventsd takes a few MiB.
pub const LIMIT_KIB: u64 = 1024 * 1024;

/// The sudoers file that lets the Mac's user restart fseventsd.
const SUDOERS_FILE: &str = "/etc/sudoers.d/fseventsd";

/// The command that restarts fseventsd; launchd starts it again.
const RESTART_COMMAND: &str = "/usr/bin/killall fseventsd";

/// Prints `fseventsd_rss_kib=<resident KiB>` for each fseventsd process.
pub const READ_SCRIPT: &str =
    r#"ps -axo rss=,comm= | awk '$2 ~ /\/fseventsd$/ { print "fseventsd_rss_kib=" $1 }'"#;

/// The restart, which `builds fix` runs on a host.
pub const RESTART_SCRIPT: &str = "sudo -n /usr/bin/killall fseventsd";

/// Prints the commands the user may run through sudo (`sudo -l`), or why it
/// cannot say, and exits 0 in either case.
const LIST_SCRIPT: &str = "sudo -n -l 2>&1; true";

/// Does <listing>, what `LIST_SCRIPT` printed, give the user the restart with
/// no password? A rule that matches the command but asks for a password does
/// not.
fn allows_restart(listing: &str) -> bool {
    listing.lines().any(|line| {
        line.split_once("NOPASSWD:").is_some_and(|(_, commands)| {
            commands
                .split(',')
                .any(|command| matches!(command.trim(), RESTART_COMMAND | "ALL"))
        })
    })
}

/// The resident memory in KiB of the fseventsd that <printed>, what
/// `READ_SCRIPT` printed, names; None when it names none, and an error when
/// it gives a size that is no number.
pub fn parse_rss_kib(printed: &str) -> std::result::Result<Option<u64>, String> {
    match host::answer_value(printed, "fseventsd_rss_kib") {
        None => Ok(None),
        Some(size) => size
            .parse()
            .map(Some)
            .map_err(|_| format!("fseventsd's size is {size:?}, which is no number")),
    }
}

/// Does fseventsd with <rss_kib> of resident memory need a restart?
pub fn needs_restart(rss_kib: u64) -> bool {
    rss_kib > LIMIT_KIB
}

/// Restarts fseventsd on each host of <hosts> whose fseventsd passes the
/// limit, with <run>, which runs a script on a host and returns what it
/// printed. Returns one line for each restart and each step that failed.
pub fn fix_hosts(
    hosts: &[Host],
    run: &dyn Fn(&Host, &str) -> std::result::Result<String, String>,
) -> Vec<String> {
    let mut lines = Vec::new();
    for host in hosts {
        let place = host::place(&host.name);
        let printed = match run(host, READ_SCRIPT) {
            Ok(printed) => printed,
            Err(said) => {
                lines.push(format!(
                    "reading fseventsd's size on {place} failed: {said}"
                ));
                continue;
            }
        };
        let rss_kib = match parse_rss_kib(&printed) {
            Ok(Some(rss_kib)) => rss_kib,
            Ok(None) => {
                lines.push(format!(
                    "reading fseventsd's size on {place} found no fseventsd process"
                ));
                continue;
            }
            Err(said) => {
                lines.push(format!(
                    "reading fseventsd's size on {place} failed: {said}"
                ));
                continue;
            }
        };
        if !needs_restart(rss_kib) {
            continue;
        }
        let size = crate::text::human(rss_kib);
        match run(host, RESTART_SCRIPT) {
            Ok(_) => lines.push(format!(
                "restarted fseventsd on {place}, which held {size} of memory, over the limit of {}",
                crate::text::human(LIMIT_KIB)
            )),
            Err(said) => lines.push(format!(
                "restarting fseventsd on {place}, which holds {size} of memory, failed: {said}. Run `builds host setup {}` at a terminal to allow it",
                host.name
            )),
        }
    }
    lines
}

/// The sudoers line that lets <user> restart fseventsd.
fn rule(user: &str) -> String {
    format!("{user} ALL=(root) NOPASSWD: {RESTART_COMMAND}")
}

/// The commands that write the rule for <user>. The new file's name has a dot,
/// so sudo ignores it until `visudo` accepts it and it replaces the real file.
fn install_commands(user: &str) -> Vec<String> {
    let new = format!("{SUDOERS_FILE}.new");
    vec![
        format!(
            "printf '%s\\n' {} | sudo tee {new} >/dev/null",
            sh_quote(&rule(user))
        ),
        format!("sudo chmod 440 {new}"),
        format!("sudo visudo -cf {new}"),
        format!("sudo mv {new} {SUDOERS_FILE}"),
    ]
}

/// `builds host setup`'s step for fseventsd: when the host's user may not
/// restart fseventsd through sudo with no password, writes the sudoers rule
/// that allows exactly that command (`host::sudo_step`), which fails with no
/// one at this terminal to type the password.
pub fn set_up(ssh: &Ssh, host: &Host, at_terminal: bool) -> Result<String> {
    let place = host::place(&host.name);
    let answer = |script: &str, what: &str| {
        host::output_at(ssh, host, script, what).map_err(crate::fail::Fail::Message)
    };
    if allows_restart(&answer(
        LIST_SCRIPT,
        "listing what the user may run through sudo",
    )?) {
        return Ok("its user may restart fseventsd through sudo with no password".to_string());
    }
    let user = answer("id -un", "reading the user's name")?;
    let user = user.trim();
    if !host::plain_user_name(user) {
        fail!("the user name {user:?} on {place} is not one that builds writes into sudoers");
    }
    host::sudo_step(
        &host.name,
        at_terminal,
        &format!(
            "{user} may not restart fseventsd through sudo with no password on {place}, so `builds fix` cannot restart it when it grows"
        ),
        &install_commands(user),
        &mut |script| host::run_at_terminal(ssh, host, script),
    )?;
    Ok(format!(
        "wrote {SUDOERS_FILE}, which lets {user} run {RESTART_COMMAND} through sudo with no password"
    ))
}

#[cfg(test)]
#[path = "fseventsd_tests.rs"]
mod tests;
