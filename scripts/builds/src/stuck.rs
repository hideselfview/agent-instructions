//! Health reports processes that have used a lot of CPU on each host.
//! System daemons whose CPU stays busy also get a finding.
//!
//! Both Macs are read the same way: the `ps` listing of a host's scan
//! (host_scan.rs, run here or over the ssh builds already uses for hosts),
//! judged by `judge`, which only reads text. The working folders that place
//! a process in a checkout come from libproc here and from `lsof` on a host,
//! only for the busy processes and their ancestors. Nothing here stops a
//! process: a finding says what to run.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use serde::Serialize;

use crate::health::{Advice, Finding, FindingKind};
use crate::host::{Host, Ssh, command_at, command_output};
use crate::host_scan::{Row, Sustained};
use crate::shells::{basename, is_agent_argv, shown};
use std::path::Path;

use crate::text::duration;

/// Busy now: over this share of a core, over the host scan's window, and over
/// BUSY_CPU_SECONDS of CPU time since the process started.
const BUSY_PERCENT: f64 = 50.0;
const BUSY_CPU_SECONDS: f64 = 10.0 * 60.0;
/// Or at this share or more, for this long.
const PEGGED_PERCENT: f64 = 90.0;
const PEGGED_SECONDS: i64 = 30 * 60;
/// fseventsd is flagged as soon as it has kept busy for a span, like every
/// system daemon: every program that watches files depends on it, and a cause
/// is only found by sampling it while it runs.
const FSEVENTSD: &str = "fseventsd";
/// Seconds `sample` watches the process.
const SAMPLE_SECONDS: u32 = 5;
/// How many ancestors of a process are read.
const ANCESTORS: usize = 12;

/// What a busy process belongs to.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Owner {
    /// A process of a build `builds` started: `builds app-build bae <branch>
    /// macos-tests` and the compilers under it.
    Builds {
        pid: i32,
        /// The builds command, from its subcommand on.
        command: String,
        /// The checkout (`repo/side-N`) it works in, when one can be told.
        checkout: Option<String>,
        /// Minutes the builds process has run.
        minutes: i64,
    },
    /// A process under an agent's shell.
    Agent {
        shell: i32,
        checkout: Option<String>,
    },
    /// A test binary cargo built.
    Test {
        checkout: Option<String>,
    },
    /// A process of the system, run as root or from a system folder.
    System {
        name: String,
        /// What it used over the span that made it busy.
        span: Sustained,
    },
    Other,
}

/// One process that has used a lot of CPU for a long time.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Busy {
    /// The host's name; `local` for this Mac.
    pub host: String,
    pub pid: i32,
    pub cpu_percent: f64,
    pub cpu_seconds: f64,
    pub age_seconds: i64,
    pub command: String,
    pub owner: Owner,
    /// What the person does about it, when the process looks stuck.
    pub action: Option<Advice>,
}

/// The CPU share of <row> when it is busy, and None when it is not or its
/// share is not known yet.
fn busy_share(row: &Row) -> Option<f64> {
    if row.zombie {
        return None;
    }
    let percent = row.cpu_percent?;
    ((percent > BUSY_PERCENT && row.cpu_seconds > BUSY_CPU_SECONDS)
        || (percent >= PEGGED_PERCENT && row.age_seconds >= PEGGED_SECONDS))
        .then_some(percent)
}

fn is_busy(row: &Row) -> bool {
    busy_share(row).is_some()
}

/// The pids whose working folders `judge` reads: every busy process and its
/// ancestors that belong to <uid>, the user who ran the scan. lsof lists no
/// working folder of another user's process, such as launchd or logd, and
/// nobody can act on that.
pub fn pids_to_place(rows: &[Row], uid: u32) -> Vec<i32> {
    let by_pid: HashMap<i32, &Row> = rows.iter().map(|r| (r.pid, r)).collect();
    let mut pids = Vec::new();
    for row in rows.iter().filter(|r| is_busy(r)) {
        for at in chain(&by_pid, row) {
            if !at.zombie && at.uid == uid && !pids.contains(&at.pid) {
                pids.push(at.pid);
            }
        }
    }
    pids
}

