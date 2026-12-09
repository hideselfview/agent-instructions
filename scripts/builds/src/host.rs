//! Hosts: the Macs builds can run a job on. This Mac is always one (`local`);
//! `builds host add` records another, reached over ssh. builds keeps the list
//! in the file `hosts` beside the lists folder, one `<name> <target> <cores>`
//! per line. builds asks each host for its load, cores, free disk and memory,
//! and whether git runs there, when `builds host list` or `builds cargo` needs
//! them. Which host a job takes is the ledger's decision (reservations.rs):
//! no load, band or core speed enters it.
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

/// How long a host's master connection stays up with no command on it.
const MASTER_IDLE_SECONDS: u32 = 600;

/// The most bytes the command line of an ssh command may have to go through
/// the shared master. ssh writes the command line into the master's socket,
/// whose buffer holds 8192 bytes (`net.local.stream.recvspace`), and then
/// sends its stdin, stdout and stderr as descriptors on the same socket.
/// While the master has not read the request, the unread bytes leave less
/// room than a descriptor message needs, and macOS refuses that `sendmsg`
/// with EMSGSIZE ("Message too long") instead of waiting. A command line of
/// about 8070 to 8115 bytes always fails that way, and a line near that
/// races the master. A longer command gets a connection of its own.
pub const REQUEST_LIMIT: usize = 4096;

/// How builds runs a script on a host: over the system's ssh to another Mac,
/// or with sh on this Mac, with the system's programs (system.rs) either way.
#[derive(Clone, Debug)]
pub struct Ssh {
    system: System,
    /// The folder of the master connections' sockets, one per host.
    masters: PathBuf,
    /// The targets that did not answer when builds asked for their session
    /// limit, which this Ssh does not ask again.
    unanswering: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
}

impl Ssh {
    /// The way <system> runs scripts on hosts (`System::ssh`), with each
    /// host's master connection socket in <masters>.
    pub fn of(system: System, masters: PathBuf) -> Ssh {
        Ssh {
            system,
            masters,
            unanswering: Default::default(),
        }
    }

    /// The programs the scripts run.
    pub fn system(&self) -> &System {
        &self.system
    }

    /// The options every connection takes: never ask for a password, give
    /// up on a host that does not answer, and share the host's master
    /// connection, which stays up `MASTER_IDLE_SECONDS` after the last
    /// command. <master> says which of the host's master connections
    /// (ssh_sessions.rs), or None for a connection of the command's own.
    /// A master whose host stopped answering ends within a minute
    /// (`ALIVE_SECONDS`), failing the commands waiting on it with status 255.
    fn options(&self, master: Option<usize>) -> Result<[String; 14]> {
        std::os::unix::fs::DirBuilderExt::mode(std::fs::DirBuilder::new().recursive(true), 0o700)
            .create(&self.masters)
            .context(|| format!("making the folder {}", self.masters.display()))?;
        Ok([
            "-o".to_string(),
            "BatchMode=yes".to_string(),
            "-o".to_string(),
            format!("ConnectTimeout={CONNECT_SECONDS}"),
            "-o".to_string(),
            format!("ServerAliveInterval={ALIVE_SECONDS}"),
            "-o".to_string(),
            format!("ServerAliveCountMax={ALIVE_MISSES}"),
            "-o".to_string(),
            "ControlMaster=auto".to_string(),
            "-o".to_string(),
            format!("ControlPersist={MASTER_IDLE_SECONDS}"),
            "-o".to_string(),
            // ssh takes the first value an option gets, so `none` here is
            // the one that counts.
            match master {
                Some(master) => format!(
                    "ControlPath={}",
                    crate::ssh_sessions::control_path(&self.masters, master)
                ),
                None => "ControlPath=none".to_string(),
            },
        ])
    }

