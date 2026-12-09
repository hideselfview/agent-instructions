//! The compile cache that both Macs share. One Mac, the cache server, keeps
//! it on its build volume and serves it over WebDAV on one address, which
//! is the address of a cable between the Macs; every sccache server of a
//! Mac then reads and writes it as the second level of a two-level cache
//! (SCCACHE_MULTILEVEL_CHAIN `disk,webdav`): a crate that either Mac
//! compiled is a hit on both.
//!
//! `builds host cache-server <name> <address>` records which host serves and
//! on which address (`Record`). `builds install` and `builds host setup` then
//! give each Mac the `Role` that follows: the address to read and write, and
//! on the server's host also the WebDAV server, which is Apple's httpd with
//! mod_dav, run by a launchd job of its own (`LABEL`). No Linux host takes
//! part, since the cable joins Macs.
//!
//! A compile does not wait on the shared cache. Each Mac runs two sccache
//! servers over its one disk cache folder: the main one, whose chain has the
//! shared cache as its second level, and a second one, on `LOCAL_PORT`,
//! whose only level is the disk. At the start of each run builds asks the
//! shared cache's server one HTTP request with a short limit (`answers`), and
//! the run compiles through the main server if it answers, else through the
//! second one (`Role::run_port`, `Role::probe_script`). The next run asks
//! again, so the shared cache comes back for the first run that starts after
//! it answers, and no state is kept. A run that started while the shared
//! cache answered and loses it keeps its compile through the main server,
//! which gives up on each read after `SHARED_READ_SECONDS`. The cache is bounded by size, least recently used first
//! (`prune`) and deleted after a day without a read or a write, because a file's access time says when a compile last read it.

use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use crate::fail;
use crate::fail::{Context, Result};
use crate::host_platform::Os;
use crate::output::note;
use crate::places::Places;
use crate::prune::Run;
use crate::service_manager::Manager;
use crate::text::human;
use crate::tool::Tool;

/// The TCP port of the WebDAV server.
pub const PORT: u16 = 4227;

/// How long the check at the start of a run waits for the server to answer.
/// The server answers in about 3 ms over the cable.
pub const ANSWER_LIMIT: Duration = Duration::from_millis(200);

/// The folder of the cache's files, in the build root's caches. It is none of
/// `manifest::SHARED_CACHES`: no tool looks for it, and neither the floor nor
/// the prune of those caches deletes it (`prune` does).
pub const DIR: &str = "sccache-shared";

/// The name of the WebDAV server's launchd job.
pub const LABEL: &str = "local.sccache-shared";

/// How long a file stays in the cache without a compile reading or writing
/// it.
pub const MAX_IDLE: Duration = Duration::from_secs(24 * 3600);

/// The most the cache keeps, in KiB: 100 GiB, which the person chose. The
/// cache server's build volume then still has room for its build folders, and
/// its own sccache disk cache is capped at 30 GiB.
pub const CAP_KIB: u64 = 100 * 1024 * 1024;

/// How long the server may take to listen after builds starts it.
const START_LIMIT: Duration = Duration::from_secs(10);

/// Which host serves the cache and on which address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    /// The host's name in `builds host list`: `local` or a recorded host.
    pub host: String,
    /// The address on which the server listens and the Macs reach it.
    pub address: Ipv4Addr,
}

/// The file that holds the record, beside the file of the recorded hosts.
fn record_file(places: &Places) -> PathBuf {
    crate::host::hosts_file(places).with_file_name("sccache-server")
}

/// The record, or None when no host serves the cache.
pub fn read(places: &Places) -> Result<Option<Record>> {
    let file = record_file(places);
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => fail!("reading {}: {error}", file.display()),
    };
    let [host, address] = text.split_whitespace().collect::<Vec<_>>()[..] else {
        fail!(
            "{} is not `<host> <address>`: {:?}",
            file.display(),
            text.trim()
        );
    };
    let address = address
        .parse()
        .context(|| format!("reading the address in {}", file.display()))?;
    Ok(Some(Record {
        host: host.to_string(),
        address,
    }))
}

/// Records <record>, or with None that no host serves the cache.
pub fn write(places: &Places, record: Option<&Record>) -> Result<()> {
    let file = record_file(places);
    match record {
        Some(record) => {
            let dir = file.parent().expect("a file has a folder");
            std::fs::create_dir_all(dir).context(|| format!("creating {}", dir.display()))?;
            crate::whole_file::write(&file, format!("{} {}\n", record.host, record.address))
        }
        None => crate::whole_file::remove_if_present(&file).map(|_| ()),
    }
}