/// <row> and its ancestors, nearest first.
fn chain<'a>(by_pid: &HashMap<i32, &'a Row>, row: &'a Row) -> Vec<&'a Row> {
    let mut chain = vec![row];
    while chain.len() < ANCESTORS {
        let Some(parent) = by_pid.get(&chain[chain.len() - 1].ppid) else {
            break;
        };
        if chain.iter().any(|r| r.pid == parent.pid) {
            break;
        }
        chain.push(parent);
    }
    chain
}

/// The checkout a path is in: `repo/side-N` for `~/dev/<repo>-worktrees/side-N`
/// and `/Volumes/Builds/<repo>/<checkout>`, `repo/main` for `~/dev/<repo>`.
pub fn checkout_label(path: &str) -> Option<String> {
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    let worktree = parts.iter().enumerate().find_map(|(at, part)| {
        let repo = part.strip_suffix("-worktrees")?;
        Some(format!("{repo}/{}", parts.get(at + 1)?))
    });
    let volume = under_builds_root(&parts);
    let main = parts
        .windows(3)
        .find_map(|w| (w[0] == "dev" && !w[1].contains('.')).then(|| format!("{}/main", w[1])));
    worktree.or(volume).or(main)
}

/// The checkout of the first of <rows> that names one, in its working folder
/// or in the words of its command.
fn checkout_of(rows: &[&Row], cwds: &HashMap<i32, String>) -> Option<String> {
    rows.iter().find_map(|row| {
        cwds.get(&row.pid)
            .and_then(|dir| checkout_label(dir))
            .or_else(|| row.command.split_whitespace().find_map(checkout_label))
    })
}

fn is_system(row: &Row) -> bool {
    let program = row.command.split_whitespace().next().unwrap_or("");
    row.uid == 0
        || ["/System/", "/usr/libexec/", "/usr/sbin/", "/sbin/"]
            .iter()
            .any(|prefix| program.starts_with(prefix))
}

/// What <row> belongs to, or None when it is a system daemon that has not
/// stayed over BUSY_PERCENT in every interval of a span: it is busy only
/// while it keeps using CPU, not for one interval.
fn owner_of(by_pid: &HashMap<i32, &Row>, row: &Row, cwds: &HashMap<i32, String>) -> Option<Owner> {
    let ancestors = chain(by_pid, row);
    if row.is_test_binary() {
        return Some(Owner::Test {
            checkout: checkout_of(&ancestors, cwds),
        });
    }
    for (at, ancestor) in ancestors.iter().enumerate() {
        let words: Vec<&str> = ancestor.command.split_whitespace().collect();
        if words.first().is_some_and(|w| basename(w) == "builds") {
            return Some(Owner::Builds {
                pid: ancestor.pid,
                command: words[1..].join(" "),
                checkout: checkout_of(&ancestors[at..], cwds)
                    .or_else(|| checkout_of(&ancestors, cwds)),
                minutes: ancestor.age_seconds / 60,
            });
        }
        let argv: Vec<String> = words.iter().map(|w| w.to_string()).collect();
        if is_agent_argv(&argv) {
            return Some(Owner::Agent {
                shell: ancestor.pid,
                checkout: checkout_of(&ancestors[at..], cwds)
                    .or_else(|| checkout_of(&ancestors, cwds)),
            });
        }
    }
    if is_system(row) {
        let program = row.command.split_whitespace().next().unwrap_or("");
        let span = row.sustained.filter(|s| s.percent > BUSY_PERCENT)?;
        return Some(Owner::System {
            name: basename(program).to_string(),
            span,
        });
    }
    Some(Owner::Other)
}

/// The checkout (`repo/checkout`) that <parts>, the parts of a path, name under
/// a builds root: `/Volumes/Builds`, or a folder named `REMOTE_ROOT` or
/// `LINUX_ROOT`, which a remote host keeps in its home.
fn under_builds_root(parts: &[&str]) -> Option<String> {
    let at = parts.iter().enumerate().find_map(|(at, part)| {
        let root = [crate::host::REMOTE_ROOT, crate::host::LINUX_ROOT].contains(part)
            || (*part == "Builds" && at > 0 && parts[at - 1] == "Volumes");
        root.then_some(at)
    })?;
    Some(format!("{}/{}", parts.get(at + 1)?, parts.get(at + 2)?))
}

