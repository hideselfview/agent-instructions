//! How many simulator devices builds keeps booted: the number the person
//! sets with `builds simulator devices <count>`, which is the live rule's
//! `devices-N` word (reservations.rs `Rule`). builds boots no device and shuts
//! none down on its own account: the builds daemon keeps the first <count> of
//! builds' devices (`builds-1` on) booted on each host that keeps devices
//! (host.rs `keeps_simulators`), and shuts down the booted ones above it
//! (simulator_lock.rs `keep_devices`). A host that keeps no devices keeps 0.

use crate::fail;
use crate::fail::Result;
use crate::places::Places;
use crate::reservations::Rule;

/// The count of devices to keep booted on host <host>: the rule's, or 0 for a
/// host that keeps no simulator devices.
pub fn kept_on(places: &Places, host: &str, rule: &Rule) -> Result<usize> {
    Ok(if crate::host::keeps_simulators(places, host)? {
        rule.devices_max
    } else {
        0
    })
}

/// The numbers of the devices to boot so the first <count> are booted, when
/// the devices <booted> are, lowest first.
pub fn to_boot(count: usize, booted: &[usize]) -> Vec<usize> {
    (1..=count)
        .filter(|number| !booted.contains(number))
        .collect()
}

/// The numbers of the devices to shut down, of the booted devices <unleased>
/// that no run leases: those above <count>, highest first.
pub fn to_shut_down(count: usize, unleased: &[usize]) -> Vec<usize> {
    let mut above: Vec<usize> = unleased
        .iter()
        .copied()
        .filter(|number| *number > count)
        .collect();
    above.sort_by(|first, second| second.cmp(first));
    above
}

/// <name>, the first line of the live rule's file, with its `devices-N` word
/// set to <count>, added when it has none.
pub fn rule_name_with(name: &str, count: usize) -> String {
    let word = format!("devices-{count}");
    let mut found = false;
    let mut words: Vec<String> = name
        .split('+')
        .filter(|word| !word.is_empty())
        .map(|old| {
            if old.starts_with("devices-") {
                found = true;
                word.clone()
            } else {
                old.to_string()
            }
        })
        .collect();
    if !found {
        words.push(word);
    }
    words.join("+")
}

/// Writes <count> as the number of devices builds keeps booted: the
/// `devices-N` word of the first line of the live rule's file, which keeps
/// every other word and line. A file that does not exist starts from the
/// default rule.
pub fn set_count(places: &Places, count: usize) -> Result<()> {
    let file = places.live_rule_file();
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(error) if crate::fail::gone(&error) => format!("{}\n", Rule::DEFAULT_NAME),
        Err(error) => fail!("reading {}: {error}", file.display()),
    };
    let mut lines = text.lines();
    let name = rule_name_with(lines.next().unwrap_or("").trim(), count);
    let written = std::iter::once(name)
        .chain(lines.map(str::to_string))
        .collect::<Vec<_>>()
        .join("\n");
    crate::whole_file::write(&file, format!("{written}\n"))
}

/// How many of builds' devices on <host> builds last saw booted, which the
/// simulator log records (simulator_log.rs).
pub fn booted_on(places: &Places, host: &str) -> Result<usize> {
    Ok(crate::simulator_log::last_seen(places, host)?
        .iter()
        .filter(|device| device.booted)
        .count())
}

/// What the dashboard's row for a host that keeps devices shows of them.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Figure {
    pub host: String,
    /// The devices of builds booted now on <host>.
    pub booted: usize,
    /// The jobs that wait for a simulator device now and that <host> can take.
    pub waiting: usize,
}

/// The simulator figure of each host that keeps devices, at <ledger>: the
/// devices builds last saw booted there, and the jobs in the ledger that wait
/// for a device and that the host can take.
pub fn figures(places: &Places, ledger: &crate::reservations::Ledger) -> Result<Vec<Figure>> {
    let mut figures = Vec::new();
    for host in crate::host::all(places)? {
        if crate::host::keeps_simulators(places, &host.name)? {
            figures.push(Figure {
                booted: booted_on(places, &host.name)?,
                waiting: ledger
                    .waiting
                    .iter()
                    .filter(|waiter| waiter.things.simulator && waiter.hosts.contains(&host.name))
                    .count(),
                host: host.name,
            });
        }
    }
    Ok(figures)
}