    /// `ssh <options> [-t] <target> sh -c <script>`, with the system's
    /// programs (`System::script`) and a terminal on the host when
    /// <terminal> says so.
    /// A command line longer than `REQUEST_LIMIT` runs on a connection of
    /// its own, not through the host's master (`REQUEST_LIMIT` says why).
    pub fn command(&self, target: &str, script: &str, terminal: Terminal) -> Result<Command> {
        let line = format!("sh -c {}", sh_quote(&self.system.script(script)));
        // A stand-in system's programs run no builds process to hold a slot,
        // so its commands share the first master uncounted.
        let counted = line.len() <= REQUEST_LIMIT && self.system.runs_real_programs();
        let slot = if counted {
            Some(self.claim_session(target)?)
        } else {
            None
        };
        let master = match &slot {
            Some(slot) => Some(slot.master),
            None => (line.len() <= REQUEST_LIMIT).then_some(0),
        };
        let mut command = self.system.command(Program::Ssh)?;
        command.args(self.options(master)?);
        if terminal == Terminal::Person {
            command.arg("-t");
        }
        command.arg(target).arg(line);
        match slot {
            Some(slot) => slot.hold_for(&command),
            None => Ok(command),
        }
    }

    /// A session slot on the first master to <target> with room, which a
    /// builds process holds while the command runs (ssh_sessions.rs).
    fn claim_session(&self, target: &str) -> Result<crate::ssh_sessions::Slot> {
        // Makes the masters' folder, which the slot files are in.
        self.options(None)?;
        let limit = self.session_limit(target)?;
        crate::ssh_sessions::claim(&self.masters, target, limit)
    }

    /// How many sessions the host at <target> allows on one connection: the
    /// `MaxSessions` its `sshd -T` prints, read once and recorded, or the
    /// default, recorded too, where that command gives none. A host that does
    /// not answer has its default taken and nothing recorded, so the next
    /// process asks again; this Ssh asks once.
    fn session_limit(&self, target: &str) -> Result<usize> {
        use crate::ssh_sessions::{DEFAULT_LIMIT, parse_limit, record_limit, recorded_limit};
        if let Some(limit) = recorded_limit(&self.masters, target)? {
            return Ok(limit);
        }
        let mut unanswering = self.unanswering.lock().expect("the list does not panic");
        if unanswering.iter().any(|asked| asked == target) {
            return Ok(DEFAULT_LIMIT);
        }
        // The script ends with status 0 whatever sshd does, so ssh's status
        // 255 means the host did not answer.
        let script = "/usr/sbin/sshd -T 2>/dev/null; true";
        let mut command = self.system.command(Program::Ssh)?;
        command
            .args(self.options(None)?)
            .arg(target)
            .arg(format!("sh -c {}", sh_quote(&self.system.script(script))))
            .stdin(Stdio::null());
        let output = command_output(command, &format!("reading the sessions {target} allows"))
            .map_err(Fail::Message)?;
        if output.status.code() == Some(255) {
            unanswering.push(target.to_string());
            return Ok(DEFAULT_LIMIT);
        }
        let limit = parse_limit(&String::from_utf8_lossy(&output.stdout)).unwrap_or_else(|| {
            crate::output::note(format!(
                "sshd -T on {target} gave no limit of sessions, so builds takes {DEFAULT_LIMIT}"
            ));
            DEFAULT_LIMIT
        });
        record_limit(&self.masters, target, limit)?;
        Ok(limit)
    }

    /// What git runs for `ssh` when it pushes to `<target>:<path>`.
    pub fn git_command(&self) -> Result<String> {
        Ok(format!(
            "{} {}",
            sh_quote(&self.system.path(Program::Ssh)?.to_string_lossy()),
            self.options(Some(0))?.join(" ")
        ))
    }
}

/// How many of ssh's last stderr lines `Tail` keeps.
const TAIL_LINES: usize = 5;

/// The last lines a command printed on stderr, which for ssh are its own
/// messages (such as "Connection reset by peer") and, after them, those of the
/// command it ran. Shared between the writers `wrap` makes and the caller.
#[derive(Clone, Default)]
pub struct Tail(std::sync::Arc<std::sync::Mutex<std::collections::VecDeque<String>>>);

impl Tail {
    /// <inner>, which passes on every write and keeps its lines here.
    pub fn wrap<W: std::io::Write + Send + 'static>(
        &self,
        inner: W,
    ) -> impl std::io::Write + Send + 'static {
        Tailing {
            inner,
            lines: self.clone(),
        }
    }

    /// The kept lines, oldest first, joined with `; `, or `none`.
    pub fn said(&self) -> String {
        let lines = self.0.lock().expect("the tail does not panic");
        if lines.is_empty() {
            return "none".to_string();
        }
        lines.iter().cloned().collect::<Vec<_>>().join("; ")
    }
}