/// The checkout (`repo/checkout`) of a builds root that the program of
/// <command> runs from, as an app that a step launched does: launchd, not the
/// step, is its parent, so only its path says whose it is. A builds root is
/// <local_root> (this Mac's) or one that `under_builds_root` names.
fn checkout_under(command: &str, local_root: Option<&Path>) -> Option<String> {
    let program = Path::new(command.split_whitespace().next()?);
    let name = |part: Option<std::path::Component>| part?.as_os_str().to_str().map(str::to_string);
    if let Some(rest) = local_root.and_then(|root| program.strip_prefix(root).ok()) {
        let mut parts = rest.components();
        return Some(format!("{}/{}", name(parts.next())?, name(parts.next())?));
    }
    under_builds_root(
        &program
            .iter()
            .filter_map(|part| part.to_str())
            .collect::<Vec<_>>(),
    )
}

/// One of a host's busiest processes, with whose it is.
#[derive(Clone, Debug, PartialEq)]
pub struct Top {
    /// The share of a core it used since the host's previous reading.
    pub percent: f64,
    /// The program's file name.
    pub program: String,
    /// "builds app-build bae ... (bae/ios-1)", "an agent's shell", "a test
    /// binary" or "not builds".
    pub owner: String,
}

/// The <count> processes of <rows> that used the most CPU, each with what it
/// belongs to. A working folder is not read, so a checkout shows only when
/// the process's command line or an ancestor's names it. <local_root> is the
/// builds root of this Mac, when the rows are this Mac's.
pub fn top_by_cpu(rows: &[Row], count: usize, local_root: Option<&Path>) -> Vec<Top> {
    let by_pid: HashMap<i32, &Row> = rows.iter().map(|r| (r.pid, r)).collect();
    let mut used: Vec<(&Row, f64)> = rows
        .iter()
        .filter(|row| !row.zombie)
        .filter_map(|row| Some((row, row.cpu_percent?)))
        .collect();
    used.sort_by(|a, b| b.1.total_cmp(&a.1));
    used.into_iter()
        .take(count)
        .map(|(row, percent)| {
            let at = |checkout: &Option<String>| {
                checkout
                    .as_ref()
                    .map_or(String::new(), |checkout| format!(" ({checkout})"))
            };
            let owner = match owner_of(&by_pid, row, &HashMap::new()) {
                Some(Owner::Builds {
                    command, checkout, ..
                }) => {
                    let command: String = command.chars().take(60).collect();
                    format!("builds {command}{}", at(&checkout))
                }
                Some(Owner::Agent { checkout, .. }) => format!("an agent's shell{}", at(&checkout)),
                Some(Owner::Test { checkout }) => format!("a test binary{}", at(&checkout)),
                Some(Owner::System { .. }) | Some(Owner::Other) | None => {
                    match checkout_under(&row.command, local_root) {
                        Some(checkout) => format!("builds step's process ({checkout})"),
                        None => "not builds".to_string(),
                    }
                }
            };
            Top {
                percent,
                program: basename(row.command.split_whitespace().next().unwrap_or("")).to_string(),
                owner,
            }
        })
        .collect()
}

fn minutes(seconds: i64) -> i64 {
    seconds / 60
}

/// Where a host's samples go and when the command is written, so a file name
/// holds the host, the pid and the time.
#[derive(Clone, Debug, PartialEq)]
pub struct Sampling {
    /// The home folder as the host's shell writes it: the real path here,
    /// `$HOME` over ssh.
    home: String,
    /// The ssh target, when the host is not this Mac.
    target: Option<String>,
    /// Unix seconds.
    at: i64,
}

