//! Hosts: the Macs builds can run a job on. This Mac is always one (`local`);
//! `builds host add` records another, reached over ssh. builds keeps the list
//! in the file `hosts` beside the lists folder, one `<name> <target> <cores>
//! [<speed>]` per line, with a line `band <name> <low> <high>` for each host
//! (this Mac included) that has a load band (host_band.rs). builds asks each
//! host for its load, cores, free disk and memory, and whether
//! git runs there, when `builds host list` or `builds remote run` needs them.
//!
//! A host refuses jobs when it answers but cannot start one: git fails there
//! (as when its Xcode license is not accepted), or sending a job's commit or
//! claiming a worktree for it failed there. builds records each such host in
//! the folder `host-refusals` beside `hosts`, one file per host holding when it
//! first refused and what it said, and passes over a host recorded there. A
//! probe that finds the host answering and git running removes the record, so
//! the next pick may choose the host again.
//!
//! A host refuses the app builds of lanes that build with Xcode (mac, ios)
//! when its Xcode cannot start (xcode.rs): an app build whose step failed that
//! way records the host, this Mac included, in the folder
//! `host-xcode-failures` the same way, and those lanes skip the host's app
//! checkouts. No probe can find out whether Xcode starts
//! again, so the record stays until `builds host clear-xcode` removes it,
//! once someone has run the fix xcodebuild named on the host. An app build
//! whose step timed out turning on automation mode for UI tests records the
//! host in the folder `host-ui-automation-failures`, with the same effect,
//! until `builds host setup` finds the settings that UI tests need in place there
//! (ui_test_settings.rs). An app build of a lane that uses the iOS simulator
//! whose host has no iOS runtime it can use (simulator.rs `Unusable`) records
//! the host in the folder `host-simulator-failures`, and those lanes skip
//! its app checkouts until `builds host setup` sets up its runtime
//! (host_setup.rs).
//!
//! host_installed.rs checks what each host has set up for builds' jobs, and
//! host_setup.rs sets a host up to take jobs.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::checkout::parallel_map;
use crate::fail;
use crate::fail::{Context, Fail, Result};
use crate::host_band::Band;
use crate::host_memory::Memory;
use crate::places::Places;
use crate::system::{Program, System};
use crate::text::{human, local_minute};
use crate::tool::Tool;

/// The name of this Mac among the hosts. No other host may take it.
pub const LOCAL: &str = "local";

/// How long ssh waits to connect before it counts a host as unreachable.
const CONNECT_SECONDS: u32 = 10;

/// How often ssh asks a connected host whether it still answers, and how many
/// questions in a row may go unanswered before ssh ends the connection: a
/// connection to a host that stopped answering ends within a minute.
const ALIVE_SECONDS: u32 = 15;
const ALIVE_MISSES: u32 = 4;

/// How builds runs a script on a host: over the system's ssh to another Mac,
/// or with sh on this Mac, with the system's programs (system.rs) either way.
#[derive(Clone, Debug)]
pub struct Ssh {
    system: System,
}

impl Ssh {
    /// The way <system> runs scripts on hosts (`System::ssh`).
    pub fn of(system: System) -> Ssh {
        Ssh { system }
    }

    /// The programs the scripts run.
    pub fn system(&self) -> &System {
        &self.system
    }

    /// The options every connection takes: never ask for a password, and give
    /// up on a host that does not answer, whether while connecting or later.
    fn options() -> [String; 8] {
        [
            "-o".to_string(),
            "BatchMode=yes".to_string(),
            "-o".to_string(),
            format!("ConnectTimeout={CONNECT_SECONDS}"),
            "-o".to_string(),
            format!("ServerAliveInterval={ALIVE_SECONDS}"),
            "-o".to_string(),
            format!("ServerAliveCountMax={ALIVE_MISSES}"),
        ]
    }

    /// `ssh <options> [-t] <target> sh -c <script>`, with the system's
    /// programs (`System::script`) and a terminal on the host when
    /// <terminal> says so.
    pub fn command(&self, target: &str, script: &str, terminal: Terminal) -> Result<Command> {
        let mut command = self.system.command(Program::Ssh)?;
        command.args(Self::options());
        if terminal == Terminal::Person {
            command.arg("-t");
        }
        command
            .arg(target)
            .arg(format!("sh -c {}", sh_quote(&self.system.script(script))));
        Ok(command)
    }

    /// What git runs for `ssh` when it pushes to `<target>:<path>`.
    pub fn git_command(&self) -> Result<String> {
        Ok(format!(
            "{} {}",
            sh_quote(&self.system.path(Program::Ssh)?.to_string_lossy()),
            Self::options().join(" ")
        ))
    }
}

/// Whether a command run over ssh gets a terminal on the host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Terminal {
    /// No terminal: builds reads what the command prints.
    None,
    /// A terminal (`ssh -t`) joined to this one, so a program on the host,
    /// such as sudo, can ask the person at this terminal for a password.
    Person,
}

/// The command that runs <script> on <host>: `ssh` to its target, or `sh -c`
/// here, with the system's programs either way. <terminal> says whether a
/// person at this terminal can answer it.
pub fn command_at(ssh: &Ssh, host: &Host, script: &str, terminal: Terminal) -> Result<Command> {
    command_on(ssh, host.target.as_deref(), script, terminal)
}

/// The command that runs <script> on the host <target> names, or on this Mac
/// for None, as `command_at` says.
fn command_on(
    ssh: &Ssh,
    target: Option<&str>,
    script: &str,
    terminal: Terminal,
) -> Result<Command> {
    match target {
        Some(target) => ssh.command(target, script, terminal),
        None => Ok(ssh.system.sh(script)),
    }
}

/// The command's exit status and output, or why it could not run.
pub fn command_output(
    mut command: Command,
    what: &str,
) -> std::result::Result<std::process::Output, String> {
    command
        .stdin(Stdio::null())
        .output()
        .map_err(|error| format!("running {what}: {error}"))
}