struct Tailing<W> {
    inner: W,
    lines: Tail,
}

impl<W: std::io::Write> std::io::Write for Tailing<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let text = String::from_utf8_lossy(buf);
        let mut lines = self.lines.0.lock().expect("the tail does not panic");
        for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
            if lines.len() == TAIL_LINES {
                lines.pop_front();
            }
            lines.push_back(line.to_string());
        }
        drop(lines);
        self.inner.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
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

/// What <script> printed when <system>'s `sh` ran it on this Mac and it
/// exited successfully; a failure says <what> and what it wrote to stderr.
pub fn output_here(system: &System, script: &str, what: &str) -> Result<String> {
    output_of(system.sh(script), what).map_err(Fail::Message)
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
}

impl Host {
    /// This Mac, with the cores it has.
    pub fn local() -> Host {
        Host {
            name: LOCAL.to_string(),
            target: None,
            cores: std::thread::available_parallelism().map_or(1, |n| n.get() as u32),
        }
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
    /// The share of all the host's cores in use over about a second, in
    /// whole percent; None when the host could not measure it.
    pub cpu_used_percent: Option<u32>,
    pub free_kib: u64,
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
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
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
  echo cpu_used_percent=$(top -l 2 -n 0 -s 1 | awk '/^CPU usage/{idle=$(NF-1)} END{gsub("%","",idle); if (idle != "") printf "%d", 100-idle+0.5}')
  ;;
*)
  echo cores=$(nproc)
  echo load=$(cut -d ' ' -f 1-3 /proc/loadavg)
  echo cpu_used_percent=$( (head -n 1 /proc/stat; sleep 1; head -n 1 /proc/stat) | awk 'NR==1{for(i=2;i<=NF;i++)a+=$i; ai=$5+$6} NR==2{for(i=2;i<=NF;i++)b+=$i; bi=$5+$6} END{if (b>a) printf "%d", (b-a-(bi-ai))*100/(b-a)+0.5}')
  ;;
esac
echo free_kib=$(df -Pk "$HOME" | awk 'NR==2{print $4}')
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
    let cpu = value("cpu_used_percent")?;
    let cpu_used_percent = match cpu {
        "" => None,
        said => match said.parse::<u32>() {
            Ok(percent) if percent <= 100 => Some(percent),
            _ => fail!("the host's CPU use is not a percentage: {said:?}"),
        },
    };
    let free_kib: u64 = value("free_kib")?
        .parse()
        .context(|| "reading the host's free disk".to_string())?;
    let git_fails = text
        .lines()
        .find_map(|line| line.strip_prefix("git_fails="))
        .map(|said| said.trim().to_string());
    let platform = crate::host_platform::Platform::parse(text)?;
    Ok(Probe {
        memory: Memory::parse(text, platform.os)?,
        platform,
        cores,
        load,
        cpu_used_percent,
        free_kib,
        git_fails,
        nextest: crate::cargo_program::NEXTEST.parse_has(text),
        mutants: crate::cargo_program::MUTANTS.parse_has(text),
        node: crate::cargo_program::NODE.parse_has(text),
        processes: crate::proc_limit::parse(text)?,
    })
}

/// How long a probe waits for a host at an IPv4 address to accept a
/// connection on ssh's port, before it counts the host as down. A host on the
/// cable or the local network answers in milliseconds, and ssh itself waits
/// `CONNECT_SECONDS` for a host that drops its packets.
const REACH_LIMIT: std::time::Duration = std::time::Duration::from_secs(1);

/// Fails with why <target> (`user@machine`) is down when `machine` is an IPv4
/// address that accepts no connection on port {port} within `REACH_LIMIT`, so a
/// host whose cable is unplugged counts as down after a second and no ssh
/// waits its ten seconds. A target that names a machine by name, or has a
/// port of its own, is left to ssh.
fn silent(target: &str) -> std::result::Result<(), String> {
    silent_on(target, 22)
}