impl Sampling {
    pub fn new(host: &Host, at: i64) -> Sampling {
        Sampling {
            home: match host.target {
                Some(_) => "$HOME".to_string(),
                None => std::env::var("HOME").unwrap_or_else(|_| "$HOME".to_string()),
            },
            target: host.target.clone(),
            at,
        }
    }

    /// The command the person runs to sample <pid> into builds' store. It
    /// makes the folder and runs `sudo sample`; health never runs sudo.
    fn command(&self, host: &str, pid: i32) -> String {
        let dir = format!("{}/Library/Application Support/builds/samples", self.home);
        let file = format!("{dir}/{host}-{pid}-{}.txt", self.at);
        let script =
            format!("mkdir -p \"{dir}\" && sudo sample {pid} {SAMPLE_SECONDS} -file \"{file}\"");
        match &self.target {
            Some(target) => format!("ssh -t {target} '{script}'"),
            None => script,
        }
    }
}

fn is_fseventsd(row: &Row) -> bool {
    is_system(row) && basename(row.command.split_whitespace().next().unwrap_or("")) == FSEVENTSD
}

/// What the person does about <busy>, when it looks stuck.
fn action_for(host: &str, owner: &Owner, row: &Row, sampling: &Sampling) -> Option<Advice> {
    let sample = sampling.command(host, row.pid);
    match owner {
        Owner::System { name, span } if name == FSEVENTSD => Some(Advice::run(
            format!(
                "fseventsd used {} of CPU and stayed over {BUSY_PERCENT:.0}% of a core in every interval of the last {}m; read a sample of it before anyone kills fseventsd, and take the sample with",
                duration(row.cpu_seconds as i64),
                minutes(span.seconds),
            ),
            sample,
        )),
        Owner::System { span, .. } => Some(Advice::run(
            format!(
                "this system daemon stayed over {BUSY_PERCENT:.0}% of a core in every interval of the last {}m (at least {:.0}%); read a sample of it before anyone kills it, and take the sample with",
                minutes(span.seconds),
                span.percent,
            ),
            sample,
        )),
        _ => None,
    }
}

/// The busy processes among <rows> on <host>, most CPU time first, each with
/// its owner. <cwds> are the working folders of `pids_to_place(rows)`. The
/// dashboard (<dashboard>, its pid on this host) is never one: it runs as
/// long as the machine is up and is busy whenever the volume changes a lot,
/// and health checks it only for being up.
pub fn judge(
    host: &str,
    rows: &[Row],
    cwds: &HashMap<i32, String>,
    sampling: &Sampling,
    dashboard: Option<i32>,
) -> Vec<Busy> {
    let by_pid: HashMap<i32, &Row> = rows.iter().map(|r| (r.pid, r)).collect();
    let mut found: Vec<Busy> = rows
        .iter()
        .filter(|row| Some(row.pid) != dashboard)
        .filter_map(|row| Some((row, busy_share(row)?)))
        .filter_map(|(row, percent)| {
            let owner = owner_of(&by_pid, row, cwds)?;
            let action = action_for(host, &owner, row, sampling);
            Some(Busy {
                host: host.to_string(),
                pid: row.pid,
                cpu_percent: percent,
                cpu_seconds: row.cpu_seconds,
                age_seconds: row.age_seconds,
                command: row.command.clone(),
                owner,
                action,
            })
        })
        .collect();
    found.sort_by(|a, b| b.cpu_seconds.total_cmp(&a.cpu_seconds));
    found
}

impl Busy {
    /// The line under "needs action", when the process looks stuck.
    pub fn finding(&self) -> Option<Advice> {
        self.action.as_ref().map(|action| Advice {
            text: format!(
                "busy: {} pid {} ({}) {}",
                self.host,
                self.pid,
                shown(basename(
                    self.command.split_whitespace().next().unwrap_or("")
                )),
                action.text
            ),
            command: action.command.clone(),
        })
    }
}

/// An fseventsd that refuses every client.
#[derive(Clone, Debug, PartialEq)]
pub struct Wedged {
    pub pid: i32,
    pub finding: Advice,
}