/// What <command> printed when it exited successfully, or why it failed.
pub fn output_of(command: Command, what: &str) -> std::result::Result<String, String> {
    let output = command_output(command, what)?;
    if !output.status.success() {
        return Err(format!(
            "{what} failed ({}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// What <script> printed on <host> when it exited successfully, or why it
/// failed, naming <what>.
pub fn output_at(
    ssh: &Ssh,
    host: &Host,
    script: &str,
    what: &str,
) -> std::result::Result<String, String> {
    output_of(
        command_at(ssh, host, script, Terminal::None).map_err(Fail::text)?,
        what,
    )
}

/// Runs <script> on <host> with this terminal as its input and output, so
/// sudo there can ask the person for the password.
pub fn run_at_terminal(ssh: &Ssh, host: &Host, script: &str) -> Result<()> {
    let status = command_at(ssh, host, script, Terminal::Person)?
        .status()
        .context(|| format!("running sudo on {}", place(&host.name)))?;
    if !status.success() {
        fail!("sudo on {} failed ({status})", place(&host.name));
    }
    Ok(())
}

/// One sudo step of `builds host setup` on host <name>: <lacking> says what
/// is off there, naming the host, and <commands> turn it on. With a person
/// at this terminal (<at_terminal>), it runs the commands there in one
/// script through <run>, which fails when sudo or a command exits non-zero,
/// and that failure fails the step. With no one at the terminal, it runs
/// nothing and fails. Each failure names the commands to run on the host.
pub fn sudo_step(
    name: &str,
    at_terminal: bool,
    lacking: &str,
    commands: &[String],
    run: &mut dyn FnMut(&str) -> Result<()>,
) -> Result<()> {
    let place = place(name);
    let shown = shown_commands(commands);
    let then = format!("Run {shown} on {place}, then `builds host setup {name}` checks again");
    if !at_terminal {
        fail!("{lacking}, and no one is at this terminal to type the sudo password. {then}");
    }
    crate::output::note(format!(
        "running {shown} on {place} through sudo, which asks for the password there"
    ));
    if let Err(failed) = run(&commands.join(" && ")) {
        fail!("{lacking}, and {}. {then}", failed.text());
    }
    Ok(())
}

/// <commands>, each in backticks, for a person to read and run.
pub fn shown_commands(commands: &[String]) -> String {
    commands
        .iter()
        .map(|command| format!("`{command}`"))
        .collect::<Vec<_>>()
        .join("; ")
}

/// The value of the first line `<key>=<value>` in <text>, which a script
/// run on a host printed, without the spaces around it.
pub fn answer_value<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.lines()
        .find_map(|line| line.strip_prefix(key)?.strip_prefix('='))
        .map(str::trim)
}

/// <text> as one word for a POSIX shell.
pub fn sh_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// The command a person runs to run <script> on the host whose ssh target
/// is <target>: over ssh, with the script quoted, or as it is on this Mac
/// (no target).
pub fn person_command(target: Option<&str>, script: &str) -> String {
    match target {
        Some(target) => format!("ssh {target} {}", sh_quote(script)),
        None => script.to_string(),
    }
}

/// `host m1`, or `this Mac` for this Mac: how a line names host <name>.
pub fn place(name: &str) -> String {
    if name == LOCAL {
        "this Mac".to_string()
    } else {
        format!("host {name}")
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Host {
    pub name: String,
    /// The ssh target (`user@machine`); None for this Mac.
    pub target: Option<String>,
    pub cores: u32,
    /// How fast one of its cores compiles against one of this Mac's
    /// (`core_speed`), measured by `builds host setup`: 1 for this Mac, None
    /// for a host added and not yet set up.
    pub speed: Option<f64>,
    /// The 5-minute load that health aims to keep the host in
    /// (`builds host band`); None for a host that keeps the shares of its
    /// cores.
    pub band: Option<Band>,
}

impl Host {
    /// This Mac, with the cores it has.
    pub fn local() -> Host {
        Host {
            name: LOCAL.to_string(),
            target: None,
            cores: std::thread::available_parallelism().map_or(1, |n| n.get() as u32),
            speed: Some(1.0),
            band: None,
        }
    }

    /// The host's band, or the shares of <cores> when it has none.
    pub fn band_for(&self, cores: u32) -> Band {
        self.band.unwrap_or_else(|| Band::of_cores(cores))
    }

    pub fn describe(&self) -> String {
        match &self.target {
            Some(target) => target.clone(),
            None => "this Mac".to_string(),
        }
    }
}

/// What a host said about itself when asked.
#[derive(Clone, Debug, PartialEq)]
pub struct Probe {
    /// The host's OS and processor.
    pub platform: crate::host_platform::Platform,
    pub cores: u32,
    /// The 1, 5 and 15-minute load averages.
    pub load: [f64; 3],
    pub free_kib: u64,
    /// The share of the CPU that sat idle over the last three
    /// seconds, as a percentage (`PROBE_SCRIPT`): the cores the host can run
    /// more work on now, which the load average lags behind (the 5-minute
    /// load still shows a burst of compiles after it ends).
    pub cpu_idle_percent: f64,
    pub memory: Memory,
    /// What git printed when it failed on the host, in the shell that a job's
    /// push reaches: every job runs git there, so the host refuses every job.
    /// None when git runs.
    pub git_fails: Option<String>,
    /// What the host has of cargo-nextest, cargo-mutants and node
    /// (`cargo_program::NEXTEST.version`, `MUTANTS.version` and
    /// `NODE.version` are the versions builds installs).
    pub nextest: crate::cargo_program::Has,
    pub mutants: crate::cargo_program::Has,
    pub node: crate::cargo_program::Has,
    /// The user's processes and the limit on them (proc_limit.rs).
    pub processes: crate::proc_limit::ProcessUse,
}

/// A host's cores and its one-minute load average at one moment.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Load {
    pub cores: u32,
    pub one_minute: f64,
}

impl Load {
    /// This Mac's cores and load now.
    pub fn here() -> Load {
        Load {
            cores: crate::procs::cores() as u32,
            one_minute: crate::procs::load_average()[0],
        }
    }

    /// The load that a store row's `cores` and `load` columns hold, when the
    /// row has both.
    pub fn from_columns(cores: Option<i64>, one_minute: Option<f64>) -> Option<Load> {
        cores.zip(one_minute).map(|(cores, one_minute)| Load {
            cores: cores as u32,
            one_minute,
        })
    }

    /// `load 21/14`: the load average, rounded, over the cores.
    pub fn text(&self) -> String {
        format!("load {:.0}/{}", self.one_minute, self.cores)
    }
}

impl Probe {
    /// The host's cores and one-minute load when it answered.
    pub fn load(&self) -> Load {
        Load {
            cores: self.cores,
            one_minute: self.load[0],
        }
    }

    pub fn load_per_core(&self) -> f64 {
        self.load[0] / f64::from(self.cores.max(1))
    }

    /// The cores nothing is using: the cores minus the one-minute load
    /// average, below zero for a host with more work than cores.
    pub fn room(&self) -> f64 {
        f64::from(self.cores) - self.load[0]
    }

    /// The cores the host can run more work on: its cores times the share of
    /// its CPU that sat idle, and none while the kernel reports memory
    /// pressure at warning or critical, since more builds would then swap.
    /// App checkouts are placed by this (lane_size.rs), not by `room`, which
    /// the lagging load average sets.
    pub fn free_cores(&self) -> f64 {
        if self.memory.under_pressure() {
            return 0.0;
        }
        f64::from(self.cores) * self.cpu_idle_percent / 100.0
    }

    /// `room`, less the load of <runs> builds that started too recently
    /// for the load average to show them (cargo_starts.rs): cargo runs one
    /// compile job per core, so each counts as the host's cores.
    pub fn room_after(&self, runs: u32) -> f64 {
        self.room() - f64::from(runs) * f64::from(self.cores)
    }
}

/// Runs on the host to print what `parse_probe` reads, after the lines that
/// name its platform (`host_platform::SCRIPT`), which set `os`: macOS's
/// sysctl names the cores and load, and Linux's nproc and /proc/loadavg do.
/// On another host, git runs in the shell ssh starts, with no PATH of
/// builds' own, as the `git-receive-pack` that a job's push starts there
/// does; on this Mac, it runs as a job's git here does.
const PROBE_SCRIPT: &str = r#"case "$os" in
Darwin)
  echo cores=$(sysctl -n hw.ncpu)
  echo load=$(sysctl -n vm.loadavg | tr -d '{}')
  ;;
*)
  echo cores=$(nproc)
  echo load=$(cut -d ' ' -f 1-3 /proc/loadavg)
  ;;
esac
echo free_kib=$(df -Pk "$HOME" | awk 'NR==2{print $4}')
case "$os" in
Darwin) echo cpu_idle_percent=$(top -l 2 -n 0 -s 3 2>&1 | awk '/^CPU usage/{line=$0} END{if (match(line, /[0-9.]+% idle/)) printf "%s", substr(line, RSTART, RLENGTH - 6)}') ;;
*) echo cpu_idle_percent=$( (head -n 1 /proc/stat; sleep 3; head -n 1 /proc/stat) | awk '{t = 0; for (i = 2; i <= 9; i++) t += $i; if (NR == 1) { t1 = t; i1 = $5 + $6 } else if (t > t1) printf "%.1f", ($5 + $6 - i1) * 100 / (t - t1)}') ;;
esac
if ! said=$(git --version 2>&1); then echo "git_fails=$(printf '%s' "$said" | tr '\n' ' ')"; fi
"#;