/// What a Mac does with the shared cache.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Role {
    /// The address of the cache's WebDAV server.
    pub address: Ipv4Addr,
    /// Whether this Mac runs that server.
    pub serves: bool,
}

impl Role {
    /// The role of the host named <name>, which runs <os>, under <record>:
    /// None for a Linux host or when no host serves the cache.
    pub fn of(record: Option<&Record>, name: &str, os: Os) -> Option<Role> {
        let record = record?;
        (os == Os::Mac).then(|| Role {
            address: record.address,
            serves: record.host == name,
        })
    }

    /// The role that `builds host setup-here --cache <address> [--serve]`
    /// gives this host; None without `--cache`.
    pub fn of_args(args: &crate::args::Args) -> Result<Option<Role>> {
        let serves = args.switch("serve");
        let Some(address) = args.value("cache")? else {
            if serves {
                fail!("--serve needs --cache <address>");
            }
            return Ok(None);
        };
        let address = address
            .parse()
            .context(|| format!("--cache needs an IPv4 address, not {address}"))?;
        Ok(Some(Role { address, serves }))
    }

    /// The port a run starts now sets as its SCCACHE_SERVER_PORT: None to
    /// use the main server, when the shared cache's server answers
    /// (`answers`), else `LOCAL_PORT`.
    pub fn run_port(&self) -> Option<u16> {
        (!answers(self.address, ANSWER_LIMIT)).then_some(crate::sccache::LOCAL_PORT)
    }

    /// The shell lines that make `run_port`'s choice in a script that a Mac
    /// runs over ssh: one request to the server with the same limit.
    pub fn probe_script(&self) -> String {
        format!(
            "if [ \"$(uname -s)\" = Darwin ] && ! curl -s -m {limit} -o /dev/null {endpoint}/; then SCCACHE_SERVER_PORT={port}; export SCCACHE_SERVER_PORT; fi\n",
            limit = ANSWER_LIMIT.as_secs_f64(),
            endpoint = self.endpoint(),
            port = crate::sccache::LOCAL_PORT
        )
    }

    /// The words that give a host this role, for `builds host setup-here`.
    pub fn words(&self) -> String {
        let serve = if self.serves { " --serve" } else { "" };
        format!(" --cache {}{serve}", self.address)
    }

    /// The URL of the WebDAV server, which sccache's server reads as its
    /// SCCACHE_WEBDAV_ENDPOINT.
    pub fn endpoint(&self) -> String {
        format!("http://{}:{PORT}", self.address)
    }
}

/// The folder of the cache's files on a host whose build root is <root>.
pub fn data_dir(caches: &Path) -> PathBuf {
    caches.join(DIR)
}

/// The folder of the WebDAV server's configuration, lock database and
/// process id file. Its name starts with a dot, so it is none of the volume's
/// repos (`is_reserved_name`).
fn run_dir(places: &Places) -> PathBuf {
    places.root.join(".sccache-shared")
}

/// The file the server writes its errors to, relative to the home folder.
const LOG_FILE: &str = "Library/Logs/sccache-shared.log";

/// What httpd's configuration holds for a server that listens on <address>
/// and serves the folder <data>, keeping its files in <run>: Apple's httpd
/// with mod_dav, which stores each PUT as a file, and nothing else. The
/// server answers no request for a file outside <data>.
fn httpd_conf(address: Ipv4Addr, data: &Path, run: &Path, log: &Path) -> String {
    let (data, run, log) = (data.display(), run.display(), log.display());
    format!(
        r#"# Written by builds install.
ServerRoot "/usr"
ServerName {address}
Listen {address}:{PORT}
PidFile "{run}/httpd.pid"
ErrorLog "{log}"
LoadModule mpm_event_module libexec/apache2/mod_mpm_event.so
LoadModule authz_core_module libexec/apache2/mod_authz_core.so
LoadModule unixd_module libexec/apache2/mod_unixd.so
LoadModule dav_module libexec/apache2/mod_dav.so
LoadModule dav_fs_module libexec/apache2/mod_dav_fs.so
DavLockDB "{run}/davlock"
DocumentRoot "{data}"
<Directory "{data}">
  Dav On
  Require all granted
</Directory>
"#
    )
}