/// <event_id> is what `FSEventsGetCurrentEventId` returned on <host>: 0 means
/// fseventsd does not answer. A running fseventsd that does not answer is
/// wedged, busy or not, and a plain `kill` does not end it.
pub fn wedged(host: &str, rows: &[Row], event_id: u64, sampling: &Sampling) -> Option<Wedged> {
    if event_id != 0 {
        return None;
    }
    let row = rows.iter().find(|row| is_fseventsd(row))?;
    let sample = sampling.command(host, row.pid);
    Some(Wedged {
        pid: row.pid,
        finding: Advice::run(
            format!(
                "fseventsd does not answer: {host} pid {pid} has run {} and refuses every client (its current event id is 0). A plain kill does not end an fseventsd that does not answer, so end it with sudo kill -9 {pid} once you have read a sample of it. Take the sample with",
                duration(row.age_seconds),
                pid = row.pid,
            ),
            sample,
        ),
    })
}

/// What reading one host gave.
pub struct HostBusy {
    pub host: String,
    pub read: HostRead,
    /// The lines ssh printed when the host refused a session on a shared
    /// connection (ssh_sessions.rs), which no other line of the read shows.
    pub ssh_refused: Option<String>,
}

/// The outcome of listing and placing a host's busy processes.
pub enum HostRead {
    ScanFailed(String),
    PlacementFailed(String),
    Activity(ProcessActivity),
}

/// The busy processes and their placement in checkouts.
pub struct ProcessActivity {
    pub busy: Vec<Busy>,
    /// A lookup diagnostic beside usable activity.
    pub placement_diagnostic: Option<String>,
    /// Set on this Mac only, the one host whose fseventsd health can ask.
    pub wedged: Option<Wedged>,
}

impl HostBusy {
    /// The activity the report can show, or why it is unavailable.
    pub fn activity(&self) -> Result<&ProcessActivity, &str> {
        match &self.read {
            HostRead::Activity(activity) => Ok(activity),
            HostRead::ScanFailed(error) | HostRead::PlacementFailed(error) => Err(error),
        }
    }

    /// A placement diagnostic, once the initial host scan succeeded.
    fn placement_diagnostic(&self) -> Option<&str> {
        match &self.read {
            HostRead::ScanFailed(_) => None,
            HostRead::PlacementFailed(error) => Some(error),
            HostRead::Activity(activity) => activity.placement_diagnostic.as_deref(),
        }
    }

    /// The busy rows and diagnostic the report can show together.
    pub fn report(&self) -> (Option<&[Busy]>, Option<&str>) {
        let activity = self.activity().ok();
        let error = match &self.read {
            HostRead::ScanFailed(error) => Some(error.as_str()),
            _ => self.placement_diagnostic(),
        };
        (activity.map(|activity| activity.busy.as_slice()), error)
    }
}

/// What a script printed on a host: its exit status, its output, and its
/// stderr without the lines ssh printed when the host refused a session.
struct Ran {
    status: std::process::ExitStatus,
    stdout: String,
    stderr: String,
}

/// Runs <script> on <host> and reads what it printed. The lines ssh printed
/// when the host refused a session go to <ssh_refused>, which keeps the first
/// such lines it gets.
fn run_on(
    ssh: &Ssh,
    host: &Host,
    script: &str,
    what: &str,
    ssh_refused: &mut Option<String>,
) -> Result<Ran, String> {
    let output = command_output(
        command_at(ssh, host, script, crate::host::Terminal::None)
            .map_err(crate::fail::Fail::text)?,
        what,
    )?;
    let (refused, stderr) =
        crate::ssh_sessions::split_refused(&String::from_utf8_lossy(&output.stderr));
    *ssh_refused = ssh_refused.take().or(refused);
    Ok(Ran {
        status: output.status,
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: stderr.trim().to_string(),
    })
}