/// The script every host runs to answer a probe, this Mac included: the
/// platform's lines, `PROBE_SCRIPT`, then the memory script, then the lines
/// of each program builds installs and the process lines.
fn probe_script() -> String {
    format!(
        "{}\n{PROBE_SCRIPT}{}\n{}\n{}\n{}\n{}",
        crate::host_platform::SCRIPT,
        crate::host_memory::SCRIPT,
        crate::cargo_program::NEXTEST.probe_lines(),
        crate::cargo_program::MUTANTS.probe_lines(),
        crate::cargo_program::NODE.probe_lines(),
        crate::proc_limit::PROBE_LINES
    )
}

/// Reads what `probe_script` printed.
pub fn parse_probe(text: &str) -> Result<Probe> {
    let value = |key: &str| -> Result<&str> {
        match text
            .lines()
            .find_map(|line| line.strip_prefix(&format!("{key}=")))
        {
            Some(value) => Ok(value.trim()),
            None => fail!("the host's answer has no {key}: {text:?}"),
        }
    };
    let cores: u32 = value("cores")?
        .parse()
        .context(|| "reading the host's cores".to_string())?;
    let averages: Vec<f64> = value("load")?
        .split_whitespace()
        .map(|average| {
            average
                .parse()
                .context(|| "reading the host's load average".to_string())
        })
        .collect::<Result<_>>()?;
    let Ok(load) = <[f64; 3]>::try_from(averages) else {
        fail!(
            "the host's load has not three averages: {:?}",
            value("load")?
        );
    };
    let free_kib: u64 = value("free_kib")?
        .parse()
        .context(|| "reading the host's free disk".to_string())?;
    let cpu_idle_percent: f64 = value("cpu_idle_percent")?
        .parse()
        .context(|| "reading the host's idle CPU share".to_string())?;
    let git_fails = text
        .lines()
        .find_map(|line| line.strip_prefix("git_fails="))
        .map(|said| said.trim().to_string());
    Ok(Probe {
        platform: crate::host_platform::Platform::parse(text)?,
        cores,
        load,
        free_kib,
        cpu_idle_percent,
        memory: Memory::parse(text)?,
        git_fails,
        nextest: crate::cargo_program::NEXTEST.parse_has(text),
        mutants: crate::cargo_program::MUTANTS.parse_has(text),
        node: crate::cargo_program::NODE.parse_has(text),
        processes: crate::proc_limit::parse(text)?,
    })
}

/// Runs `probe_script` on the host <target> names, or on this Mac for None,
/// and reads its answer. The error says what ssh or the script printed.
pub fn read_probe(ssh: &Ssh, target: Option<&str>) -> std::result::Result<Probe, String> {
    let command = command_on(ssh, target, &probe_script(), Terminal::None).map_err(Fail::text)?;
    let what = match target {
        Some(target) => format!("ssh to {target}"),
        None => "probing this Mac".to_string(),
    };
    let said = output_of(command, &what)?;
    parse_probe(&said).map_err(|fail| fail.text())
}

/// Asks <host>, and keeps its record of refusing jobs current with the
/// answer: `probe` records a host whose git fails as refusing jobs, and
/// removes the record of a host whose git runs. A host that does not answer
/// keeps its record as it is.
pub fn probe(places: &Places, ssh: &Ssh, host: &Host) -> std::result::Result<Probe, String> {
    let mut probe = read_probe(ssh, host.target.as_deref())?;
    probe.memory.swap_grew_mib = crate::swap_readings::note(
        &places.home,
        &host.name,
        crate::app_timing::now(),
        probe.memory.swap_used_mib,
    )
    .map_err(|fail| fail.text())?;
    let kept = match &probe.git_fails {
        Some(said) => record_refusal(
            places,
            Refused::Jobs,
            &host.name,
            &format!("git fails there: {said}"),
        ),
        None => clear_refusal(places, Refused::Jobs, &host.name),
    };
    kept.map_err(|fail| fail.text())?;
    Ok(probe)
}

/// What <host>'s memory is doing: the memory part of a probe, without the CPU
/// reading that takes seconds, with the growth of its swap over the last
/// minutes (`swap_readings`).
pub fn read_memory(places: &Places, ssh: &Ssh, host: &Host) -> std::result::Result<Memory, String> {
    let script = format!(
        "{}\n{}",
        crate::host_platform::SCRIPT,
        crate::host_memory::SCRIPT
    );
    let what = format!("reading the memory of {}", place(&host.name));
    let said = output_at(ssh, host, &script, &what)?;
    let mut memory = Memory::parse(&said).map_err(|fail| format!("{what}: {}", fail.text()))?;
    memory.swap_grew_mib = crate::swap_readings::note(
        &places.home,
        &host.name,
        crate::app_timing::now(),
        memory.swap_used_mib,
    )
    .map_err(|fail| fail.text())?;
    Ok(memory)
}

