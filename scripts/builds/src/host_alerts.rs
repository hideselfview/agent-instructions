//! `builds host alerts end <name>`: ends every system alert on a host and looks
//! again until none runs. Alerts come in waves: ending one often uncovers the
//! next, so each round kills the alerts it lists and lists again, which is how
//! it learns they are gone (host_display.rs `Alert`).

use std::collections::HashMap;

use crate::fail;
use crate::fail::Result;
use crate::host::{Host, Ssh, output_at, place, sh_quote};
use crate::host_display::{ALERTS_SCRIPT, Alert, parse_alerts};
use crate::tool::Tool;

/// How many readings the command makes before it says alerts keep coming.
const ROUNDS: u32 = 20;

/// Kills every alert <list> names, then lists again, until the list is empty,
/// and returns how many processes it killed. The next list is what says an
/// alert ended, so nothing waits or guesses. An alert that the next list still
/// names after two kills fails the command, naming it and what the last kill
/// said. <say> gets one line for each round.
pub fn end_all(
    list: &dyn Fn() -> std::result::Result<Vec<Alert>, String>,
    kill: &dyn Fn(&Alert) -> std::result::Result<(), String>,
    describe: &dyn Fn(&Alert) -> String,
    say: &dyn Fn(&str),
) -> Result<usize> {
    let mut sent: HashMap<i32, (u32, Option<String>)> = HashMap::new();
    for round in 1..=ROUNDS {
        let alerts = match list() {
            Ok(alerts) => alerts,
            Err(error) => fail!("{error}"),
        };
        if alerts.is_empty() {
            return Ok(sent.len());
        }
        let names: Vec<String> = alerts.iter().map(Alert::words).collect();
        say(&format!("round {round}: ending {}", names.join(", ")));
        for alert in &alerts {
            let (attempts, error) = sent.entry(alert.pid).or_default();
            if *attempts >= 2 {
                fail!(
                    "cannot end {}: it still runs after two kills{}",
                    alert.words(),
                    error
                        .as_ref()
                        .map(|said| format!(", and kill said: {said}"))
                        .unwrap_or_default()
                );
            }
            if *attempts == 0 {
                say(&format!("{} is {}", alert.words(), describe(alert)));
            }
            *attempts += 1;
            *error = kill(alert).err();
        }
    }
    fail!(
        "system alerts keep coming: {ROUNDS} readings, each ending the alerts it found, still found one"
    )
}

/// `builds host alerts end`.
pub fn cmd_end(tool: &Tool, ssh: &Ssh, args: &crate::args::Args) -> Result<()> {
    let [name] = args.positional() else {
        fail!(
            "{}",
            crate::command::Command::Host(crate::command::host::AlertsEnd).usage_text()
        );
    };
    let host = crate::host::named(&tool.places, name)?;
    let ended = end_all(
        &|| list(ssh, &host),
        &|alert| kill(ssh, &host, alert),
        &|alert| describe(ssh, &host, alert),
        &|line| crate::output::note(line),
    )?;
    crate::output::say(match ended {
        0 => format!("{} shows no system alert", place(name)),
        ended => format!(
            "ended {ended} system alert process{} on {}, and none runs now",
            if ended == 1 { "" } else { "es" },
            place(name)
        ),
    });
    Ok(())
}

/// The system alerts that run on <host>.
fn list(ssh: &Ssh, host: &Host) -> std::result::Result<Vec<Alert>, String> {
    let what = format!("listing the system alerts of {}", place(&host.name));
    let printed = output_at(ssh, host, ALERTS_SCRIPT, &what)?;
    let line = crate::host::answer_value(&printed, "alerts")
        .ok_or_else(|| format!("{what}: it printed no alerts line: {printed:?}"))?;
    parse_alerts(line).map_err(|why| format!("{what}: {why}"))
}

/// What a person needs to find who asked for <alert> on <host>: its parent
/// process, its start time and its command line, which for an alert often
/// names the file with the text it shows, and the last lines the alert wrote
/// to the unified log, which name who asked for it when its parent is
/// launchd. The words say so when the host does not answer.
fn describe(ssh: &Ssh, host: &Host, alert: &Alert) -> String {
    let script = format!(
        "ps -o ppid=,lstart=,command= -p {pid} | while read -r ppid line; do echo \"started $line; parent $ppid: $(ps -o command= -p $ppid)\"; done; /usr/bin/log show --last 5m --style compact --predicate 'processID == {pid}' 2>/dev/null | tail -n 8",
        pid = alert.pid
    );
    match output_at(ssh, host, &script, "describing an alert") {
        Ok(text) if !text.trim().is_empty() => text.trim().to_string(),
        Ok(_) => "gone before builds could describe it".to_string(),
        Err(why) => format!("not described: {why}"),
    }
}

/// Kills <alert> on <host>.
fn kill(ssh: &Ssh, host: &Host, alert: &Alert) -> std::result::Result<(), String> {
    output_at(
        ssh,
        host,
        &format!("kill -KILL {}", sh_quote(&alert.pid.to_string())),
        &format!("ending {} on {}", alert.words(), place(&host.name)),
    )
    .map(|_| ())
}

#[cfg(test)]
#[path = "host_alerts_tests.rs"]
mod tests;