/// launchd's job for the WebDAV server whose configuration is the file
/// <conf>.
fn plist(conf: &Path) -> String {
    // KeepAlive starts the server again when it exits, as when the cable's
    // address is not there yet at login or the volume is not mounted.
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<!-- Written by builds install. -->
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>{LABEL}</string>
  <key>ProgramArguments</key>
  <array>
    <string>/usr/sbin/httpd</string>
    <string>-f</string>
    <string>{conf}</string>
    <string>-DFOREGROUND</string>
  </array>
  <key>SoftResourceLimits</key>
  <dict>
    <key>NumberOfFiles</key>
    <integer>65536</integer>
  </dict>
  <key>HardResourceLimits</key>
  <dict>
    <key>NumberOfFiles</key>
    <integer>65536</integer>
  </dict>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <true/>
</dict>
</plist>
"#,
        conf = conf.display()
    )
}

/// The WebDAV server's launchd job.
fn manager() -> Manager {
    Manager {
        os: Os::Mac,
        label: LABEL,
    }
}

/// Whether the WebDAV server at <address> answers one HTTP request, with any
/// status, within <limit> in all.
pub fn answers(address: Ipv4Addr, limit: Duration) -> bool {
    answers_at(SocketAddr::from((address, PORT)), limit)
}

fn answers_at(server: SocketAddr, limit: Duration) -> bool {
    let start = Instant::now();
    let Ok(mut stream) = TcpStream::connect_timeout(&server, limit) else {
        return false;
    };
    let left = limit
        .saturating_sub(start.elapsed())
        .max(Duration::from_millis(1));
    let mut head = [0u8; 5];
    stream.set_write_timeout(Some(left)).is_ok()
        && stream.set_read_timeout(Some(left)).is_ok()
        && stream.write_all(b"HEAD / HTTP/1.0\r\n\r\n").is_ok()
        && stream.read_exact(&mut head).is_ok()
        && &head == b"HTTP/"
}

/// This Mac's role, when a host serves the shared cache and this one is a
/// Mac.
pub fn local_role(places: &Places) -> Result<Option<Role>> {
    Ok(Role::of(
        read(places)?.as_ref(),
        crate::host::LOCAL,
        Os::here(),
    ))
}

/// The finding that the shared cache's server does not answer, which `builds
/// health` prints under "needs action": None when no host serves the cache
/// or <answered> says the server answers. Runs compile without the shared
/// cache meanwhile, so the finding names the command that starts the server
/// again.
pub fn down_finding(record: Option<&Record>, answered: bool) -> Option<crate::health::Advice> {
    let record = record.filter(|_| !answered)?;
    Some(crate::health::Advice::run(
        format!(
            "the shared compile cache's server on host {host} does not answer at {address}:{PORT}, so builds compile from each Mac's own cache until it does. If the cable is plugged in, start the server with",
            host = record.host,
            address = record.address
        ),
        format!(
            "builds host cache-server {} {}",
            record.host, record.address
        ),
    ))
}

/// `down_finding` for the server of the record under <places>, which it asks
/// now.
pub fn down_finding_now(places: &Places) -> Result<Option<crate::health::Advice>> {
    let record = read(places)?;
    let answered = record
        .as_ref()
        .is_none_or(|record| answers(record.address, HEALTH_LIMIT));
    Ok(down_finding(record.as_ref(), answered))
}

/// How long health waits for the server to answer.
const HEALTH_LIMIT: Duration = Duration::from_secs(1);

/// Whether something accepts connections on <address>'s port.
fn listening(address: Ipv4Addr) -> bool {
    TcpStream::connect_timeout(
        &SocketAddr::from((address, PORT)),
        Duration::from_millis(500),
    )
    .is_ok()
}