/// The start time of each process that still runs, by the host's clock.
fn live_starts(
    ssh: &Ssh,
    host: &Host,
    ssh_refused: &mut Option<String>,
) -> Result<HashMap<i32, i64>, String> {
    let what = format!("process lifetimes on {}", crate::host::place(&host.name));
    let ran = run_on(
        ssh,
        host,
        &crate::host_scan::timed_ps_script(),
        &what,
        ssh_refused,
    )?;
    if !ran.status.success() {
        return Err(format!("{what} failed ({}): {}", ran.status, ran.stderr));
    }
    let (_, at, rows) =
        crate::host_scan::timed_rows(&ran.stdout).map_err(|error| format!("{what}: {error}"))?;
    Ok(rows
        .into_iter()
        .filter(|row| !row.zombie)
        .map(|row| (row.pid, crate::process_readings::start_of(at, &row)))
        .collect())
}

/// The working folders found by lsof and any diagnostic beside those rows.
/// The lines ssh printed when the host refused a session go to <ssh_refused>
/// and out of the diagnostic and the failure text.
fn folders_on(
    ssh: &Ssh,
    host: &Host,
    pids: &[i32],
    ssh_refused: &mut Option<String>,
) -> Result<(HashMap<i32, String>, Option<String>), String> {
    let list: Vec<String> = pids.iter().map(|pid| pid.to_string()).collect();
    let what = format!("lsof on {}", crate::host::place(&host.name));
    let script = format!("lsof -a -d cwd -Fpn -p {}", list.join(","));
    let ran = run_on(ssh, host, &script, &what, ssh_refused)?;
    let folders = parse_lsof(&ran.stdout);
    let diagnostic = (!ran.stderr.is_empty()).then(|| format!("{what} wrote: {}", ran.stderr));
    if ran.status.success()
        || (ran.status.code() == Some(1) && (diagnostic.is_none() || !folders.is_empty()))
    {
        return Ok((folders, diagnostic));
    }
    Err(format!(
        "{what} failed ({}){}",
        ran.status,
        diagnostic.map_or_else(String::new, |said| format!(". {said}"))
    ))
}

/// The folders `lsof -Fpn` lists, as pid to path.
pub fn parse_lsof(text: &str) -> HashMap<i32, String> {
    let mut pid = None;
    let mut found = HashMap::new();
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix('p') {
            pid = rest.parse().ok();
        } else if let (Some(path), Some(pid)) = (line.strip_prefix('n'), pid) {
            found.insert(pid, path.to_string());
        }
    }
    found
}

pub fn now_seconds() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("the clock is after 1970")
        .as_secs() as i64
}

/// Judges the processes that <scan> read on <host>, and skips the dashboard,
/// whose pid on the host is <dashboard>.
pub fn read(
    ssh: &Ssh,
    host: &Host,
    scan: &Result<crate::host_scan::Scan, String>,
    dashboard: Option<i32>,
) -> HostBusy {
    let mut ssh_refused = None;
    let read = match scan {
        Err(error) => HostRead::ScanFailed(error.clone()),
        Ok(scan) => {
            let sampling = Sampling::new(host, now_seconds());
            match read_activity(ssh, host, scan, &sampling, dashboard, &mut ssh_refused) {
                Ok(activity) => HostRead::Activity(activity),
                Err(error) => HostRead::PlacementFailed(error),
            }
        }
    };
    HostBusy {
        host: host.name.clone(),
        read,
        ssh_refused,
    }
}

fn join_diagnostics(earlier: Option<String>, later: String) -> String {
    match earlier {
        Some(earlier) => format!("{earlier}. {later}"),
        None => later,
    }
}

