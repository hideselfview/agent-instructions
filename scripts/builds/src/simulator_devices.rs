//! How many simulator devices builds keeps booted: the number the person
//! sets with `builds simulator devices <count>`, which writes it as
//! `devices-N` in `Places::live_rule_file`. builds boots no device and shuts
//! none down on its own account: the builds daemon keeps the first <count> of
//! builds' devices (`builds-1` on) booted on each host that keeps devices
//! (host.rs `keeps_simulators`), and shuts down the booted ones above it
//! (simulator_lock.rs `keep_devices`). A host that keeps no devices keeps 0.

use crate::fail;
use crate::fail::Result;
use crate::nativelink_queue::Queued;
use crate::places::Places;

/// The number of devices builds keeps booted when the file of it
/// (`Places::live_rule_file`) does not exist.
const DEFAULT_COUNT: usize = 1;

/// The number of devices the person has builds keep booted: the `devices-N`
/// on the first line of `Places::live_rule_file`, else `DEFAULT_COUNT`. A
/// file that says anything else fails, naming the file.
pub fn count(places: &Places) -> Result<usize> {
    let file = places.live_rule_file();
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(error) if crate::fail::gone(&error) => return Ok(DEFAULT_COUNT),
        Err(error) => fail!("reading {}: {error}", file.display()),
    };
    let line = text.lines().next().unwrap_or("").trim();
    match line
        .strip_prefix("devices-")
        .and_then(|digits| digits.parse::<usize>().ok())
        .filter(|count| *count >= 1)
    {
        Some(count) => Ok(count),
        None => fail!(
            "{}: the file says devices-<N>, a count of 1 or more, not {line:?}",
            file.display()
        ),
    }
}

/// Writes <count> as the number of devices builds keeps booted.
pub fn set_count(places: &Places, count: usize) -> Result<()> {
    crate::whole_file::write(&places.live_rule_file(), format!("devices-{count}\n"))
}

/// The count of devices to keep booted on host <host>: the person's, or 0 for
/// a host that keeps no simulator devices.
pub fn kept_on(places: &Places, host: &str) -> Result<usize> {
    kept(places, host, || count(places))
}

/// `kept_on` with the person's count from <count>, which only a host that
/// keeps devices reads.
pub fn kept(places: &Places, host: &str, count: impl FnOnce() -> Result<usize>) -> Result<usize> {
    if crate::host::keeps_simulators(places, host)? {
        count()
    } else {
        Ok(0)
    }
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
    /// The actions that wait in the scheduler's queue for a simulator; None
    /// while the queue is not read.
    pub waiting: Option<usize>,
}

/// The simulator figure of each host that keeps devices: the devices builds
/// last saw booted there, and the actions of <queued>, the scheduler's queue,
/// that ask for a simulator.
pub fn figures(places: &Places, queued: Option<&[Queued]>) -> Result<Vec<Figure>> {
    let waiting = queued.map(|queued| {
        queued
            .iter()
            .filter(|action| action.asks_for_simulator())
            .count()
    });
    let mut figures = Vec::new();
    for host in crate::host::all(places)? {
        if crate::host::keeps_simulators(places, &host.name)? {
            figures.push(Figure {
                booted: booted_on(places, &host.name)?,
                waiting,
                host: host.name,
            });
        }
    }
    Ok(figures)
}

/// How many of builds' devices are booted on <host> now, read with <run> as
/// for `simulator::ready`.
fn booted_now(
    places: &Places,
    host: &crate::host::Host,
    run: &mut dyn FnMut(&str, &str) -> Result<String>,
) -> Result<usize> {
    let log = crate::simulator_log::Log::new(places, &host.name, "builds simulator devices");
    Ok(crate::simulator::read_devices(run, &log)?
        .iter()
        .filter(|device| device.booted && crate::simulator::device_number(&device.name).is_some())
        .count())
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
        let mut failures = Vec::new();
        for host in crate::host::all(places)? {
            let mut run = |script: &str, what: &str| {
                crate::host::output_at(&ssh, &host, script, what)
                    .map_err(crate::fail::Fail::Message)
            };
            let kept = kept_on(places, &host.name)?;
            if let Err(error) = crate::simulator_lock::keep_devices(places, &host, kept, &mut run) {
                failures.push(format!("{}: {}", host.name, error.text()));
            }
            let doing = "setting the NativeLink worker's simulator count";
            if let Err(error) =
                crate::host_setup::set_up_workers(places, system, &ssh, &host, doing)
            {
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
    crate::output::answer_line(format!(
        "builds keeps {} booted on each host that keeps simulator devices",
        crate::text::counted(
            self::count(places)?,
            "simulator device",
            "simulator devices"
        )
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
