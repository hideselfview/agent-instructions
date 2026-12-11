//! Hosts: the Macs that run NativeLink's workers and keep simulator devices
//! for builds. This Mac is always one (`local`); `builds host add` records
//! another, reached over ssh. builds keeps the list in the file `hosts`
//! beside the lists folder, one `<name> <target> <cores>` per line. builds
//! asks each host for its load, cores, free disk and memory, and whether git
//! runs there, when `builds host list` or `builds fix` needs them.
//!
//! host_installed.rs checks what each host has set up for builds, and
//! host_setup.rs sets a host up.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::checkout::parallel_map;
use crate::fail;
use crate::fail::{Context, Fail, Result};
use crate::host_memory::Memory;
use crate::places::Places;
use crate::system::{Program, System};
use crate::text::human;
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

/// Is <user> a user name that is safe in a shell word and a sudoers line:
/// non-empty, with only ASCII letters, digits, `.`, `_` and `-`?
pub fn plain_user_name(user: &str) -> bool {
    !user.is_empty()
        && user
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

/// <text> as one word for a POSIX shell.
pub fn sh_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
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
    /// The user's processes and the limit on them (proc_limit.rs).
    pub processes: crate::proc_limit::ProcessUse,
}

impl Probe {
    pub fn load_per_core(&self) -> f64 {
        self.load[0] / f64::from(self.cores.max(1))
    }
}

/// The first line of a script that runs sysctl by name, which is in
/// /usr/sbin: the caller's PATH may lack that folder, as a Bazel action's
/// does, so the script adds it behind the caller's.
const SYSCTL_PATH: &str = r#"PATH="$PATH:/usr/sbin""#;

/// Runs on the host to print what `parse_probe` reads, after the lines that
/// name its platform (`host_platform::SCRIPT`): sysctl names the cores and
/// load.
/// On another host, git runs in the shell ssh starts, with no PATH of
/// builds' own, as the `git-receive-pack` that a job's push starts there
/// does; on this Mac, it runs as a job's git here does.
const PROBE_SCRIPT: &str = r#"echo cores=$(sysctl -n hw.ncpu)
echo load=$(sysctl -n vm.loadavg | tr -d '{}')
echo cpu_used_percent=$(top -l 2 -n 0 -s 1 | awk '/^CPU usage/{idle=$(NF-1)} END{gsub("%","",idle); if (idle != "") printf "%d", 100-idle+0.5}')
echo free_kib=$(df -Pk "$HOME" | awk 'NR==2{print $4}')
if ! said=$(git --version 2>&1); then echo "git_fails=$(printf '%s' "$said" | tr '\n' ' ')"; fi
"#;