fn read_activity(
    ssh: &Ssh,
    host: &Host,
    scan: &crate::host_scan::Scan,
    sampling: &Sampling,
    dashboard: Option<i32>,
    ssh_refused: &mut Option<String>,
) -> Result<ProcessActivity, String> {
    let mut rows = Cow::Borrowed(scan.rows.as_slice());
    let pids = pids_to_place(&rows, scan.uid);
    let mut placement_diagnostic = None;
    let cwds = if pids.is_empty() {
        HashMap::new()
    } else {
        match &host.target {
            Some(_) => {
                let (cwds, diagnostic) = folders_on(ssh, host, &pids, ssh_refused)?;
                let unplaced: HashSet<_> = pids
                    .iter()
                    .copied()
                    .filter(|pid| !cwds.contains_key(pid))
                    .collect();
                placement_diagnostic = diagnostic;
                if !unplaced.is_empty() {
                    // lsof can omit a living process whose working folder
                    // it cannot see. Recheck only the unplaced rows' lifetimes.
                    match live_starts(ssh, host, ssh_refused) {
                        Ok(live) => {
                            let mut without_folder = Vec::new();
                            rows.to_mut().retain(|row| {
                                if !unplaced.contains(&row.pid) {
                                    return true;
                                }
                                let stays = live.get(&row.pid).is_some_and(|start| {
                                    crate::process_readings::same_start(
                                        crate::process_readings::start_of(scan.at, row),
                                        *start,
                                    )
                                });
                                if stays {
                                    without_folder.push(row.pid.to_string());
                                } else {
                                    crate::output::note(format!(
                                        "busy processes on {}: PID {} exited after the scan",
                                        host.name, row.pid
                                    ));
                                }
                                stays
                            });
                            if !without_folder.is_empty() {
                                let missing = format!(
                                    "lsof on {} found no working folder for these living PIDs: {}",
                                    crate::host::place(&host.name),
                                    without_folder.join(", ")
                                );
                                placement_diagnostic =
                                    Some(join_diagnostics(placement_diagnostic, missing));
                            }
                        }
                        Err(error) => {
                            let error = join_diagnostics(placement_diagnostic, error);
                            if cwds.is_empty() {
                                return Err(error);
                            }
                            placement_diagnostic = Some(error);
                            rows.to_mut().retain(|row| !unplaced.contains(&row.pid));
                        }
                    }
                }
                cwds
            }
            None => pids
                .iter()
                .filter_map(|pid| {
                    crate::procs::cwd(*pid).map(|dir| (*pid, dir.display().to_string()))
                })
                .collect(),
        }
    };
    let wedged = match host.target {
        None => wedged(
            &host.name,
            &rows,
            crate::daemon::fsevents::Stream::current_event_id(),
            sampling,
        ),
        Some(_) => None,
    };
    Ok(ProcessActivity {
        busy: judge(&host.name, &rows, &cwds, sampling, dashboard),
        placement_diagnostic,
        wedged,
    })
}

/// The "needs action" lines for <hosts>.
pub fn findings(hosts: &[HostBusy]) -> Vec<Finding> {
    let mut out = Vec::new();
    let said = |advice: Advice| Finding::new(FindingKind::Busy, advice);
    let same =
        |advice: Advice, identity: String| Finding::identified(FindingKind::Busy, advice, identity);
    for host in hosts {
        if let Some(said) = &host.ssh_refused {
            out.push(Finding::new(
                FindingKind::Ssh,
                Advice::said(format!(
                    "ssh to {}: the host refused a session on a shared connection, though builds keeps its sessions under the limit it read for that host. ssh said: {said}",
                    host.host
                )),
            ));
        }
        if let Some(error) = host.placement_diagnostic() {
            out.push(said(Advice::said(format!(
                "busy processes on {}: {error}",
                host.host
            ))));
        }
        if let HostRead::ScanFailed(error) = &host.read {
            out.push(said(Advice::said(format!(
                "busy processes on {}: not read: {error}",
                host.host
            ))));
        }
        let Ok(read) = host.activity() else { continue };
        // A wedged fseventsd gets its own finding, in place of the busy one.
        out.extend(read.wedged.iter().map(|w| {
            same(
                w.finding.clone(),
                format!("wedged {} pid {}", host.host, w.pid),
            )
        }));
        let skip = read.wedged.as_ref().map(|w| w.pid);
        out.extend(
            read.busy
                .iter()
                .filter(|busy| Some(busy.pid) != skip)
                .filter_map(|busy| {
                    let advice = busy.finding()?;
                    Some(same(advice, format!("busy {} pid {}", busy.host, busy.pid)))
                }),
        );
    }
    out
}

#[cfg(test)]
#[path = "stuck_tests.rs"]
mod tests;
