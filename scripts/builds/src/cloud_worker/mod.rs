//! The cloud boxes: AWS spot instances that run the Linux steps while many
//! wait (cloud-worker/stack.yaml makes what a box needs). `builds
//! cloud-worker` keeps the AWS key and the tunnel's SSH key on the Mac that
//! runs the NativeLink server, sets the boxes up (setup.rs) and starts or
//! ends one by hand; the server's Mac runs `builds cloud-worker run`
//! (run.rs) under launchd (service.rs), which starts and ends them as the
//! scheduler's queue calls for (control.rs). Every command runs on the
//! server's Mac: run on the other Mac, it runs there over ssh. The dashboard
//! reads the boxes through load.rs.

mod aws;
mod box_ssh;
mod control;
pub mod load;
mod run;
pub mod service;
mod setup;
mod sizes;
pub mod state;

use std::io::{BufRead, IsTerminal, Write};
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};

use crate::args::Args;
use crate::command::cloud_worker::CloudWorker;
use crate::fail;
use crate::fail::{Context, Result};
use crate::host::{Host, Ssh};
use crate::nativelink_queue::Queued;
use crate::nativelink_service::Platform;
use crate::nativelink_workers::Properties;
use crate::output::note;
use crate::places::Places;
use crate::tool::Tool;
use aws::{AwsCli, Cloud, Volume};

/// The name of the scheduler's worker of box <number>.
pub fn worker_name(number: usize) -> String {
    format!("{WORKER_PREFIX}{number}")
}

/// The start of every box worker's name.
const WORKER_PREFIX: &str = "cloud-";

/// Whether <name> is the name of a box's worker (`worker_name`).
pub fn is_box(name: &str) -> bool {
    name.strip_prefix(WORKER_PREFIX)
        .is_some_and(|number| !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()))
}

/// The platform properties of every box's worker, as its config states them
/// (`nativelink_service::cloud_worker_config`): the box runs the Linux build
/// of the worker on an x86-64 instance (setup.rs,
/// `--platforms=//bazel/platforms:linux_x86_64`), in the pool of the Macs' main
/// workers, has no signing identity and shows no window. A box states no Xcode
/// build, so a step that asks for one waits for a Mac.
pub const PLATFORM: Platform = Platform {
    os: "linux",
    arch: "x86_64",
    pool: crate::nativelink_service::MAIN_POOL,
    signing: false,
    simulators: 0,
    display: 0,
};

/// The most cores that a box builds starts by itself offers: the vCPUs of its
/// largest size less the 4 that its boot script keeps (cloud-worker/stack.yaml).
const MOST_CORES: u64 = sizes::USUAL - 4;

/// The properties that the worker of a box builds starts by itself offers,
/// apart from its `host`, which is the box's name (`worker_name`).
pub fn offers() -> Properties {
    Properties::default()
        .with_text("OSFamily", PLATFORM.os)
        .with_text("cpu_arch", PLATFORM.arch)
        .with_text("pool", PLATFORM.pool)
        .with_text(
            "signing",
            crate::nativelink_service::signing_value(PLATFORM.signing),
        )
        .with_count("cpu_count", MOST_CORES)
        .with_count("simulator", PLATFORM.simulators as u64)
        .with_count("display", PLATFORM.display as u64)
}

/// The files on the server's Mac that the cloud boxes are run with.
struct Files {
    /// builds' folder of the boxes' keys, in the person's Application Support.
    folder: PathBuf,
    /// The NativeLink service's folder on the build volume.
    service: PathBuf,
    /// The folder of the tunnels' sockets, short enough for a socket's path.
    sockets: PathBuf,
}

impl Files {
    fn of(places: &Places) -> Files {
        Files {
            folder: places
                .home
                .join("Library/Application Support/builds/cloud-worker"),
            service: crate::nativelink_service::root(places),
            sockets: places.root.join(".builds-ssh"),
        }
    }