/// The script every host runs to answer a probe, this Mac included: the
/// platform's lines, `PROBE_SCRIPT`, then the memory script, then the
/// process lines.
fn probe_script() -> String {
    format!(
        "{SYSCTL_PATH}\n{}\n{PROBE_SCRIPT}{}\n{}",
        crate::host_platform::SCRIPT,
        crate::host_memory::SCRIPT,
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
        memory: Memory::parse(text)?,
        platform,
        cores,
        load,
        cpu_used_percent,
        free_kib,
        git_fails,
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
    // A stand-in ssh says itself whether a host answers: no connection of
    // builds' own reaches a machine from a test.
    if let Some(target) = target
        && ssh.system.runs_real_programs()
    {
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
        "{SYSCTL_PATH}\n{}\n{}",
        crate::host_platform::SCRIPT,
        crate::host_memory::SCRIPT
    );
    let command = command_on(ssh, None, &script, Terminal::None).map_err(Fail::text)?;
    let said = output_of(command, "reading this Mac's memory")?;
    crate::host_platform::Platform::parse(&said).map_err(|fail| fail.text())?;
    Memory::parse(&said).map_err(|fail| fail.text())
}

/// Asks <host>.
pub fn probe(ssh: &Ssh, host: &Host) -> std::result::Result<Probe, String> {
    read_probe(ssh, host.target.as_deref())
}

/// The folder of the hosts that keep no simulator devices, one empty file
/// per host, beside the hosts file (`keeps_simulators`).
fn no_simulators_dir(places: &Places) -> PathBuf {
    hosts_file(places).with_file_name("host-no-simulators")
}

/// Whether host <name> keeps simulator devices: every host does until
/// `builds host simulators <name> none` records that it keeps none, and this
/// Mac always does.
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

/// The folder of the Macs' recorded core shares, one file per Mac, this Mac
/// included, beside the hosts file (`core_share`).
fn core_share_dir(places: &Places) -> PathBuf {
    hosts_file(places).with_file_name("host-core-share")
}

/// The share of its cores, in percent, that the NativeLink worker of host
/// <name> offers (nativelink_service.rs `slots`): what `builds host
/// core-share` recorded, else `DEFAULT_CORE_SHARE`.
pub fn core_share(places: &Places, name: &str) -> Result<usize> {
    let recorded = recorded(&core_share_dir(places), name, parse_core_share)?;
    Ok(recorded.unwrap_or(crate::nativelink_service::DEFAULT_CORE_SHARE))
}

/// The folder of the Macs' recorded worker caches, one file per Mac, this Mac
/// included, beside the hosts file (`worker_cache_gib`).
fn worker_cache_dir(places: &Places) -> PathBuf {
    hosts_file(places).with_file_name("host-worker-cache")
}

/// The cap, in GiB, of the copy of the actions' inputs that the NativeLink
/// worker of host <name> keeps: what `builds host worker-cache` recorded,
/// else `DEFAULT_WORKER_CACHE_GIB`.
pub fn worker_cache_gib(places: &Places, name: &str) -> Result<usize> {
    let recorded = recorded(&worker_cache_dir(places), name, parse_worker_cache)?;
    Ok(recorded.unwrap_or(crate::nativelink_service::DEFAULT_WORKER_CACHE_GIB))
}

/// The setting that the file of host <name> in <dir>, a folder of one
/// setting, records, read by <parse>; None when the host has no file.
fn recorded(dir: &Path, name: &str, parse: fn(&str) -> Result<usize>) -> Result<Option<usize>> {
    let file = dir.join(name);
    match std::fs::read_to_string(&file) {
        Ok(text) => parse(text.trim())
            .map(Some)
            .context(|| format!("reading {}", file.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => fail!("reading {}: {error}", file.display()),
    }
}

/// <text> as a core share: a whole percent from 1 to 200. A share above 100
/// offers more slots than cores, for steps that wait on inputs and outputs.
fn parse_core_share(text: &str) -> Result<usize> {
    match text.parse() {
        Ok(share @ 1..=200) => Ok(share),
        _ => fail!("a core share is a whole percent from 1 to 200, not {text:?}"),
    }
}

/// The largest cap a worker cache takes, in GiB: 1 PiB, more than any disk
/// holds, and small enough that its bytes are a number NativeLink reads.
const MOST_WORKER_CACHE_GIB: usize = 1 << 20;

/// <text> as a worker cache's cap: a whole number of GiB, at least 2, since
/// the worker evicts 1 GiB at a time, and at most `MOST_WORKER_CACHE_GIB`.
fn parse_worker_cache(text: &str) -> Result<usize> {
    match text.parse() {
        Ok(gib @ 2..=MOST_WORKER_CACHE_GIB) => Ok(gib),
        _ => fail!(
            "a worker cache is a whole number of GiB from 2 to {MOST_WORKER_CACHE_GIB}, not {text:?}"
        ),
    }
}

/// Records <value> as the setting of host <name> in <dir>.
fn record(dir: &Path, name: &str, value: usize) -> Result<()> {
    std::fs::create_dir_all(dir).context(|| format!("creating {}", dir.display()))?;
    crate::whole_file::write(&dir.join(name), format!("{value}\n"))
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

/// The recorded host <name>, which <entry> (a tree there, `m1:remote-side-2`)
/// is on; fails when `builds host list` has no such host.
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
    set_keeps_simulators(places, name, true)?;
    for dir in [core_share_dir(places), worker_cache_dir(places)] {
        crate::whole_file::remove_if_present(&dir.join(name))?;
    }
    Ok(())
}

/// One line of `builds host list`.
pub fn list_line(host: &Host, probe: &std::result::Result<Probe, String>) -> String {
    match probe {
        Ok(probe) => format!(
            "{}  {}  {}  {} cores  load {:.2} per core  {}  free {}  {}",
            host.name,
            host.describe(),
            probe.platform.arch,
            probe.cores,
            probe.load_per_core(),
            probe.memory.text(),
            human(probe.free_kib),
            match &probe.git_fails {
                Some(said) => format!("git fails there: {said}"),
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

/// Asks every host at the same time.
pub fn probe_all(ssh: &Ssh, hosts: Vec<Host>) -> Vec<(Host, std::result::Result<Probe, String>)> {
    let probes = parallel_map(&hosts, |host| probe(ssh, host));
    hosts.into_iter().zip(probes).collect()
}

/// The build volume, where a host that has one keeps its builds root, as this
/// Mac does.
pub const VOLUME: &str = "/Volumes/Builds";

/// The builds root on a Mac host without a build volume, relative to the
/// host's home. Spotlight
/// skips a folder whose name ends in `.noindex` (spotlight.rs).
pub const REMOTE_ROOT: &str = "builds-root.noindex";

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
/// versions of the programs it keeps and what its NativeLink worker needs
/// (host_setup.rs `setup_here_words`): installs the cleanup service and the
/// NativeLink jobs, and unloads the retired jobs (retired_services.rs).
pub fn cmd_setup_here(tool: &Tool, args: &crate::args::Args) -> Result<()> {
    let kept = args.positional();
    let nativelink = nativelink_of_args(args)?;
    crate::install::move_host_state(&tool.places, &mut |line| crate::output::note(line))?;
    tool.places.mark_host()?;
    crate::programs::remove_others(&tool.places.home, kept)?;
    crate::cleanup_service::install(&tool.places, &tool.system)?;
    if let Some(here) = nativelink {
        crate::nativelink_service::install(&tool.places, &tool.system, &here)?;
    }
    crate::retired_services::remove(
        &tool.places.home,
        &tool.system,
        tool.places.uid,
        &mut |line| crate::output::note(line),
    )
}

/// The NativeLink jobs that `builds host setup-here --worker <name>
/// --simulators <count> --core-share <percent> --worker-cache <GiB>
/// --nativelink-server <address> [--nativelink-serves]` give this host; None without `--worker`. The words
/// come from this Mac (host_setup.rs `setup_here_words`), which reads which
/// Mac runs the server.
fn nativelink_of_args(args: &crate::args::Args) -> Result<Option<crate::nativelink_service::Here>> {
    let given = [
        args.value("worker")?,
        args.value("simulators")?,
        args.value("core-share")?,
        args.value("worker-cache")?,
    ];
    let [Some(name), Some(simulators), Some(core_share), Some(cache)] = given else {
        if given.iter().any(Option::is_some) {
            fail!("--worker, --simulators, --core-share and --worker-cache go together");
        }
        return Ok(None);
    };
    Ok(Some(crate::nativelink_service::Here {
        host: name.to_string(),
        cores: crate::nativelink_service::cores(),
        core_share: parse_core_share(core_share)?,
        worker_cache_gib: parse_worker_cache(cache)?,
        simulators: simulators
            .parse()
            .context(|| format!("--simulators needs a count, not {simulators}"))?,
        signing: false,
        place: crate::nativelink_service::Place::of_args(args)?,
    }))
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
            "host {name} keeps simulator devices and runs the steps of its app builds in the simulator"
        )
    } else {
        format!(
            "host {name} keeps no simulator devices: the steps of its app builds in the simulator run on this Mac"
        )
    });
    Ok(())
}

/// `builds host core-share <name> <percent>`: records the share and gives the
/// Mac's NativeLink workers their new cores at once.
pub fn cmd_core_share(tool: &Tool, ssh: &Ssh, args: &crate::args::Args) -> Result<()> {
    let [name, share] = args.positional() else {
        fail!(
            "{}",
            crate::command::Command::Host(crate::command::host::CoreShare).usage_text()
        );
    };
    let share = parse_core_share(share)?;
    let host = change_setting(tool, ssh, name, "core share", |host| {
        record(&core_share_dir(&tool.places), host, share)
    })?;
    crate::output::say(format!(
        "the NativeLink worker of {} offers {share}% of its cores",
        place(&host)
    ));
    Ok(())
}

/// `builds host worker-cache <name> <GiB>`: records the cap and gives the
/// Mac's NativeLink worker it at once.
pub fn cmd_worker_cache(tool: &Tool, ssh: &Ssh, args: &crate::args::Args) -> Result<()> {
    let [name, gib] = args.positional() else {
        fail!(
            "{}",
            crate::command::Command::Host(crate::command::host::WorkerCache).usage_text()
        );
    };
    let gib = parse_worker_cache(gib)?;
    let host = change_setting(tool, ssh, name, "cache", |host| {
        record(&worker_cache_dir(&tool.places), host, gib)
    })?;
    crate::output::say(format!(
        "the NativeLink worker of {} keeps at most {gib} GiB of inputs",
        place(&host)
    ));
    Ok(())
}

/// Records a setting of the worker of host <name>, which <setting> names, with
/// <record>, and gives that Mac's workers it; returns the host's name. A host
/// that does not answer fails before anything is recorded.
fn change_setting(
    tool: &Tool,
    ssh: &Ssh,
    name: &str,
    setting: &str,
    record: impl FnOnce(&str) -> Result<()>,
) -> Result<String> {
    let host = named(&tool.places, name)?;
    if let Some(target) = &host.target {
        read_probe(ssh, Some(target)).map_err(Fail::Message)?;
    }
    record(&host.name)?;
    crate::host_setup::set_up_workers(
        &tool.places,
        &tool.system,
        ssh,
        &host,
        &format!("setting the NativeLink worker's {setting}"),
    )?;
    Ok(host.name)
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

/// `builds host list`.
pub fn cmd_list(tool: &Tool, ssh: &Ssh) -> Result<()> {
    if let Some(pause) = crate::pause::read(&tool.places)? {
        crate::output::answer_line(pause.line());
    }
    let probed = probe_all(ssh, all(&tool.places)?);
    for (host, probe) in &probed {
        let mut line = list_line(host, probe);
        if !keeps_simulators(&tool.places, &host.name)? {
            line.push_str("  keeps no simulator devices: this Mac runs its steps in the simulator");
        }
        crate::output::answer_line(line);
    }
    let workers = match crate::nativelink_workers::read(
        std::net::Ipv4Addr::LOCALHOST,
        crate::nativelink_service::WORKER_PORT,
    ) {
        Ok(workers) => {
            for (host, _) in &probed {
                for role in crate::nativelink_service::Role::WORKERS {
                    crate::output::answer_line(crate::nativelink_workers::line(
                        role, &host.name, &workers,
                    ));
                }
            }
            Some(workers)
        }
        Err(error) => {
            crate::output::answer_line(format!(
                "workers: the NativeLink scheduler does not answer: {}",
                error.text()
            ));
            None
        }
    };
    for line in crate::cloud_worker::host_lines(&tool.places, ssh, workers.as_deref()) {
        crate::output::answer_line(line);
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