/// What a host refuses.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Refused {
    /// Every job: git fails there, or a job could not start there.
    Jobs,
    /// The app builds of some lanes, for the reason <AppFault> gives.
    AppBuilds(AppFault),
}

/// Why a host refuses the app builds of some lanes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum AppFault {
    /// Its Xcode cannot start.
    Xcode,
    /// Its UI tests timed out turning on automation mode, which asks for a
    /// password there (ui_test_settings.rs).
    UiAutomation,
    /// It has no iOS simulator runtime the lanes that use the simulator can
    /// use (simulator.rs `Unusable`).
    Simulator,
}

impl Refused {
    const ALL: [Refused; 4] = [
        Refused::Jobs,
        Refused::AppBuilds(AppFault::Xcode),
        Refused::AppBuilds(AppFault::UiAutomation),
        Refused::AppBuilds(AppFault::Simulator),
    ];

    /// The folder of its records, beside the hosts file.
    fn dir(self, places: &Places) -> PathBuf {
        hosts_file(places).with_file_name(match self {
            Refused::Jobs => "host-refusals",
            Refused::AppBuilds(AppFault::Xcode) => "host-xcode-failures",
            Refused::AppBuilds(AppFault::UiAutomation) => "host-ui-automation-failures",
            Refused::AppBuilds(AppFault::Simulator) => "host-simulator-failures",
        })
    }
}

impl AppFault {
    /// Whether a host recorded this way refuses <lane>'s app builds, by the
    /// facts of the lane's platform (app_platform.rs).
    pub fn refuses(self, lane: crate::lane::Lane) -> bool {
        let row = crate::app_platform::of(lane);
        match self {
            AppFault::Xcode | AppFault::UiAutomation => row.builds_with_xcode(),
            AppFault::Simulator => row.uses_simulator(),
        }
    }

    /// The words that say why a host recorded this way, having said <said>,
    /// refuses app builds, after the host's name: "its Xcode cannot start".
    pub fn words(self, said: &str) -> String {
        match self {
            AppFault::Xcode => crate::host_display::MoveReason::XcodeCannotStart.words(),
            AppFault::UiAutomation => crate::host_display::MoveReason::UiAutomationTimesOut.words(),
            AppFault::Simulator => said.to_string(),
        }
    }
}

/// A host that refused work, as its kind's folder records it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    pub host: String,
    pub refused: Refused,
    /// When it first refused, seconds since 1970.
    pub at: i64,
    /// What the host said.
    pub said: String,
}

/// Records that host <name> refused <refused>, saying <said>. A host already
/// recorded keeps the time of its first refusal and what it said then.
pub fn record_refusal(places: &Places, refused: Refused, name: &str, said: &str) -> Result<()> {
    let dir = refused.dir(places);
    let file = dir.join(name);
    if file.exists() {
        return Ok(());
    }
    std::fs::create_dir_all(&dir).context(|| format!("creating {}", dir.display()))?;
    let at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs() as i64);
    let part = dir.join(format!(".{name}.{}", std::process::id()));
    std::fs::write(&part, format!("{at}\n{said}\n"))
        .context(|| format!("writing {}", part.display()))?;
    std::fs::rename(&part, &file).context(|| format!("replacing {}", file.display()))
}

/// Removes host <name>'s record of refusing <refused>, when it has one.
pub fn clear_refusal(places: &Places, refused: Refused, name: &str) -> Result<()> {
    let file = refused.dir(places).join(name);
    match std::fs::remove_file(&file) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => fail!("removing {}: {error}", file.display()),
    }
}

/// Every recorded refusal of a host still recorded (this Mac is always one),
/// by host name, then by what it refuses.
pub fn refusals(places: &Places) -> Result<Vec<Refusal>> {
    let hosts = all(places)?;
    let mut found = Vec::new();
    for refused in Refused::ALL {
        found.extend(refusals_of(places, refused, &hosts)?);
    }
    found.sort_by(|a, b| (&a.host, a.refused).cmp(&(&b.host, b.refused)));
    Ok(found)
}

/// A host's record of refusing some lanes' app builds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppRefusal {
    pub host: String,
    pub fault: AppFault,
    /// What the host said.
    pub said: String,
}

impl AppRefusal {
    /// Why the host refuses app builds, after its name.
    pub fn words(&self) -> String {
        self.fault.words(&self.said)
    }
}

/// The records of hosts that refuse <lane>'s app builds
/// (`AppFault::refuses`), so the lane runs on another host.
pub fn refusing_builds_of(places: &Places, lane: crate::lane::Lane) -> Result<Vec<AppRefusal>> {
    Ok(refusals(places)?
        .into_iter()
        .filter_map(|refusal| match refusal.refused {
            Refused::AppBuilds(fault) if fault.refuses(lane) => Some(AppRefusal {
                host: refusal.host,
                fault,
                said: refusal.said,
            }),
            _ => None,
        })
        .collect())
}

/// The records of hosts among <hosts> that refuse <refused>.
fn refusals_of(places: &Places, refused: Refused, hosts: &[Host]) -> Result<Vec<Refusal>> {
    let dir = refused.dir(places);
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => fail!("listing {}: {error}", dir.display()),
    };
    let mut found = Vec::new();
    for entry in entries {
        let path = entry
            .context(|| format!("listing {}", dir.display()))?
            .path();
        let name = crate::checkout::file_name(&path);
        // A file being written starts with a dot.
        if name.starts_with('.') || !hosts.iter().any(|host| host.name == name) {
            continue;
        }
        let text =
            std::fs::read_to_string(&path).context(|| format!("reading {}", path.display()))?;
        let (at, said) = text.split_once('\n').unwrap_or((&text, ""));
        found.push(Refusal {
            host: name,
            refused,
            at: at
                .trim()
                .parse()
                .context(|| format!("reading the time in {}", path.display()))?,
            said: said.trim().to_string(),
        });
    }
    found.sort_by(|a, b| a.host.cmp(&b.host));
    Ok(found)
}