/// Writes the server's configuration and job and runs the job, when this
/// Mac's role is to serve, with the server listening on <address>. A server
/// that already runs with these files is left running. Otherwise builds
/// loads the job again and waits for the server to listen, and fails, with
/// the end of the server's log, when it does not.
pub fn serve(places: &Places, system: &crate::system::System, address: Ipv4Addr) -> Result<()> {
    let home = places.home.as_path();
    let run = run_dir(places);
    let data = data_dir(&places.caches());
    let conf = run.join("httpd.conf");
    let job_path = home.join(format!("Library/LaunchAgents/{LABEL}.plist"));
    let log = home.join(LOG_FILE);
    for dir in [
        &run,
        &data,
        job_path.parent().expect("the job file has a folder"),
        log.parent().expect("the log has a folder"),
    ] {
        std::fs::create_dir_all(dir).context(|| format!("creating {}", dir.display()))?;
    }
    let mut changed =
        crate::install::write_if_changed(&conf, &httpd_conf(address, &data, &run, &log))?;
    changed |= crate::install::write_if_changed(&job_path, &plist(&conf))?;
    let manager = manager();
    let job = manager.read_job(system, places.uid)?;
    let running = job.as_ref().and_then(|job| job.running_pid()).is_some();
    if !changed && running && listening(address) {
        note(format!(
            "the shared cache server already runs on {address}:{PORT}"
        ));
        return Ok(());
    }
    if job.is_some() {
        manager.stop(system, places.uid)?;
    }
    manager.start(system, places.uid, &job_path)?;
    let start = Instant::now();
    while !listening(address) {
        if start.elapsed() >= START_LIMIT {
            fail!(
                "the shared cache server does not listen on {address}:{PORT} {} seconds after builds started it: {}. Its log is ~/{LOG_FILE}",
                START_LIMIT.as_secs(),
                crate::install::last_lines(&log)
            );
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    note(format!(
        "started the shared cache server on {address}:{PORT} ({})",
        job_path.display()
    ));
    Ok(())
}

/// One file of the cache.
struct Entry {
    path: PathBuf,
    bytes: u64,
    /// When a compile last read the file, or when it was written if that is
    /// later.
    used: SystemTime,
}

/// Every file under <dir>.
fn entries(dir: &Path, found: &mut Vec<Entry>) -> Result<()> {
    let listing = match std::fs::read_dir(dir) {
        Ok(listing) => listing,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => fail!("listing {}: {error}", dir.display()),
    };
    for entry in listing {
        let entry = entry.context(|| format!("listing {}", dir.display()))?;
        let path = entry.path();
        let Ok(meta) = entry.metadata() else {
            // A file the server or sccache deleted since the listing.
            continue;
        };
        if meta.is_dir() {
            entries(&path, found)?;
        } else if meta.is_file() {
            let used = meta
                .accessed()
                .into_iter()
                .chain(meta.modified())
                .max()
                .unwrap_or(SystemTime::UNIX_EPOCH);
            found.push(Entry {
                path,
                bytes: meta.len(),
                used,
            });
        }
    }
    Ok(())
}

/// What `prune_dir` deleted.
struct Pruned {
    files: usize,
    bytes: u64,
    /// When a compile last read the most recently used file deleted, or when
    /// it was written if that is later.
    newest_used: Option<SystemTime>,
}

/// Deletes the files of <dir> that no compile read or wrote for <max_idle>
/// before <now>, then the files that compiles read least recently, until the
/// files that are left add up to at most <cap_bytes>. On a dry run it only
/// counts them.
fn prune_dir(
    dir: &Path,
    cap_bytes: u64,
    max_idle: Duration,
    now: SystemTime,
    run: Run,
) -> Result<Pruned> {
    let mut found = Vec::new();
    entries(dir, &mut found)?;
    let mut total: u64 = found.iter().map(|entry| entry.bytes).sum();
    found.sort_by_key(|entry| entry.used);
    let mut pruned = Pruned {
        files: 0,
        bytes: 0,
        newest_used: None,
    };
    for entry in found {
        let idle = now.duration_since(entry.used).unwrap_or_default();
        if total <= cap_bytes && idle <= max_idle {
            break;
        }
        if !run.dry() {
            crate::whole_file::remove_if_present(&entry.path)?;
        }
        total -= entry.bytes;
        pruned.bytes += entry.bytes;
        pruned.files += 1;
        pruned.newest_used = Some(entry.used);
    }
    Ok(pruned)
}

/// <time> as seconds since 1970.
fn epoch(time: SystemTime) -> i64 {
    time.duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs() as i64)
}

/// Keeps the shared cache of this host, if it has one, to the files used in
/// the last `MAX_IDLE` and under `CAP_KIB`, and says how many files it deleted
/// and when a compile last used the newest of them, which shows whether the
/// cap holds only recent work.
pub fn prune(tool: &Tool, run: Run) -> Result<()> {
    let dir = data_dir(&tool.places.caches());
    if !dir.is_dir() {
        return Ok(());
    }
    let pruned = prune_dir(&dir, CAP_KIB * 1024, MAX_IDLE, SystemTime::now(), run)?;
    if let Some(newest) = pruned.newest_used {
        note(format!(
            "{} {} files ({}) of the shared compile cache, the ones used least recently, to keep the cache to the last 24 hours and under {}; the newest of them was last used {}",
            run.deleted(),
            pruned.files,
            human(pruned.bytes / 1024),
            human(CAP_KIB),
            crate::text::local_minute(epoch(newest))
        ));
    }
    Ok(())
}

/// How a cache of files has been used, as `usage` counts it.
#[derive(Debug, PartialEq, Eq)]
pub struct Usage {
    pub files: usize,
    pub bytes: u64,
    /// The bytes of the files last used more than 1, 6 and 12 hours before
    /// <now>.
    pub idle_bytes: [u64; 3],
}

/// Counts the files of <dir> and how much of them no compile read for more
/// than 1, 6 and 12 hours before <now>.
fn usage(dir: &Path, now: SystemTime) -> Result<Usage> {
    let mut found = Vec::new();
    entries(dir, &mut found)?;
    let mut usage = Usage {
        files: found.len(),
        bytes: 0,
        idle_bytes: [0; 3],
    };
    for entry in found {
        usage.bytes += entry.bytes;
        let idle = now.duration_since(entry.used).unwrap_or_default();
        for (hours, bytes) in [1, 6, 12].into_iter().zip(&mut usage.idle_bytes) {
            if idle > Duration::from_secs(hours * 3600) {
                *bytes += entry.bytes;
            }
        }
    }
    Ok(usage)
}

/// The line that says how this host's shared cache is used, or None when it
/// has none.
pub fn usage_line(places: &Places, now: SystemTime) -> Result<Option<String>> {
    let dir = data_dir(&places.caches());
    if !dir.is_dir() {
        return Ok(None);
    }
    let usage = usage(&dir, now)?;
    let kib = |bytes: u64| human(bytes / 1024);
    Ok(Some(format!(
        "shared compile cache  {} of {}, {} files; last used over 1 hour ago {}, over 6 hours {}, over 12 hours {}",
        kib(usage.bytes),
        human(CAP_KIB),
        usage.files,
        kib(usage.idle_bytes[0]),
        kib(usage.idle_bytes[1]),
        kib(usage.idle_bytes[2]),
    )))
}

/// `builds host cache-server`.
pub fn cmd_cache_server(tool: &Tool, args: &crate::args::Args) -> Result<()> {
    let places = &tool.places;
    let words = args.positional();
    if args.switch("here") {
        let line = usage_line(places, SystemTime::now())?;
        crate::output::say(line.unwrap_or_else(|| "no shared compile cache here".to_string()));
        return Ok(());
    }
    match words {
        [] => match read(places)? {
            Some(record) => {
                crate::output::say(format!(
                    "host {} serves the shared compile cache on {}:{PORT}",
                    record.host, record.address
                ));
                let host = crate::host::named(places, &record.host)?;
                if host.target.is_none() {
                    crate::output::say(usage_line(places, SystemTime::now())?.unwrap_or_default());
                } else {
                    let said = crate::host_setup::run_builds_there(
                        places,
                        &tool.ssh(),
                        &host,
                        "host cache-server --here",
                        "reading the shared cache's use",
                    )?;
                    crate::output::say(said.trim());
                }
            }
            None => crate::output::say("no host serves a shared compile cache"),
        },
        [none] if none == "none" => {
            write(places, None)?;
            crate::output::say(
                "no host serves a shared compile cache; each Mac's sccache server uses its own disk cache only",
            );
            crate::install::set_up_sccache(tool)?;
        }
        [name, address] => {
            let hosts = crate::host::all(places)?;
            let Some(host) = hosts.iter().find(|host| host.name == *name) else {
                fail!("no host named {name} (`builds host list`)");
            };
            let address: Ipv4Addr = address
                .parse()
                .context(|| format!("{address} is not an IPv4 address"))?;
            if host.target.is_some() {
                let os = crate::host::read_probe(&tool.ssh(), host.target.as_deref())
                    .map_err(fail::Fail::Message)?
                    .platform
                    .os;
                if os != Os::Mac {
                    fail!("host {name} runs {os:?}: only a Mac serves the shared compile cache");
                }
            }
            write(
                places,
                Some(&Record {
                    host: name.clone(),
                    address,
                }),
            )?;
            crate::install::set_up_sccache(tool)?;
            crate::output::say(format!(
                "host {name} serves the shared compile cache on {address}:{PORT}"
            ));
        }
        _ => fail!(
            "{}",
            crate::command::Command::Host(crate::command::host::CacheServer).usage_text()
        ),
    }
    Ok(())
}

#[cfg(test)]
#[path = "shared_cache_tests.rs"]
mod tests;