fn silent_on(target: &str, port: u16) -> std::result::Result<(), String> {
    let machine = target
        .rsplit_once('@')
        .map_or(target, |(_, machine)| machine);
    let Ok(address) = machine.parse::<std::net::Ipv4Addr>() else {
        return Ok(());
    };
    std::net::TcpStream::connect_timeout(&std::net::SocketAddr::from((address, port)), REACH_LIMIT)
        .map(|_| ())
        .map_err(|error| {
            format!(
                "{machine} accepts no connection on port {port} within {} second ({error}), so the host is down",
                REACH_LIMIT.as_secs()
            )
        })
}

/// Runs `probe_script` on the host <target> names, or on this Mac for None,
/// and reads its answer. The error says what ssh or the script printed.
pub fn read_probe(ssh: &Ssh, target: Option<&str>) -> std::result::Result<Probe, String> {
    if let Some(target) = target {
        silent(target)?;
    }
    let command = command_on(ssh, target, &probe_script(), Terminal::None).map_err(Fail::text)?;
    let what = match target {
        Some(target) => format!("ssh to {target}"),
        None => "probing this Mac".to_string(),
    };
    let said = output_of(command, &what)?;
    parse_probe(&said).map_err(|fail| fail.text())
}

/// This Mac's memory, which `SCRIPT` of host_memory.rs reads on the probe's
/// shell without the rest of the probe.
pub fn read_memory_here(ssh: &Ssh) -> std::result::Result<Memory, String> {
    let script = format!(
        "{}\n{}",
        crate::host_platform::SCRIPT,
        crate::host_memory::SCRIPT
    );
    let command = command_on(ssh, None, &script, Terminal::None).map_err(Fail::text)?;
    let said = output_of(command, "reading this Mac's memory")?;
    let platform = crate::host_platform::Platform::parse(&said).map_err(|fail| fail.text())?;
    Memory::parse(&said, platform.os).map_err(|fail| fail.text())
}

/// What <script> printed on the host <target> names, over ssh, when it exited
/// successfully, or why it failed; <what> names the step in the failure.
pub fn script_output(
    ssh: &Ssh,
    target: &str,
    script: &str,
    what: &str,
) -> std::result::Result<String, String> {
    silent(target)?;
    let command = command_on(ssh, Some(target), script, Terminal::None).map_err(Fail::text)?;
    output_of(command, what)
}

/// Asks <host>, and keeps its record of refusing jobs current with the
/// answer: `probe` records a host whose git fails as refusing jobs, and
/// removes the record of a host whose git runs. A host that does not answer
/// keeps its record as it is.
pub fn probe(places: &Places, ssh: &Ssh, host: &Host) -> std::result::Result<Probe, String> {
    let probe = read_probe(ssh, host.target.as_deref())?;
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

/// The folder of the hosts that keep no simulator devices, one empty file
/// per host, beside the hosts file (`keeps_simulators`).
fn no_simulators_dir(places: &Places) -> PathBuf {
    hosts_file(places).with_file_name("host-no-simulators")
}

/// Whether host <name> keeps simulator devices: every host does until
/// `builds host simulators <name> none` records that it keeps none, and this
/// Mac always does. The steps in the simulator of an app checkout on a host
/// that keeps none run on this Mac (app_build.rs `DeviceCopy`).
pub fn keeps_simulators(places: &Places, name: &str) -> Result<bool> {
    let file = no_simulators_dir(places).join(name);
    match std::fs::symlink_metadata(&file) {
        Ok(_) => Ok(false),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(true),
        Err(error) => fail!("reading {}: {error}", file.display()),
    }
}

/// Records whether the recorded host <name> keeps simulator devices.
fn set_keeps_simulators(places: &Places, name: &str, keeps: bool) -> Result<()> {
    let dir = no_simulators_dir(places);
    let file = dir.join(name);
    if keeps {
        return match std::fs::remove_file(&file) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => fail!("removing {}: {error}", file.display()),
        };
    }
    std::fs::create_dir_all(&dir).context(|| format!("creating {}", dir.display()))?;
    std::fs::write(&file, "").context(|| format!("writing {}", file.display()))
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

/// The folders of the records `refusing_builds_of` reads, each made when
/// missing, so a wait can watch them.
pub fn app_refusal_dirs(places: &Places) -> Result<Vec<PathBuf>> {
    Refused::ALL
        .into_iter()
        .filter(|refused| matches!(refused, Refused::AppBuilds(_)))
        .map(|refused| {
            let dir = refused.dir(places);
            std::fs::create_dir_all(&dir).context(|| format!("creating {}", dir.display()))?;
            Ok(dir)
        })
        .collect()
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
        }
    }
}