/// The line for <refusal> under "needs action". For a host whose UI tests
/// timed out, this line says nothing about the host's settings, so `builds
/// health` prints the line that `ui_test_settings::findings` writes with
/// them instead.
pub fn refusal_finding(refusal: &Refusal) -> crate::health::Advice {
    let name = &refusal.host;
    let at = local_minute(refusal.at);
    let said = refusal.said.trim_end_matches('.');
    match refusal.refused {
        Refused::Jobs => crate::health::Advice::run(
            format!(
                "host {name} refuses jobs (since {at}), so builds runs its jobs on this Mac. {name} said: {said}. Fix what {name} said on {name}. builds uses {name} again once a probe finds it answering with git running. Each builds cargo that may leave this Mac probes it; to probe every host now, run"
            ),
            "builds host list".to_string(),
        ),
        Refused::AppBuilds(AppFault::Xcode) => {
            let fix = match crate::xcode::fix_named_in(&refusal.said) {
                Some(fix) => format!("Run sudo {fix} on {name}"),
                None => format!("Fix what xcodebuild said on {name}"),
            };
            crate::host_display::finding(
                name,
                &crate::host_display::Reason::MovesLane(
                    crate::host_display::MoveReason::XcodeCannotStart,
                ),
                &format!(" (since {at}; xcodebuild said: {said})"),
                &format!("{fix}, then tell builds to use {name} again with"),
                Some(format!("builds host clear-xcode {name}")),
            )
        }
        Refused::AppBuilds(AppFault::UiAutomation) => {
            crate::ui_test_settings::finding(name, Some(refusal), None)
        }
        Refused::AppBuilds(AppFault::Simulator) => crate::health::Advice::run(
            format!(
                "host {name} cannot run iOS simulator runs (since {at}): {said}. App builds of lanes that use the simulator skip its app checkouts. To install the iOS runtime build of its Xcode, delete every other iOS runtime and their devices, and use {name} again, run"
            ),
            format!("builds host setup {name}"),
        ),
    }
}

/// Why a host cannot take a job.
#[derive(Clone, Debug, PartialEq)]
pub enum PassedOver {
    /// The host did not answer its probe; <error> says why.
    Unreachable { host: String, error: String },
    /// The host has less free disk than the floor.
    UnderFloor {
        host: String,
        free_kib: u64,
        floor_kib: u64,
    },
    /// Git fails on the host, as <said>, so it refuses every job.
    GitFails { host: String, said: String },
    /// `builds host setup` has not measured the host's core speed.
    NoSpeed { host: String },
    /// The host runs more than its memory takes (`Memory::short`), so a new
    /// run would make it swap more.
    MemoryShort {
        host: String,
        why: crate::host_memory::Short,
    },
}

impl std::fmt::Display for PassedOver {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PassedOver::Unreachable { host, error } => {
                write!(out, "{host} is unreachable ({error})")
            }
            PassedOver::UnderFloor {
                host,
                free_kib,
                floor_kib,
            } => write!(
                out,
                "{host} has {} free, under the floor of {}",
                human(*free_kib),
                human(*floor_kib)
            ),
            PassedOver::GitFails { host, said } => {
                write!(out, "{host} refuses jobs (git fails there: {said})")
            }
            PassedOver::NoSpeed { host } => write!(
                out,
                "{host} has no measured core speed (`builds host setup {host}`)"
            ),
            PassedOver::MemoryShort { host, why } => {
                write!(out, "{host} takes no new run, since {}", why.words())
            }
        }
    }
}

/// Why <probe> keeps <host> from taking a job, or None when it can take one:
/// it does not answer, its free disk is under <floor_kib>, it refuses jobs, or
/// its memory is short (`Memory::short`).
pub fn passed_over(
    host: &Host,
    probe: &std::result::Result<Probe, String>,
    floor_kib: u64,
) -> Option<PassedOver> {
    let name = host.name.clone();
    match probe {
        Err(error) => Some(PassedOver::Unreachable {
            host: name,
            error: error.clone(),
        }),
        Ok(probe) if probe.free_kib < floor_kib => Some(PassedOver::UnderFloor {
            host: name,
            free_kib: probe.free_kib,
            floor_kib,
        }),
        Ok(Probe {
            git_fails: Some(said),
            ..
        }) => Some(PassedOver::GitFails {
            host: name,
            said: said.clone(),
        }),
        Ok(probe) => probe
            .memory
            .short()
            .map(|why| PassedOver::MemoryShort { host: name, why }),
    }
}

/// The file the hosts are kept in, beside the lists folder.
pub fn hosts_file(places: &Places) -> PathBuf {
    places.lists.parent().unwrap_or(&places.lists).join("hosts")
}

/// What the hosts file holds: the recorded remote hosts, in the order they
/// were added, each with its band, and this Mac's band.
#[derive(Clone, Debug, PartialEq)]
pub struct HostsFile {
    pub remote: Vec<Host>,
    pub local_band: Option<Band>,
}

/// The recorded remote hosts, in the order they were added.
pub fn read_remote(places: &Places) -> Result<Vec<Host>> {
    Ok(read_file(places)?.remote)
}

/// The host <name> that `builds host list` shows, this Mac included; fails
/// when it has none.
pub fn named(places: &Places, name: &str) -> Result<Host> {
    match all(places)?.into_iter().find(|host| host.name == name) {
        Some(host) => Ok(host),
        None => fail!("no host named {name} (`builds host list`)"),
    }
}

/// The recorded host <name>, which <entry> (an app checkout, `m1:mac-1`) is
/// on; fails when `builds host list` has no such host.
pub fn remote_named(places: &Places, entry: &str, name: &str) -> Result<Host> {
    match read_remote(places)?
        .into_iter()
        .find(|host| host.name == name)
    {
        Some(host) => Ok(host),
        None => fail!("{entry} is on host {name}, which `builds host list` does not have"),
    }
}

/// Reads the hosts file; a file that is not there holds nothing.
pub fn read_file(places: &Places) -> Result<HostsFile> {
    let file = hosts_file(places);
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(HostsFile {
                remote: Vec::new(),
                local_band: None,
            });
        }
        Err(error) => fail!("reading {}: {error}", file.display()),
    };
    let mut hosts: Vec<Host> = Vec::new();
    let mut bands: Vec<(String, Band)> = Vec::new();
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if let [word, name, low, high] = fields[..]
            && word == crate::host_band::LINE_WORD
        {
            let band = match Band::parse(low, high) {
                Ok(band) => band,
                Err(fault) => fail!(
                    "{} has a band that is not valid ({}): {line}",
                    file.display(),
                    fault.text()
                ),
            };
            bands.push((name.to_string(), band));
            continue;
        }
        let (name, target, cores, speed) = match fields[..] {
            [name, target, cores] => (name, target, cores, None),
            [name, target, cores, speed] => (name, target, cores, Some(speed)),
            _ => fail!(
                "{} has a line that is not `<name> <target> <cores> [<speed>]` or `band <name> <low> <high>`: {line}",
                file.display()
            ),
        };
        let speed = match speed {
            None => None,
            Some(text) => match text.parse::<f64>() {
                Ok(speed) if speed > 0.0 && speed.is_finite() => Some(speed),
                _ => fail!(
                    "{} has a speed that is not a positive number: {line}",
                    file.display()
                ),
            },
        };
        hosts.push(Host {
            name: name.to_string(),
            target: Some(target.to_string()),
            cores: cores
                .parse()
                .context(|| format!("reading the cores in {}", file.display()))?,
            speed,
            band: None,
        });
    }
    let mut local_band = None;
    for (name, band) in bands {
        if name == LOCAL {
            local_band = Some(band);
        } else if let Some(host) = hosts.iter_mut().find(|host| host.name == name) {
            host.band = Some(band);
        } else {
            fail!(
                "{} has a band for {name}, which is not a recorded host",
                file.display()
            );
        }
    }
    Ok(HostsFile {
        remote: hosts,
        local_band,
    })
}