    /// The AWS access key, as the AWS CLI reads it.
    fn credentials(&self) -> PathBuf {
        self.folder.join("aws-credentials")
    }

    /// The tunnel's ssh key.
    fn key(&self) -> PathBuf {
        self.folder.join("tunnel-key")
    }

    fn public_key(&self) -> PathBuf {
        self.folder.join("tunnel-key.pub")
    }

    /// The host key that sshd on box <number> serves.
    fn known_hosts(&self, number: usize) -> PathBuf {
        self.folder.join(format!("box-{number}.known_hosts"))
    }

    /// The socket of the tunnel to box <number>, which other ssh connections
    /// to the box go through.
    fn socket(&self, number: usize) -> PathBuf {
        self.sockets.join(format!("cloud-{number}"))
    }

    /// The id of the volume that `setup` last set box <number> up on.
    fn set_up_volume(&self, number: usize) -> PathBuf {
        self.folder.join(format!("box-{number}.volume"))
    }

    fn is_set_up(&self, volume: &Volume) -> Result<bool> {
        let file = self.set_up_volume(volume.number);
        let recorded =
            crate::whole_file::read_if_present(&file, |file| std::fs::read_to_string(file))?;
        Ok(recorded.is_some_and(|id| id.trim() == volume.id))
    }

    /// The lock held from a look at the boxes' instances to the launch that
    /// follows it, so that no two processes start one box.
    fn lock(&self) -> Result<std::fs::File> {
        self.make_folder()?;
        crate::flock::lock_creating(&self.folder.join("start.lock"), libc::LOCK_EX)
    }

    fn make_folder(&self) -> Result<()> {
        make_private_folder(&self.folder)
    }

    fn make_sockets(&self) -> Result<()> {
        make_private_folder(&self.sockets)
    }

    fn state(&self) -> PathBuf {
        self.service.join("cloud-worker.json")
    }

    fn starts_log(&self) -> PathBuf {
        self.service.join("logs/cloud/starts.log")
    }

    /// The copy of box <number>'s action log.
    fn actions_log(&self, number: usize) -> PathBuf {
        self.service
            .join(format!("logs/cloud/{number}/actions.log"))
    }
}

/// Makes <folder>, which only the person can read.
fn make_private_folder(folder: &Path) -> Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(folder)
        .context(|| format!("creating {}", folder.display()))
}

/// The waiting steps that call for a box.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Waiting {
    /// The sum of how long each has waited.
    pub wait_ms: u64,
    pub steps: usize,
}

impl Waiting {
    /// The steps of <queued> that ask for one of <systems>, at <now>, in
    /// seconds since 1970.
    fn of(queued: &[Queued], now: i64, systems: &[&str]) -> Waiting {
        let now_ms = now.max(0) as u64 * 1000;
        let waits = queued
            .iter()
            .filter(|step| {
                step.platform_properties
                    .text("OSFamily")
                    .is_some_and(|family| systems.contains(&family))
            })
            .map(|step| now_ms.saturating_sub(step.queued_since_ms));
        waits.fold(
            Waiting {
                wait_ms: 0,
                steps: 0,
            },
            |sum, wait| Waiting {
                wait_ms: sum.wait_ms + wait,
                steps: sum.steps + 1,
            },
        )
    }

    /// The waiting steps that call for a box at <now>. While no box runs, the
    /// Macs' steps, since a box starts when the Macs are full, and the Linux
    /// steps, which wait when the box they were routed to has ended. While one
    /// runs, the Linux steps, since only a box takes them.
    fn calling(queued: &[Queued], now: i64, box_runs: bool) -> Waiting {
        let systems: &[&str] = if box_runs {
            &["linux"]
        } else {
            &["macos", "linux"]
        };
        Waiting::of(queued, now, systems)
    }
}

/// What a line of the start log records.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Call {
    Start,
    /// A type that AWS had no room for.
    NoRoom,
    /// builds ended the instance.
    End,
    /// AWS took the instance back.
    Reclaimed,
}