/// How many of builds' devices are booted on <host> now, read with <run> as
/// for `simulator::ready`; 0 on a host with no simulator.
fn booted_now(
    places: &Places,
    host: &crate::host::Host,
    run: &mut dyn FnMut(&str, &str) -> Result<String>,
) -> Result<usize> {
    let log = crate::simulator_log::Log::new(places, &host.name, "builds simulator devices");
    Ok(crate::simulator::read_devices_if_any(run, &log)?
        .unwrap_or_default()
        .iter()
        .filter(|device| device.booted && crate::simulator::device_number(&device.name).is_some())
        .count())
}

/// Gives the NativeLink worker of <host> the count of devices builds keeps
/// booted there, as its `simulator` count: installs the service here again
/// for this Mac, and runs `builds host setup-here` on a host, each of which
/// rewrites the worker's config and reloads the worker once its running
/// actions end (nativelink_service.rs). A Linux host runs no worker.
fn set_worker_count(
    places: &Places,
    system: &crate::system::System,
    ssh: &crate::host::Ssh,
    host: &crate::host::Host,
) -> Result<()> {
    let Some(target) = &host.target else {
        return crate::nativelink_service::install(
            places,
            system,
            &crate::nativelink_service::Here::this_mac(places, system)?,
        );
    };
    let os = crate::host::read_probe(ssh, Some(target))
        .map_err(crate::fail::Fail::Message)?
        .platform
        .os;
    if os != crate::host_platform::Os::Mac {
        return Ok(());
    }
    let words = crate::host_setup::setup_here_words(places, system, host, os)?;
    crate::host_setup::run_builds_there(
        places,
        ssh,
        host,
        &words,
        "setting the NativeLink worker's simulator count",
    )
    .map(drop)
}

/// `builds simulator devices [<count>]`: sets the number of devices builds
/// keeps booted, keeps each host that keeps devices to it at once, and gives
/// each Mac's NativeLink worker that count as its `simulator` count; with no
/// count, prints the number and how many are booted on each host.
pub fn cmd_devices(
    places: &Places,
    system: &crate::system::System,
    args: &crate::args::Args,
) -> Result<()> {
    let usage = || crate::command::Command::Simulator.usage_text();
    let count = match args.positional() {
        [_devices] => None,
        [_devices, count] => match count.parse::<usize>() {
            Ok(count) if count >= 1 => Some(count),
            _ => fail!(
                "the count is a whole number of 1 or more, not {count:?}\n{}",
                usage()
            ),
        },
        _ => fail!("{}", usage()),
    };
    if let Some(count) = count {
        crate::install_gate::require_this_format(places)?;
        set_count(places, count)?;
        let ssh = system.ssh(&places.root);
        let rule = Rule::live(places)?;
        let mut failures = Vec::new();
        for host in crate::host::all(places)? {
            let mut run = |script: &str, what: &str| {
                crate::host::output_at(&ssh, &host, script, what)
                    .map_err(crate::fail::Fail::Message)
            };
            let kept = kept_on(places, &host.name, &rule)?;
            if let Err(error) = crate::simulator_lock::keep_devices(places, &host, kept, &mut run) {
                failures.push(format!("{}: {}", host.name, error.text()));
            }
            if let Err(error) = set_worker_count(places, system, &ssh, &host) {
                failures.push(format!(
                    "{}'s NativeLink worker: {}",
                    host.name,
                    error.text()
                ));
            }
        }
        if !failures.is_empty() {
            fail!(
                "builds keeps {count} devices booted from now on, and could not reach that now on {}",
                failures.join("; ")
            );
        }
    }
    let rule = Rule::live(places)?;
    crate::output::answer_line(format!(
        "builds keeps {} booted on each host that keeps simulator devices",
        crate::text::counted(rule.devices_max, "simulator device", "simulator devices")
    ));
    let ssh = system.ssh(&places.root);
    for host in crate::host::all(places)? {
        if crate::host::keeps_simulators(places, &host.name)? {
            let mut run = |script: &str, what: &str| {
                crate::host::output_at(&ssh, &host, script, what)
                    .map_err(crate::fail::Fail::Message)
            };
            crate::output::answer_line(format!(
                "{}: {} booted",
                host.name,
                booted_now(places, &host, &mut run)?
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "simulator_devices_tests.rs"]
mod tests;