/// Why <probe> keeps <host> from taking a job, or None when it can take one:
/// it does not answer, its free disk is under <floor_kib>, or it refuses
/// jobs.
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
        Ok(_) => None,
    }
}

/// The file the hosts are kept in, beside the lists folder.
pub fn hosts_file(places: &Places) -> PathBuf {
    places.lists.parent().unwrap_or(&places.lists).join("hosts")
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

/// The recorded remote hosts, in the order they were added; a file that is
/// not there holds nothing.
pub fn read_remote(places: &Places) -> Result<Vec<Host>> {
    let file = hosts_file(places);
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => fail!("reading {}: {error}", file.display()),
    };
    let mut hosts: Vec<Host> = Vec::new();
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        let [name, target, cores] = line.split_whitespace().collect::<Vec<_>>()[..] else {
            fail!(
                "{} has a line that is not `<name> <target> <cores>`: {line}",
                file.display()
            );
        };
        hosts.push(Host {
            name: name.to_string(),
            target: Some(target.to_string()),
            cores: cores
                .parse()
                .context(|| format!("reading the cores in {}", file.display()))?,
        });
    }
    Ok(hosts)
}

/// Applies <apply> to the recorded hosts and writes the result, under the
/// lock on `hosts.lock` beside the file from before the read until after the
/// write, so changes made at once are all kept. Every change to the file goes
/// through here. When <apply> fails, the file stays as it was.
fn change<T>(places: &Places, apply: impl FnOnce(&mut Vec<Host>) -> Result<T>) -> Result<T> {
    let file = hosts_file(places);
    let dir = file.parent().expect("a file has a folder");
    std::fs::create_dir_all(dir).context(|| format!("creating {}", dir.display()))?;
    let _one_at_a_time = crate::flock::lock_creating(&file.with_extension("lock"), libc::LOCK_EX)?;
    let mut hosts = read_remote(places)?;
    let changed = apply(&mut hosts)?;
    write_file(&file, &hosts)?;
    Ok(changed)
}

fn write_file(file: &Path, hosts: &[Host]) -> Result<()> {
    let text: String = hosts
        .iter()
        .map(|host| {
            let target = host
                .target
                .as_deref()
                .expect("a recorded host has a target");
            format!("{} {target} {}\n", host.name, host.cores)
        })
        .collect();
    crate::whole_file::write(file, text)
}

/// This Mac, then every recorded host.
pub fn all(places: &Places) -> Result<Vec<Host>> {
    let mut hosts = vec![Host::local()];
    hosts.extend(read_remote(places)?);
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
    };
    change(places, |file| {
        if file.iter().any(|host| host.name == name) {
            fail!("host {name} is already recorded; `builds host remove {name}` first");
        }
        file.push(host.clone());
        Ok(())
    })?;
    Ok(host)
}

pub fn remove(places: &Places, name: &str) -> Result<()> {
    change(places, |file| {
        let Some(at) = file.iter().position(|host| host.name == name) else {
            if name == LOCAL {
                fail!("{LOCAL} is this Mac, which is always a host");
            }
            fail!("no host named {name}");
        };
        file.remove(at);
        Ok(())
    })?;
    for refused in Refused::ALL {
        clear_refusal(places, refused, name)?;
    }
    set_keeps_simulators(places, name, true)
}