impl Call {
    fn word(self) -> &'static str {
        match self {
            Call::Start => "start",
            Call::NoRoom => "no-room",
            Call::End => "end",
            Call::Reclaimed => "reclaimed",
        }
    }
}

/// Appends the line of <call> for box <number> and the type <kind> at <now> to
/// the start log <log>, with the waiting steps <waiting>, which is None when
/// the scheduler did not answer.
fn append_start_log(
    log: &Path,
    now: i64,
    number: usize,
    call: Call,
    kind: &str,
    waiting: Option<Waiting>,
) -> Result<()> {
    let waiting = match waiting {
        Some(waiting) => format!(
            "wait_min={:.1} steps={}",
            waiting.wait_ms as f64 / 60_000.0,
            waiting.steps
        ),
        None => "wait_min=- steps=-".to_string(),
    };
    let time = crate::text::local_second(now).replace(' ', "T");
    let line = format!(
        "{time} box={number} {} type={kind} {waiting}\n",
        call.word()
    );
    append(log, line.as_bytes())
}

/// Appends <bytes> to the file <file> in one write, making its folder first.
fn append(file: &Path, bytes: &[u8]) -> Result<()> {
    let folder = file.parent().expect("a log is in a folder");
    std::fs::create_dir_all(folder).context(|| format!("creating {}", folder.display()))?;
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(file)
        .and_then(|mut log| log.write_all(bytes))
        .context(|| format!("writing {}", file.display()))
}

/// The scheduler's waiting steps now.
fn queue() -> Result<Vec<Queued>> {
    crate::nativelink_queue::read(Ipv4Addr::LOCALHOST, crate::nativelink_service::WORKER_PORT)
}

fn cloud(tool: &Tool, files: &Files) -> Result<AwsCli> {
    if !files.credentials().is_file() {
        fail!("there are no AWS credentials: `builds cloud-worker credentials` takes them");
    }
    AwsCli::new(
        &tool.system,
        service::aws_program(&tool.places.home),
        files.credentials(),
    )
}

/// The Mac that runs the NativeLink server, when it is another than this one.
fn server_elsewhere(places: &Places) -> Result<Option<Host>> {
    let name = crate::nativelink_server::host(places)?;
    if name != crate::host::LOCAL {
        return crate::host::named(places, &name).map(Some);
    }
    if !crate::nativelink_service::root(places)
        .join("conf/server.json5")
        .is_file()
    {
        fail!("this Mac runs no NativeLink server: run the command on the Mac that does");
    }
    Ok(None)
}

pub fn cmd(tool: &Tool, ssh: &Ssh, command: CloudWorker, args: &Args) -> Result<()> {
    let server = server_elsewhere(&tool.places)?;
    match command {
        CloudWorker::Credentials => credentials(tool, ssh, server.as_ref()),
        CloudWorker::Setup => setup::cmd(tool, ssh, server.as_ref(), args),
        CloudWorker::Key => match &server {
            Some(host) => run_there(tool, ssh, host, "key"),
            None => key(tool),
        },
        CloudWorker::Quota => match &server {
            Some(host) => run_there(tool, ssh, host, "quota"),
            None => quota(tool),
        },
        CloudWorker::Start => {
            let number = number(args)?;
            let vcpus = args.value("vcpus")?;
            let size = vcpus
                .map(sizes::Size::parse)
                .transpose()?
                .unwrap_or(sizes::Size::Usual);
            match &server {
                Some(host) => {
                    let words = match vcpus {
                        Some(vcpus) => format!("start {number} --vcpus {vcpus}"),
                        None => format!("start {number}"),
                    };
                    run_there(tool, ssh, host, &words)
                }
                None => start(tool, number, size),
            }
        }
        CloudWorker::Stop => {
            let number = number(args)?;
            match &server {
                Some(host) => run_there(tool, ssh, host, &format!("stop {number}")),
                None => stop(tool, number),
            }
        }
        CloudWorker::Load => {
            let reading = load::read(&tool.places, &tool.system, ssh)?;
            let json = serde_json::to_string(&reading)
                .context(|| "writing the boxes' readings".to_string())?;
            crate::output::answer_line(json);
            Ok(())
        }
        CloudWorker::Run => match server {
            Some(host) => fail!(
                "host {} runs the NativeLink server, so its job runs the boxes",
                host.name
            ),
            None => run::run(tool),
        },
    }
}