/// Applies <apply> to what the hosts file holds and writes the result, under
/// the lock on `hosts.lock` beside it from before the read until after the
/// write, so changes made at once are all kept. Every change to the file goes
/// through here. When <apply> fails, the file stays as it was.
fn change<T>(places: &Places, apply: impl FnOnce(&mut HostsFile) -> Result<T>) -> Result<T> {
    let file = hosts_file(places);
    let dir = file.parent().expect("a file has a folder");
    std::fs::create_dir_all(dir).context(|| format!("creating {}", dir.display()))?;
    let _one_at_a_time = crate::flock::lock_creating(&file.with_extension("lock"), libc::LOCK_EX)?;
    let mut hosts = read_file(places)?;
    let changed = apply(&mut hosts)?;
    write_file(&file, &hosts)?;
    Ok(changed)
}

fn write_file(file: &Path, hosts: &HostsFile) -> Result<()> {
    let mut text: String = hosts
        .remote
        .iter()
        .map(|host| {
            let target = host
                .target
                .as_deref()
                .expect("a recorded host has a target");
            match host.speed {
                Some(speed) => format!("{} {target} {} {speed:.3}\n", host.name, host.cores),
                None => format!("{} {target} {}\n", host.name, host.cores),
            }
        })
        .collect();
    let bands = std::iter::once((LOCAL, hosts.local_band)).chain(
        hosts
            .remote
            .iter()
            .map(|host| (host.name.as_str(), host.band)),
    );
    for (name, band) in bands {
        if let Some(band) = band {
            text.push_str(&band.line(name));
        }
    }
    crate::whole_file::write(file, text)
}

/// Records <speed> as host <name>'s core speed against this Mac's.
pub fn record_speed(places: &Places, name: &str, speed: f64) -> Result<()> {
    change(places, |file| {
        let Some(recorded) = file
            .remote
            .iter_mut()
            .find(|recorded| recorded.name == name)
        else {
            fail!("host {name} is no longer recorded");
        };
        recorded.speed = Some(speed);
        Ok(())
    })
}

/// Records <band> as host <name>'s load band, or removes the band when
/// <band> is None. <name> is `local` for this Mac or a recorded host.
pub fn set_band(places: &Places, name: &str, band: Option<Band>) -> Result<()> {
    change(places, |file| {
        if name == LOCAL {
            file.local_band = band;
        } else if let Some(host) = file.remote.iter_mut().find(|host| host.name == name) {
            host.band = band;
        } else {
            fail!("no host named {name} (`builds host list`)");
        }
        Ok(())
    })
}

/// This Mac with the load band `builds host band local` set, if any.
pub fn local_host(places: &Places) -> Result<Host> {
    let mut local = Host::local();
    local.band = read_file(places)?.local_band;
    Ok(local)
}

/// This Mac, then every recorded host.
pub fn all(places: &Places) -> Result<Vec<Host>> {
    let mut hosts = vec![local_host(places)?];
    hosts.extend(read_file(places)?.remote);
    Ok(hosts)
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Records <name> as the ssh target <target>, with the cores the host reports.
/// Fails, naming the host and ssh's message, when the host does not answer.
pub fn add(places: &Places, ssh: &Ssh, name: &str, target: &str) -> Result<Host> {
    if !valid_name(name) {
        fail!("host name {name:?} must be lowercase letters, digits and dashes");
    }
    if name == LOCAL {
        fail!("{LOCAL} is this Mac, which is always a host");
    }
    if name == crate::host_band::LINE_WORD {
        fail!(
            "{name:?} starts the lines of the hosts file that hold load bands, so no host may take it"
        );
    }
    if target.is_empty() || target.starts_with('-') || target.contains(char::is_whitespace) {
        fail!("{target:?} is not an ssh target (user@machine)");
    }
    // The probe runs before the change, so no other change waits for ssh.
    let probe = match read_probe(ssh, Some(target)) {
        Ok(probe) => probe,
        Err(error) => fail!("host {name} is not reachable: {error}"),
    };
    let host = Host {
        name: name.to_string(),
        target: Some(target.to_string()),
        cores: probe.cores,
        speed: None,
        band: None,
    };
    change(places, |file| {
        if file.remote.iter().any(|host| host.name == name) {
            fail!("host {name} is already recorded; `builds host remove {name}` first");
        }
        file.remote.push(host.clone());
        Ok(())
    })?;
    Ok(host)
}

pub fn remove(places: &Places, name: &str) -> Result<()> {
    change(places, |file| {
        let Some(at) = file.remote.iter().position(|host| host.name == name) else {
            if name == LOCAL {
                fail!("{LOCAL} is this Mac, which is always a host");
            }
            fail!("no host named {name}");
        };
        file.remote.remove(at);
        Ok(())
    })?;
    for refused in Refused::ALL {
        clear_refusal(places, refused, name)?;
    }
    Ok(())
}

/// One line of `builds host list`.
pub fn list_line(host: &Host, probe: &std::result::Result<Probe, String>) -> String {
    match probe {
        Ok(probe) => format!(
            "{}  {}  {}  {} cores  load {:.2} per core  load band {}  {}  free {}  {}",
            host.name,
            host.describe(),
            probe.platform.text(),
            probe.cores,
            probe.load_per_core(),
            host.band_for(probe.cores).text(),
            probe.memory.text(),
            human(probe.free_kib),
            match &probe.git_fails {
                Some(said) => format!("refuses jobs: git fails there: {said}"),
                None => "reachable".to_string(),
            }
        ),
        Err(error) => format!(
            "{}  {}  {} cores  unreachable: {error}",
            host.name,
            host.describe(),
            host.cores
        ),
    }
}

/// The host to run on: the reachable one above the free-disk floor, of this
/// machine's OS, with the lowest load average per core (the first of
/// equals), and the line that says why. A command `builds remote run` is
/// given is one for this machine's OS. Fails, naming each host and what is
/// wrong with it, when none fits.
pub fn choose(
    hosts: &[(Host, std::result::Result<Probe, String>)],
    floor_kib: u64,
) -> Result<(Host, String)> {
    let here = crate::host_platform::Os::here();
    let mut best: Option<(&Host, &Probe)> = None;
    let mut skipped = Vec::new();
    for (host, probe) in hosts {
        if let Some(why) = passed_over(host, probe, floor_kib) {
            skipped.push(why.to_string());
        } else if let Ok(probe) = probe
            && probe.platform.os != here
        {
            skipped.push(format!(
                "{} runs {}, not {}",
                host.name,
                probe.platform.os.word(),
                here.word()
            ));
        } else if let Ok(probe) = probe
            && best.is_none_or(|(_, held)| probe.load_per_core() < held.load_per_core())
        {
            best = Some((host, probe));
        }
    }
    let Some((host, probe)) = best else {
        fail!("no host can take the job: {}", skipped.join("; "));
    };
    let mut why = format!(
        "host {}: load {:.2} per core, free {}",
        host.name,
        probe.load_per_core(),
        human(probe.free_kib)
    );
    for (other, other_probe) in hosts {
        if other.name != host.name
            && passed_over(other, other_probe, floor_kib).is_none()
            && let Ok(other_probe) = other_probe
            && other_probe.platform.os == here
        {
            why.push_str(&format!(
                "; {} {:.2}",
                other.name,
                other_probe.load_per_core()
            ));
        }
    }
    for skipped in skipped {
        why.push_str(&format!("; {skipped}"));
    }
    Ok((host.clone(), why))
}

/// Whether `builds cargo` may run a build on <host>, given its <probe>: its
/// probe and its measured core speed when it may, else why not. A host may
/// take one when `passed_over` finds nothing against it and `builds host
/// setup` measured its core speed.
pub fn takes_cargo<'a>(
    host: &Host,
    probe: &'a std::result::Result<Probe, String>,
    floor_kib: u64,
) -> std::result::Result<(&'a Probe, f64), PassedOver> {
    if let Some(why) = passed_over(host, probe, floor_kib) {
        return Err(why);
    }
    let Ok(probe) = probe else {
        unreachable!("passed_over passes over a host that did not answer");
    };
    match host.speed {
        Some(speed) => Ok((probe, speed)),
        None => Err(PassedOver::NoSpeed {
            host: host.name.clone(),
        }),
    }
}