/// One line of `builds host list`.
pub fn list_line(host: &Host, probe: &std::result::Result<Probe, String>) -> String {
    match probe {
        Ok(probe) => format!(
            "{}  {}  {}  {} cores  load {:.2} per core  {}  free {}  {}",
            host.name,
            host.describe(),
            probe.platform.text(),
            probe.cores,
            probe.load_per_core(),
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

/// Whether `builds cargo` may run <runs> on <host>, given its <probe>: its
/// probe when `passed_over` finds nothing against the host and, for a run that
/// needs programs, the host has them at their pinned versions; else why not.
pub fn takes_run<'a>(
    host: &Host,
    probe: &'a std::result::Result<Probe, String>,
    floor_kib: u64,
    runs: Runs,
) -> std::result::Result<&'a Probe, CannotRun> {
    if let Some(why) = passed_over(host, probe, floor_kib) {
        return Err(CannotRun::PassedOver(why));
    }
    let Ok(probe) = probe else {
        unreachable!("passed_over passes over a host that did not answer");
    };
    has_what_runs_needs(host, probe, runs).map_err(CannotRun::LacksProgram)?;
    Ok(probe)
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

/// The hosts a cargo build may run on, each with its probe, in the order of
/// <hosts> (`all` puts this Mac first): the reachable hosts above the
/// free-disk floor (and with the programs the run needs: `takes_run`). The
/// line says why, with each host's cores and each
/// host that was left out. A host left out is not a failure: the caller runs
/// on another, and on this Mac when none is left.
pub fn takes_runs(
    hosts: &[(Host, std::result::Result<Probe, String>)],
    floor_kib: u64,
    runs: Runs,
) -> (Vec<(Host, Probe)>, String) {
    let mut skipped = Vec::new();
    let mut fits: Vec<(Host, Probe)> = Vec::new();
    for (host, probe) in hosts {
        match takes_run(host, probe, floor_kib, runs) {
            Ok(probe) => fits.push((host.clone(), probe.clone())),
            Err(why) => skipped.push(why.to_string()),
        }
    }
    let mut why: Vec<String> = fits
        .iter()
        .map(|(host, probe)| format!("{} has {} cores", host.name, probe.cores))
        .collect();
    why.extend(skipped);
    (fits, why.join("; "))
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
/// versions of the programs it keeps and the host's role in the shared
/// compile cache (shared_cache.rs).
pub fn cmd_setup_here(tool: &Tool, args: &crate::args::Args) -> Result<()> {
    let kept = args.positional();
    let role = crate::shared_cache::Role::of_args(args)?;
    crate::install::move_host_state(&tool.places, &mut |line| crate::output::note(line))?;
    tool.places.mark_host()?;
    crate::programs::remove_others(&tool.places.home, kept)?;
    crate::cargo_program::install_all(&tool.places.home)?;
    crate::gradle_tokens::install(&tool.places.home)?;
    crate::install::run_sccache_server(&tool.places, &tool.system, role.as_ref())?;
    crate::cleanup_service::install(&tool.places, &tool.system)?;
    crate::token_pool_service::install(&tool.places, &tool.system)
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

/// `builds host simulators`.
pub fn cmd_simulators(tool: &Tool, args: &crate::args::Args) -> Result<()> {
    let usage = || {
        crate::fail::Fail::Message(
            crate::command::Command::Host(crate::command::host::Simulators).usage_text(),
        )
    };
    let [name, keeps] = args.positional() else {
        return Err(usage());
    };
    let keeps = match keeps.as_str() {
        "keep" => true,
        "none" => false,
        _ => return Err(usage()),
    };
    if name == LOCAL {
        fail!(
            "{LOCAL} is this Mac, which runs the steps in the simulator of every host that keeps none"
        );
    }
    let host = remote_named(&tool.places, name, name)?;
    set_keeps_simulators(&tool.places, &host.name, keeps)?;
    crate::output::say(if keeps {
        format!(
            "host {name} keeps simulator devices and runs its app checkouts' steps in the simulator"
        )
    } else {
        format!(
            "host {name} keeps no simulator devices: its app checkouts' steps in the simulator run on this Mac"
        )
    });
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
    if let Some(pause) = crate::pause::read(&tool.places)? {
        crate::output::answer_line(pause.line());
    }
    let probed = probe_all(&tool.places, ssh, all(&tool.places)?);
    for (host, probe) in &probed {
        let mut line = list_line(host, probe);
        if !keeps_simulators(&tool.places, &host.name)? {
            line.push_str("  keeps no simulator devices: this Mac runs its steps in the simulator");
        }
        crate::output::answer_line(line);
    }
    let capacities: Vec<crate::reservations::Capacity> = probed
        .iter()
        .map(|(host, probe)| crate::reservations::Capacity {
            host: host.name.clone(),
            cores: probe.as_ref().map_or(host.cores, |probe| probe.cores),
        })
        .collect();
    for line in crate::reservations::lines(&tool.places, &capacities)? {
        crate::output::answer_line(format!("jobs: {line}"));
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
