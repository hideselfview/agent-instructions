//! The service manager that runs builds' jobs on each host: launchd on
//! macOS, the user's systemd on Linux. One `Manager` serves the shared
//! sccache server (its job starts at login, restarts when it exits and has no
//! idle timeout, so no client has a reason to start a server of its own;
//! install.rs `run_sccache_server`) and the cleanup service
//! (cleanup_service.rs).

use std::path::{Path, PathBuf};
use std::process::Stdio;

use crate::fail;
use crate::fail::{Context, Result};
use crate::host_platform::Os;
use crate::sccache::Job;
use crate::system::{Program, System};

/// The name of the server's job: launchd's label, and the stem of systemd's
/// unit file.
pub const LABEL: &str = "local.sccache-server";

/// The name of the job of the second server, which keeps no shared cache
/// level (`local_job_text`).
pub const LOCAL_LABEL: &str = "local.sccache-server-local";

/// How long, in whole seconds, a compile waits for the shared cache to answer
/// a read, which sccache counts in whole seconds. Without it a read from an
/// address that drops packets waits 60 seconds, and a compile that finds no
/// disk hit waits for it.
pub const SHARED_READ_SECONDS: u32 = 1;

/// The service manager of OS `os`, for the job named `label`: one type for
/// the sccache server's job and the cleanup service's (cleanup_service.rs).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Manager {
    pub os: Os,
    pub label: &'static str,
}

impl Manager {
    /// The sccache server's job under the manager of OS <os>.
    pub fn sccache(os: Os) -> Manager {
        Manager { os, label: LABEL }
    }

    /// The sccache server's job under this machine's manager.
    pub fn here() -> Manager {
        Manager::sccache(Os::here())
    }

    /// systemd's name for the job's service unit.
    pub fn unit_name(self) -> String {
        format!("{}.service", self.label)
    }