/// What a `builds cargo` or `builds lake` command runs, as far as the hosts
/// that may take it are concerned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Runs {
    /// A subcommand that cargo itself provides and that runs no test.
    Cargo,
    /// `cargo test`, whose tests run page scripts in node: it needs node at
    /// its pinned version.
    Test,
    /// `cargo nextest`, which runs tests as `Test` does and needs
    /// cargo-nextest at its pinned version.
    Nextest,
    /// `cargo mutants`, which runs tests as `Test` does and needs
    /// cargo-mutants at its pinned version.
    Mutants,
    /// `lake build`, which needs Lean's toolchains: the host's setup for the
    /// job installs them (lean.rs).
    Lake,
}

/// Why a host cannot take a run that needs <program>: it has no <program> at
/// its pinned version, and has <has>.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LacksProgram {
    pub host: String,
    pub program: &'static crate::cargo_program::Program,
    pub has: crate::cargo_program::Has,
}

impl std::fmt::Display for LacksProgram {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        use crate::cargo_program::Has;
        let LacksProgram { host, program, has } = self;
        let (name, version) = (program.name, program.version);
        let fix = format!("`builds host setup {host}` installs {version}");
        match has {
            Has::Nothing => write!(out, "{host} has no {name} ({fix})"),
            Has::Version(has) => write!(out, "{host} has {name} {has}, not {version} ({fix})"),
            Has::Broken(said) => write!(out, "{host}'s {name} does not start: {said}"),
        }
    }
}

/// Why `builds cargo` cannot run <runs> on a host.
#[derive(Clone, Debug, PartialEq)]
pub enum CannotRun {
    /// The host takes no cargo job.
    PassedOver(PassedOver),
    /// The host takes cargo jobs but lacks what the run needs.
    LacksProgram(LacksProgram),
}

impl std::fmt::Display for CannotRun {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CannotRun::PassedOver(why) => why.fmt(out),
            CannotRun::LacksProgram(why) => why.fmt(out),
        }
    }
}

/// Whether `builds cargo` may run <runs> on <host>, given its <probe>: what
/// `takes_cargo` returns when the host may take cargo builds, and for a
/// run that needs programs also has them at their pinned versions.
pub fn takes_run<'a>(
    host: &Host,
    probe: &'a std::result::Result<Probe, String>,
    floor_kib: u64,
    runs: Runs,
) -> std::result::Result<(&'a Probe, f64), CannotRun> {
    let (probe, speed) = takes_cargo(host, probe, floor_kib).map_err(CannotRun::PassedOver)?;
    has_what_runs_needs(host, probe, runs).map_err(CannotRun::LacksProgram)?;
    Ok((probe, speed))
}

/// Whether <host>, which answered with <probe>, has each program <runs>
/// needs, at its pinned version: node for a run of tests, cargo-nextest for
/// a nextest run and cargo-mutants for a mutants run. The error names the
/// first it lacks.
pub fn has_what_runs_needs(
    host: &Host,
    probe: &Probe,
    runs: Runs,
) -> std::result::Result<(), LacksProgram> {
    use crate::cargo_program::{Has, MUTANTS, NEXTEST, NODE};
    let needs = match runs {
        Runs::Test => vec![(&NODE, &probe.node)],
        Runs::Nextest => vec![(&NEXTEST, &probe.nextest), (&NODE, &probe.node)],
        Runs::Mutants => vec![(&MUTANTS, &probe.mutants), (&NODE, &probe.node)],
        Runs::Cargo | Runs::Lake => vec![],
    };
    for (program, has) in needs {
        if *has != Has::Version(program.version.to_string()) {
            return Err(LacksProgram {
                host: host.name.clone(),
                program,
                has: has.clone(),
            });
        }
    }
    Ok(())
}