/// Runs `builds cloud-worker <words>` on <host>, the server's Mac, and says
/// what it said.
fn run_there(tool: &Tool, ssh: &Ssh, host: &Host, words: &str) -> Result<()> {
    let said = crate::host_setup::run_builds_there(
        &tool.places,
        ssh,
        host,
        &format!("cloud-worker {words}"),
        "running the command on the NativeLink server's Mac",
    )?;
    crate::output::answer_line(said.trim_end());
    Ok(())
}

/// The box number that a command takes.
fn number(args: &Args) -> Result<usize> {
    let word = &args.exactly(1)?[0];
    match word.parse() {
        Ok(number) if number > 0 => Ok(number),
        _ => fail!("{word:?} is no box number"),
    }
}

/// `builds cloud-worker credentials`: reads the access key's id and secret,
/// from the terminal without echo or else from two lines of its input, and
/// writes them to the credentials file on the server's Mac.
fn credentials(tool: &Tool, ssh: &Ssh, server: Option<&Host>) -> Result<()> {
    let id = read_secret("AWS access key id")?;
    let secret = read_secret("AWS secret access key")?;
    if let Some(host) = server {
        let script = format!(
            "{root}\"$HOME/.local/bin/builds\" cloud-worker credentials",
            root = crate::remote::root_script(host)
        );
        let said = crate::host_setup::send(
            ssh,
            host,
            "the AWS access key",
            format!("{id}\n{secret}\n").as_bytes(),
            &script,
        )?;
        crate::output::answer_line(said);
        return Ok(());
    }
    let files = Files::of(&tool.places);
    write_credentials(&files, &id, &secret)?;
    crate::output::answer_line(format!(
        "wrote the access key to {}",
        files.credentials().display()
    ));
    Ok(())
}

/// Writes the credentials file whole, which no one but the person can read.
fn write_credentials(files: &Files, id: &str, secret: &str) -> Result<()> {
    files.make_folder()?;
    crate::whole_file::write_private(
        &files.credentials(),
        format!("[default]\naws_access_key_id = {id}\naws_secret_access_key = {secret}\n"),
    )
}

/// One line of input, which the terminal does not echo, with no space around
/// it. Fails when it is empty.
fn read_secret(what: &str) -> Result<String> {
    let input = std::io::stdin();
    let hidden = if input.is_terminal() {
        note(format!("{what}:"));
        Some(NoEcho::start()?)
    } else {
        None
    };
    let mut line = String::new();
    input
        .lock()
        .read_line(&mut line)
        .context(|| format!("reading the {what}"))?;
    drop(hidden);
    let line = line.trim();
    if line.is_empty() || line.contains(char::is_whitespace) {
        fail!("that is no {what}: it is empty or holds a space");
    }
    Ok(line.to_string())
}

/// The terminal's echo off until dropped.
struct NoEcho {
    before: libc::termios,
}

impl NoEcho {
    fn start() -> Result<NoEcho> {
        // SAFETY: <before> is a whole termios that tcgetattr fills.
        let mut before: libc::termios = unsafe { std::mem::zeroed() };
        if unsafe { libc::tcgetattr(libc::STDIN_FILENO, &mut before) } != 0 {
            fail!(
                "reading the terminal's settings: {}",
                std::io::Error::last_os_error()
            );
        }
        let mut hidden = before;
        hidden.c_lflag &= !libc::ECHO;
        // SAFETY: <hidden> holds the settings just read, with echo off.
        if unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSAFLUSH, &hidden) } != 0 {
            fail!(
                "turning the terminal's echo off: {}",
                std::io::Error::last_os_error()
            );
        }
        Ok(NoEcho { before })
    }
}