    /// `launchd` or `systemd`.
    pub fn word(self) -> &'static str {
        match self.os {
            Os::Mac => "launchd",
            Os::Linux => "systemd",
        }
    }

    /// The file that defines the server's job, relative to the home folder.
    pub fn job_file(self) -> String {
        match self.os {
            Os::Mac => format!("Library/LaunchAgents/{LABEL}.plist"),
            Os::Linux => format!(".config/systemd/user/{}", self.unit_name()),
        }
    }

    /// The file the server writes its errors to, relative to the home folder.
    pub fn log_file(self) -> &'static str {
        match self.os {
            Os::Mac => "Library/Logs/sccache-server.log",
            Os::Linux => ".cache/sccache-server.log",
        }
    }

    /// What the job's file holds for the server at <sccache>, in <home>,
    /// whose scratch files go to <tmp>, a folder of the build volume. With
    /// <shared>, the URL of the shared cache's WebDAV server
    /// (shared_cache.rs), the server uses it as the second level of its
    /// cache; a Linux host has none.
    pub fn job_text(self, sccache: &Path, home: &Path, tmp: &Path, shared: Option<&str>) -> String {
        let log = home.join(self.log_file());
        match self.os {
            Os::Mac => plist(&Server::Main { shared }, sccache, &log, tmp),
            Os::Linux => unit(sccache, &log, tmp),
        }
    }

    /// What the job file of the second server holds (macOS only: a Linux host
    /// has no shared cache): the same server as the main one, listening on
    /// `LOCAL_PORT` with the disk cache as its only level, so it compiles the
    /// same whether or not the shared cache answers.
    pub fn local_job_text(sccache: &Path, home: &Path, tmp: &Path) -> String {
        plist(&Server::Local, sccache, &home.join(LOCAL_LOG_FILE), tmp)
    }

    /// What the manager says about the server's job, or None when it has
    /// not loaded the job. <uid> is the user's, and <system> runs the
    /// manager's program.
    pub fn read_job(self, system: &System, uid: u32) -> Result<Option<Job>> {
        match self.os {
            Os::Mac => crate::sccache::read_job(system, &format!("gui/{uid}/{}", self.label)),
            Os::Linux => {
                let output = system
                    .command(Program::Systemctl)?
                    .args(["--user", "show", &self.unit_name()])
                    .args(SYSTEMD_PROPERTIES.iter().flat_map(|name| ["-p", name]))
                    .stderr(Stdio::null())
                    .output()
                    .context(|| "running systemctl".to_string())?;
                if !output.status.success() {
                    fail!(
                        "systemctl --user show {} failed ({})",
                        self.unit_name(),
                        output.status
                    );
                }
                parse_systemd_job(&String::from_utf8_lossy(&output.stdout))
            }
        }
    }

    /// Stops the server's job, which the manager has loaded, and returns once
    /// the manager no longer lists it: launchd's `bootstrap` of the same job
    /// right after a `bootout` fails with an input/output error.
    pub fn stop(self, system: &System, uid: u32) -> Result<()> {
        self.stop_job(system, uid)?;
        let start = std::time::Instant::now();
        while self.os == Os::Mac && self.read_job(system, uid)?.is_some() {
            if start.elapsed() > std::time::Duration::from_secs(10) {
                fail!(
                    "{} still lists {} 10 seconds after builds stopped it",
                    self.word(),
                    self.label
                );
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        Ok(())
    }

    fn stop_job(self, system: &System, uid: u32) -> Result<()> {
        match self.os {
            // Another install may stop the job between the caller's read of
            // it and this bootout, which then fails with "No such process":
            // the job is stopped, as this call meant, so only a job that is
            // still loaded makes it fail.
            Os::Mac => run(
                system,
                Program::Launchctl,
                &["bootout", &format!("gui/{uid}/{}", self.label)],
            )
            .or_else(|failure| match self.read_job(system, uid)? {
                None => Ok(()),
                Some(_) => Err(failure),
            }),
            Os::Linux => run(
                system,
                Program::Systemctl,
                &["--user", "stop", &self.unit_name()],
            ),
        }
    }

    /// Loads the job from its file and starts it.
    pub fn start(self, system: &System, uid: u32, job_file: &Path) -> Result<()> {
        match self.os {
            Os::Mac => run(
                system,
                Program::Launchctl,
                &[
                    "bootstrap",
                    &format!("gui/{uid}"),
                    &job_file.to_string_lossy(),
                ],
            ),
            Os::Linux => {
                run(system, Program::Systemctl, &["--user", "daemon-reload"])?;
                run(
                    system,
                    Program::Systemctl,
                    &["--user", "enable", &self.unit_name()],
                )?;
                run(
                    system,
                    Program::Systemctl,
                    &["--user", "restart", &self.unit_name()],
                )
            }
        }
    }

    /// Whether the manager keeps a code requirement for the job's program,
    /// which goes stale when `builds install` replaces the program, so that
    /// the job fails to start (launchd's "Unable to get updated LWCR", exit
    /// code 78) until the manager loads it again. Every install loads such
    /// a job again, whatever else it changed.
    pub fn keeps_program_requirement(self) -> bool {
        self.os == Os::Mac
    }

    /// A shell script, for a host of this manager's OS, that prints `job=none`
    /// when the manager has not loaded the server's job, else `job=loaded`
    /// and then what the manager says about it, which `parse_job` reads.
    pub fn job_script(self) -> String {
        match self.os {
            Os::Mac => format!(
                r#"if job=$(launchctl print "gui/$(id -u)/{LABEL}" 2>/dev/null); then echo job=loaded; printf '%s\n' "$job"; else echo job=none; fi"#
            ),
            Os::Linux => format!(
                r#"if job=$(systemctl --user show {unit} {properties} 2>&1); then case "$job" in *LoadState=not-found*) echo job=none;; *) echo job=loaded; printf '%s\n' "$job";; esac; else echo job=unread; printf '%s\n' "$job" | tr '\n' ' '; echo; fi"#,
                unit = self.unit_name(),
                properties = SYSTEMD_PROPERTIES
                    .iter()
                    .map(|name| format!("-p {name}"))
                    .collect::<Vec<_>>()
                    .join(" ")
            ),
        }
    }

    /// Reads what `job_script` printed after `job=loaded`.
    pub fn parse_job(self, text: &str) -> Result<Job> {
        match self.os {
            Os::Mac => crate::sccache::parse_job(text),
            Os::Linux => match parse_systemd_job(text)? {
                Some(job) => Ok(job),
                None => fail!("systemd has not loaded {}: {text:?}", self.unit_name()),
            },
        }
    }
}

/// The properties of the server's unit that builds reads from `systemctl
/// show`.
pub const SYSTEMD_PROPERTIES: [&str; 4] = ["LoadState", "SubState", "MainPID", "ExecMainStatus"];

/// Reads what `systemctl --user show -p ...` printed for the server's unit:
/// None when systemd has no such unit, else its sub-state (`running` while
/// the server runs), its main process and the status that process last
/// exited with.
pub fn parse_systemd_job(text: &str) -> Result<Option<Job>> {
    let field = |key: &str| crate::host::answer_value(text, key);
    let Some(load) = field("LoadState") else {
        fail!("systemctl show printed no LoadState for the unit: {text:?}");
    };
    if load == "not-found" {
        return Ok(None);
    }
    let Some(state) = field("SubState") else {
        fail!("systemctl show printed no SubState for the unit: {text:?}");
    };
    let pid = match field("MainPID") {
        None | Some("0") => None,
        Some(pid) => match pid.parse() {
            Ok(pid) => Some(pid),
            Err(_) => fail!("systemctl show printed a MainPID that is not a number: {pid:?}"),
        },
    };
    Ok(Some(Job {
        state: state.to_string(),
        pid,
        last_exit: field("ExecMainStatus").map(str::to_string),
    }))
}

/// Runs <system>'s <program> <args>, and fails with what it said when it
/// fails.
pub(crate) fn run(system: &System, program: Program, args: &[&str]) -> Result<()> {
    let name = program.name();
    let output = system
        .command(program)?
        .args(args)
        .output()
        .context(|| format!("running {name}"))?;
    if !output.status.success() {
        fail!(
            "{name} {} failed ({}): {}",
            args.join(" "),
            output.status,
            String::from_utf8_lossy(&[output.stdout, output.stderr].concat()).trim()
        );
    }
    Ok(())
}

/// The file the second server writes its errors to, relative to the home
/// folder.
pub const LOCAL_LOG_FILE: &str = "Library/Logs/sccache-server-local.log";

/// Which of a Mac's two sccache servers a job runs.
enum Server<'a> {
    /// The server on sccache's default port, whose chain has the shared
    /// cache's WebDAV server as its second level when <shared> is its URL.
    Main { shared: Option<&'a str> },
    /// The server on `LOCAL_PORT`, whose only level is the disk cache.
    Local,
}

/// launchd's job for the server at <sccache>, writing its errors to <log> and
/// its scratch files to <tmp>.
fn plist(server: &Server, sccache: &Path, log: &Path, tmp: &Path) -> String {
    // With a shared cache, the server keeps its own disk cache as the first
    // level and reads and writes the WebDAV server as the second. A read
    // that the shared cache does not answer ends after
    // `SHARED_READ_SECONDS`, and the server starts without asking the shared
    // cache first, so a server whose shared cache is down still compiles and
    // caches on its disk. The second server never asks the shared cache, and
    // a run uses it while the shared cache does not answer
    // (shared_cache.rs `answers`). Both read and write one disk folder: a
    // file one wrote is a hit for the other, and each counts only the files
    // it knows against the cap, so together they may keep up to twice the
    // cap.
    let (label, port, shared) = match server {
        Server::Main { shared } => (
            LABEL,
            String::new(),
            shared
                .map(|endpoint| {
                    format!(
                        "\n    <key>SCCACHE_MULTILEVEL_CHAIN</key>\n    <string>disk,webdav</string>\n    <key>SCCACHE_WEBDAV_ENDPOINT</key>\n    <string>{endpoint}</string>\n    <key>SCCACHE_CACHE_READ_TIMEOUT_SECS</key>\n    <string>{SHARED_READ_SECONDS}</string>\n    <key>SCCACHE_SKIP_CACHE_CHECK</key>\n    <string>1</string>"
                    )
                })
                .unwrap_or_default(),
        ),
        Server::Local => (
            LOCAL_LABEL,
            format!(
                "\n    <key>SCCACHE_SERVER_PORT</key>\n    <string>{}</string>",
                crate::sccache::LOCAL_PORT
            ),
            String::new(),
        ),
    };
    // One server on sccache's default TCP port, started with a TMPDIR of its
    // own on the build volume, where fseventsd keeps no history of its
    // writes: a server inherits the TMPDIR of whichever client starts it, and
    // a run's TMPDIR, deleted when the run ends, fails every compile after.
    // The job makes the folder first and fails when it cannot, as when the
    // volume is not mounted yet at login; KeepAlive starts it again. launchd
    // starts it at login, restarts it if it exits, and it never idles out, so
    // no client has a reason to start one of its own. SCCACHE_START_SERVER=1
    // makes this process the server and SCCACHE_NO_DAEMON=1 keeps it from
    // forking, so it is the process launchd watches. launchd starts a job at
    // 256 open files; the server holds every source file it hashes open, and
    // a crate like aws-sdk-s3 runs out at that, so the job raises its own
    // limit.
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<!-- Written by builds install. -->
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>{label}</string>
  <key>ProgramArguments</key>
  <array>
    <string>/bin/sh</string>
    <string>-c</string>
    <string>mkdir -p "{tmp}" &amp;&amp; TMPDIR="{tmp}" exec "{sccache}"</string>
  </array>
  <key>EnvironmentVariables</key>
  <dict>
    <key>SCCACHE_START_SERVER</key>
    <string>1</string>
    <key>SCCACHE_NO_DAEMON</key>
    <string>1</string>
    <key>SCCACHE_IDLE_TIMEOUT</key>
    <string>0</string>
    <key>SCCACHE_ERROR_LOG</key>
    <string>{log}</string>{port}{shared}
  </dict>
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
        sccache = sccache.display(),
        log = log.display(),
        tmp = tmp.display(),
    )
}