/// The hosts a cargo build may run on, each with its probe, the one with the
/// most room first: the reachable hosts above the free-disk floor with a
/// measured core speed (and the programs the run needs: `takes_run`),
/// ordered by `Probe::room_after`, given the number of runs that <recent>
/// counts on each host, times the host's core speed against this Mac's.
/// Hosts whose weighed room is equal to the hundredth of a core keep the
/// order they came in, and `all` puts this Mac first, so this Mac wins a tie.
/// The line says why, with every host's room, recent runs and speed and each
/// host that was left out. A host left out is not a
/// failure: the caller runs on the next, and on this Mac when none is left.
pub fn rank_by_room(
    hosts: &[(Host, std::result::Result<Probe, String>)],
    floor_kib: u64,
    recent: &crate::cargo_starts::Recent,
    runs: Runs,
) -> (Vec<(Host, Probe)>, String) {
    let mut skipped = Vec::new();
    let mut fits: Vec<(&Host, &Probe, f64)> = Vec::new();
    for (host, probe) in hosts {
        match takes_run(host, probe, floor_kib, runs) {
            Ok((probe, speed)) => fits.push((host, probe, speed)),
            Err(why) => skipped.push(why.to_string()),
        }
    }
    let runs = |host: &Host| recent.get(&host.name).copied().unwrap_or(0);
    // A host's free cores, each counted at its speed against this Mac's: a
    // job finishes first where this is largest. For a host with more work
    // than cores, the ranking divides the excess by the host's speed
    // instead, since a slower host takes longer to work through it.
    let weighed = |host: &Host, probe: &Probe, speed: f64| {
        let room = probe.room_after(runs(host));
        if room >= 0.0 {
            room * speed
        } else {
            room / speed
        }
    };
    let hundredths = |host: &Host, probe: &Probe, speed: f64| {
        (weighed(host, probe, speed) * 100.0).round() as i64
    };
    fits.sort_by_key(|(host, probe, speed)| std::cmp::Reverse(hundredths(host, probe, *speed)));
    let mut why: Vec<String> = fits
        .iter()
        .map(|(host, probe, speed)| {
            let at_speed = format!(
                "worth {:.1} of this Mac's cores at {:.2} times its speed",
                weighed(host, probe, *speed),
                speed
            );
            match runs(host) {
                0 => format!(
                    "{} has {:.1} cores of room, {at_speed}",
                    host.name,
                    probe.room()
                ),
                started => format!(
                    "{} has {:.1} cores of room after {} that started in the last minute, {at_speed}",
                    host.name,
                    probe.room_after(started),
                    crate::text::counted(started as usize, "build", "builds")
                ),
            }
        })
        .collect();
    why.extend(skipped);
    (
        fits.into_iter()
            .map(|(host, probe, _)| (host.clone(), probe.clone()))
            .collect(),
        why.join("; "),
    )
}

/// Asks every host at the same time.
pub fn probe_all(
    places: &Places,
    ssh: &Ssh,
    hosts: Vec<Host>,
) -> Vec<(Host, std::result::Result<Probe, String>)> {
    let probes = parallel_map(&hosts, |host| probe(places, ssh, host));
    hosts.into_iter().zip(probes).collect()
}

/// The build volume, where a host that has one keeps its builds root, as this
/// Mac does.
pub const VOLUME: &str = "/Volumes/Builds";

/// The builds root on a Mac host without a build volume, relative to the
/// host's home: each worktree's build folders live in `<root>/<repo>/<name>`
/// there, as a side worktree's live under /Volumes/Builds here. Spotlight
/// skips a folder whose name ends in `.noindex` (spotlight.rs).
pub const REMOTE_ROOT: &str = "builds-root.noindex";

/// The builds root on a Linux host, relative to the host's home.
pub const LINUX_ROOT: &str = "builds-root";

/// `builds host add`.
pub fn cmd_add(tool: &Tool, ssh: &Ssh, args: &crate::args::Args) -> Result<()> {
    let [name, target] = args.positional() else {
        fail!(
            "{}",
            crate::command::Command::Host(crate::command::host::Add).usage_text()
        );
    };
    let host = add(&tool.places, ssh, name, target)?;
    crate::output::say(format!(
        "added host {} ({}, {} cores)",
        host.name, target, host.cores
    ));
    Ok(())
}

/// `builds host setup`.
pub fn cmd_setup(tool: &Tool, ssh: &Ssh, args: &crate::args::Args) -> Result<()> {
    let [name] = args.positional() else {
        fail!(
            "{}",
            crate::command::Command::Host(crate::command::host::Setup).usage_text()
        );
    };
    crate::host_setup::cmd_setup(tool, ssh, name)
}

/// `builds host setup-here`, which `host setup` runs on the host with the
/// versions of the programs it keeps.
pub fn cmd_setup_here(tool: &Tool, kept: &[String]) -> Result<()> {
    tool.places.mark_host()?;
    crate::programs::remove_others(&tool.places.home, kept)?;
    crate::cargo_program::install_all(&tool.places.home)?;
    crate::install::run_sccache_server(&tool.places, &tool.system)
}

/// `builds host speed-here`.
pub fn cmd_speed_here() -> Result<()> {
    crate::host_setup::cmd_speed_here()
}

/// `builds host clear-xcode`.
pub fn cmd_clear_xcode(tool: &Tool, args: &crate::args::Args) -> Result<()> {
    let [name] = args.positional() else {
        fail!(
            "{}",
            crate::command::Command::Host(crate::command::host::ClearXcode).usage_text()
        );
    };
    if !all(&tool.places)?.iter().any(|host| host.name == *name) {
        fail!("no host named {name} (`builds host list`)");
    }
    clear_refusal(&tool.places, Refused::AppBuilds(AppFault::Xcode), name)?;
    crate::output::say(format!(
        "mac and ios app builds use the app checkouts on host {name} again"
    ));
    Ok(())
}

/// `builds host remove`.
pub fn cmd_remove(tool: &Tool, args: &crate::args::Args) -> Result<()> {
    let [name] = args.positional() else {
        fail!(
            "{}",
            crate::command::Command::Host(crate::command::host::Remove).usage_text()
        );
    };
    remove(&tool.places, name)?;
    crate::output::say(format!("removed host {name}"));
    Ok(())
}

/// `builds host cache`.
pub fn cmd_cache(tool: &Tool) -> Result<()> {
    crate::sccache_history::cmd_cache(tool)
}

/// `builds host list`.
pub fn cmd_list(tool: &Tool, ssh: &Ssh) -> Result<()> {
    for (host, probe) in probe_all(&tool.places, ssh, all(&tool.places)?) {
        crate::output::answer_line(list_line(&host, &probe));
    }
    Ok(())
}

/// The folder of <repo>'s clone on a host, relative to the host's home.
pub fn clone_path(repo: &str) -> String {
    format!("dev/{repo}")
}

#[cfg(test)]
#[path = "host_tests.rs"]
pub mod tests;