impl Drop for NoEcho {
    fn drop(&mut self) {
        // SAFETY: the settings that `start` read.
        if unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSAFLUSH, &self.before) } != 0 {
            note(format!(
                "the terminal's echo stays off (`stty echo` turns it on): {}",
                std::io::Error::last_os_error()
            ));
        }
    }
}

/// `builds cloud-worker key`: makes the tunnel's key once and prints its
/// public key.
fn key(tool: &Tool) -> Result<()> {
    let files = Files::of(&tool.places);
    let _lock = files.lock()?;
    if !files.key().is_file() {
        let part = files
            .folder
            .join(format!("tunnel-key.{}.part", crate::text::staged_suffix()));
        let output = std::process::Command::new("ssh-keygen")
            .args([
                "-q",
                "-t",
                "ed25519",
                "-N",
                "",
                "-C",
                "builds-cloud-worker",
                "-f",
            ])
            .arg(&part)
            .output()
            .context(|| "running ssh-keygen".to_string())?;
        if !output.status.success() {
            fail!(
                "ssh-keygen failed ({}): {}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        // The private key goes last: its file says the key is made.
        for (from, to) in [
            (part.with_extension("part.pub"), files.public_key()),
            (part, files.key()),
        ] {
            std::fs::rename(&from, &to)
                .context(|| format!("moving {} to {}", from.display(), to.display()))?;
        }
    }
    let public = std::fs::read_to_string(files.public_key())
        .context(|| format!("reading {}", files.public_key().display()))?;
    crate::output::answer_line(public.trim());
    Ok(())
}

/// `builds cloud-worker quota`.
fn quota(tool: &Tool) -> Result<()> {
    let files = Files::of(&tool.places);
    let quota = cloud(tool, &files)?.spot_quota()?;
    let allows = match sizes::boxes(quota) {
        Some((vcpus, count)) => format!("boxes of {vcpus} vCPUs, BoxCount {count}"),
        None => "no box".to_string(),
    };
    crate::output::answer_line(format!(
        "the spot quota in us-east-1 is {quota} vCPUs, which allows {allows}"
    ));
    Ok(())
}

/// The volume of box <number>.
fn volume_of(volumes: Vec<Volume>, number: usize) -> Result<Volume> {
    match volumes.into_iter().find(|volume| volume.number == number) {
        Some(volume) => Ok(volume),
        None => fail!("the stack has no box {number}"),
    }
}

/// The waiting steps for the start log's line of a command run by hand, while
/// a box does or does not run.
fn waiting_now(box_runs: bool) -> Option<Waiting> {
    match queue() {
        Ok(queued) => Some(Waiting::calling(&queued, crate::clock::now(), box_runs)),
        Err(error) => {
            note(format!(
                "the start log's line has no combined wait: {}",
                error.text()
            ));
            None
        }
    }
}

/// Starts an instance for the box of <volume>, which has none, waits until it
/// runs and attaches the volume; returns its id. The caller holds the lock
/// (`Files::lock`).
fn start_box(
    files: &Files,
    cloud: &AwsCli,
    volume: &Volume,
    size: sizes::Size,
) -> Result<(String, String)> {
    let box_runs = cloud
        .instances()?
        .iter()
        .any(|instance| instance.life.is_live());
    let waiting = waiting_now(box_runs);
    let log = |number: usize, call: Call, kind: &str| {
        append_start_log(
            &files.starts_log(),
            crate::clock::now(),
            number,
            call,
            kind,
            waiting,
        )
    };
    let (kind, instance) = match control::start(cloud, std::iter::once(volume), size, &log)? {
        control::Started::Box { kind, instance, .. } => (kind, instance),
        control::Started::NoRoom => {
            fail!("{}: {}", worker_name(volume.number), control::NO_ROOM)
        }
        control::Started::NoQuota => {
            fail!("{}: {}", worker_name(volume.number), control::NO_QUOTA)
        }
        control::Started::NoBox => unreachable!("one volume was given to start"),
    };
    cloud.wait_running(&instance)?;
    cloud.attach(&volume.id, &instance)?;
    Ok((kind, instance))
}

/// `builds cloud-worker start <n>`.
fn start(tool: &Tool, number: usize, size: sizes::Size) -> Result<()> {
    let files = Files::of(&tool.places);
    let cloud = cloud(tool, &files)?;
    let _lock = files.lock()?;
    let volume = volume_of(cloud.volumes()?, number)?;
    let name = worker_name(number);
    if let Some(instance) = cloud
        .instances()?
        .into_iter()
        .find(|instance| instance.number == number && instance.life.is_live())
    {
        fail!("{name} already runs or starts (instance {})", instance.id);
    }
    if !volume.available {
        fail!("{name}'s last instance still holds its volume: start it again once that ends");
    }
    if !files.is_set_up(&volume)? {
        fail!("{name} is not set up: `builds cloud-worker setup` sets it up");
    }
    let (kind, instance) = start_box(&files, &cloud, &volume, size)?;
    crate::output::answer_line(format!("started {name}, a {kind} (instance {instance})"));
    Ok(())
}

/// `builds cloud-worker stop <n>`.
fn stop(tool: &Tool, number: usize) -> Result<()> {
    let files = Files::of(&tool.places);
    let cloud = cloud(tool, &files)?;
    let _lock = files.lock()?;
    let name = worker_name(number);
    let Some(instance) = cloud
        .instances()?
        .into_iter()
        .find(|instance| instance.number == number && instance.life.is_live())
    else {
        fail!("{name} does not run");
    };
    end_instance(&files, &cloud, number, &instance.id, &instance.kind)?;
    crate::output::answer_line(format!("ended {name}'s instance {}", instance.id));
    Ok(())
}

/// Ends the instance <instance> of box <number> and logs it.
fn end_instance(
    files: &Files,
    cloud: &dyn Cloud,
    number: usize,
    instance: &str,
    kind: &str,
) -> Result<()> {
    cloud.terminate(instance)?;
    append_start_log(
        &files.starts_log(),
        crate::clock::now(),
        number,
        Call::End,
        kind,
        // The instance being ended runs.
        waiting_now(true),
    )
}

/// The lines of `builds host list` for the boxes, from the state file on the
/// server's Mac and the slots <workers>, the scheduler's, report; None when it
/// does not answer. A state that cannot be read is one line that says why.
pub fn host_lines(
    places: &Places,
    ssh: &Ssh,
    workers: Option<&[crate::nativelink_workers::Worker]>,
) -> Vec<String> {
    match read_state(places, ssh) {
        Ok(Some(state)) => state.lines(workers),
        Ok(None) => vec!["cloud boxes: not set up".to_string()],
        Err(error) => vec![format!("cloud boxes: state unknown: {}", error.text())],
    }
}

/// The state file on the server's Mac; None when it has none.
fn read_state(places: &Places, ssh: &Ssh) -> Result<Option<state::State>> {
    let file = Files::of(places).state();
    let name = crate::nativelink_server::host(places)?;
    if name == crate::host::LOCAL {
        return state::State::read(&file);
    }
    let host = crate::host::named(places, &name)?;
    let quoted = crate::host::sh_quote(&file.to_string_lossy());
    let script = format!("[ ! -e {quoted} ] || cat {quoted}");
    let printed = crate::host::output_at(ssh, &host, &script, "reading the cloud boxes' state")
        .map_err(fail::Fail::Message)?;
    (!printed.trim().is_empty())
        .then(|| state::State::parse(&printed, &file))
        .transpose()
}