/// systemd's unit for the server at <sccache>, writing its errors to <log>
/// and its scratch files to <tmp>: the same server as launchd's job
/// (`plist`).
fn unit(sccache: &Path, log: &Path, tmp: &Path) -> String {
    format!(
        "# Written by builds install.\n[Unit]\nDescription=The sccache server every build on this host uses\n\n[Service]\nExecStartPre=/bin/mkdir -p {tmp}\nExecStart={sccache}\nEnvironment=TMPDIR={tmp}\nEnvironment=SCCACHE_START_SERVER=1\nEnvironment=SCCACHE_NO_DAEMON=1\nEnvironment=SCCACHE_IDLE_TIMEOUT=0\nEnvironment=SCCACHE_ERROR_LOG={log}\nLimitNOFILE=65536\nRestart=always\n\n[Install]\nWantedBy=default.target\n",
        sccache = sccache.display(),
        log = log.display(),
        tmp = tmp.display()
    )
}

/// The job file in <home> on this machine.
pub fn job_path(home: &Path) -> PathBuf {
    home.join(Manager::here().job_file())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    /// launchd keeps a code requirement for each job's program, and systemd
    /// keeps none.
    #[test]
    fn only_launchd_keeps_a_requirement_for_the_jobs_program() {
        assert!(Manager::sccache(Os::Mac).keeps_program_requirement());
        assert!(!Manager::sccache(Os::Linux).keeps_program_requirement());
    }

    /// The second server's job lists no shared cache and its own port, and
    /// the main server's job, with a shared cache, ends a read that the
    /// shared cache does not answer after a second and skips the check of it
    /// at start.
    #[test]
    fn the_second_server_never_asks_the_shared_cache_and_the_main_one_gives_up_on_it() {
        let local = Manager::local_job_text(
            Path::new("/bin/sccache"),
            Path::new("/h"),
            Path::new("/v/.sccache-tmp"),
        );
        assert!(local.contains("<string>local.sccache-server-local</string>"));
        assert!(local.contains("<key>SCCACHE_SERVER_PORT</key>\n    <string>4228</string>"));
        assert!(local.contains("/h/Library/Logs/sccache-server-local.log"));
        assert!(!local.contains("WEBDAV") && !local.contains("MULTILEVEL"));
        let main = Manager::sccache(Os::Mac).job_text(
            Path::new("/bin/sccache"),
            Path::new("/h"),
            Path::new("/v/.sccache-tmp"),
            Some("http://10.77.0.2:4227"),
        );
        assert!(main.contains("<string>local.sccache-server</string>"));
        assert!(!main.contains("SCCACHE_SERVER_PORT"));
        assert!(
            main.contains("<key>SCCACHE_CACHE_READ_TIMEOUT_SECS</key>\n    <string>1</string>")
        );
        assert!(main.contains("<key>SCCACHE_SKIP_CACHE_CHECK</key>\n    <string>1</string>"));
    }

    /// A Mac told of the shared cache runs its server with the shared
    /// cache's WebDAV server as the second level of its cache.
    #[test]
    fn the_launchd_job_names_the_shared_cache_only_when_given_one() {
        let job = |shared| {
            Manager::sccache(Os::Mac).job_text(
                Path::new("/bin/sccache"),
                Path::new("/h"),
                Path::new("/v/.sccache-tmp"),
                shared,
            )
        };
        assert!(!job(None).contains("SCCACHE_WEBDAV_ENDPOINT"));
        let text = job(Some("http://10.77.0.2:4227"));
        assert!(
            text.contains("<key>SCCACHE_MULTILEVEL_CHAIN</key>\n    <string>disk,webdav</string>")
        );
        assert!(text.contains(
            "<key>SCCACHE_WEBDAV_ENDPOINT</key>\n    <string>http://10.77.0.2:4227</string>"
        ));
    }

    /// The launchd job runs the server with TMPDIR on the build volume: the
    /// shell command it names makes the folder and starts the server there.
    #[test]
    fn the_launchd_job_starts_the_server_with_a_tmpdir_on_the_build_volume() {
        let dir = crate::testing::test_dir("sccache-job");
        std::fs::create_dir_all(&dir).unwrap();
        let (volume, tmp) = (dir.join("volume"), dir.join("volume/.sccache-tmp"));
        std::fs::create_dir_all(&volume).unwrap();
        let record = dir.join("record");
        let server = dir.join("sccache");
        std::fs::write(
            &server,
            format!("#!/bin/sh\necho \"$TMPDIR\" > {}\n", record.display()),
        )
        .unwrap();
        std::fs::set_permissions(&server, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        let text = Manager::sccache(Os::Mac).job_text(&server, &dir, &tmp, None);
        let (_, after) = text.split_once("<string>-c</string>").unwrap();
        let command = after
            .split_once("<string>")
            .and_then(|(_, rest)| rest.split_once("</string>"))
            .unwrap()
            .0
            .replace("&amp;", "&");
        let ran = Command::new("/bin/sh")
            .args(["-c", &command])
            .env("TMPDIR", "/private/tmp")
            .status()
            .unwrap();
        assert!(ran.success());
        assert_eq!(
            std::fs::read_to_string(&record).unwrap().trim(),
            tmp.display().to_string()
        );
        assert!(tmp.is_dir());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The systemd unit gives the server the same folder.
    #[test]
    fn the_systemd_unit_gives_the_server_a_tmpdir_on_the_build_volume() {
        let text = Manager::sccache(Os::Linux).job_text(
            Path::new("/usr/bin/sccache"),
            Path::new("/home/u"),
            Path::new("/home/u/builds-root/.sccache-tmp"),
            None,
        );
        assert!(text.contains("Environment=TMPDIR=/home/u/builds-root/.sccache-tmp\n"));
        assert!(text.contains("ExecStartPre=/bin/mkdir -p /home/u/builds-root/.sccache-tmp\n"));
    }

    /// What `systemctl --user show` prints for the unit while it runs, after
    /// its server exited, and when systemd has no such unit.
    #[test]
    fn reads_what_systemd_says_about_the_servers_unit() {
        let running = parse_systemd_job(
            "LoadState=loaded\nSubState=running\nMainPID=812\nExecMainStatus=0\n",
        )
        .unwrap()
        .unwrap();
        assert_eq!(running.running_pid(), Some(812));
        let restarting = parse_systemd_job(
            "LoadState=loaded\nSubState=auto-restart\nMainPID=0\nExecMainStatus=2\n",
        )
        .unwrap()
        .unwrap();
        assert_eq!(restarting.running_pid(), None);
        assert_eq!(
            restarting.text(),
            "state = auto-restart, last exit code = 2"
        );
        assert_eq!(
            parse_systemd_job("LoadState=not-found\nSubState=dead\nMainPID=0\n").unwrap(),
            None
        );
        assert!(parse_systemd_job("SubState=running\n").is_err());
        assert!(parse_systemd_job("LoadState=loaded\nSubState=running\nMainPID=x\n").is_err());
    }
}
