//! `builds build-app <repo> <app> [<ref>]`: builds the person's test app as
//! a job of the Mac it runs on, in that Mac's job worktree of the repo's
//! checkout (`~/dev/<repo>`), whose build folders stay as its last build left
//! them. Nothing is opened. The Mac build goes to a Mac as `builds
//! app-build` places a build (app_place.rs), except when its command is a
//! step that a `here` line names, which runs only on this Mac, and a build on
//! another Mac copies the built app back here. The Mac app is copied out to
//! `~/Applications/<repo>-test`, since the next build replaces it, in place
//! of the copy there, the running one quit first. Finder shows the time of
//! that copy as the installed app's Date Created, Date Modified and Date
//! Added. The Android build is the repo's own script, which installs the app
//! where it should go, so it runs only on this Mac. The person waits on the
//! build, so its step stands first in line for its Mac's cores.
//!
//! A stop signal (SIGTERM, SIGINT or SIGHUP) ends the command from the moment
//! it starts (group_run.rs `end_on_stop_signals`): it ends the build that
//! runs (on the other Mac too) and the wait for the running app to quit,
//! starts nothing after it, and fails, naming the signal. It then exits with
//! the status a shell gives a program that the signal ended (128 plus the
//! signal).

use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread::sleep;
use std::time::{Duration, SystemTime};

use crate::app_build::{config_at, place_of};
use crate::app_config::{CONFIG, Config, CopiedApp, Step, run_command_with};
use crate::app_job::AppJob;
use crate::app_place::Where;
use crate::app_platform::{self, Install};
use crate::app_remote::RemoteApp;
use crate::app_site::Site;
use crate::fail;
use crate::fail::{Context, Result};
use crate::finder_dates;
use crate::group_run::{self, Within};
use crate::lane::Lane;
use crate::output::note;
use crate::places::Places;
use crate::system::{Program, System};
use crate::tool::Tool;

const QUIT_CHECKS: u32 = 60;
const QUIT_CHECK_EVERY: Duration = Duration::from_millis(500);

/// The lane `build-app` builds and what it does with the built app, which
/// the lane's platform names (app_platform.rs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Target {
    lane: Lane,
    install: Install,
}

impl Target {
    /// The target of the app <word> names among the apps of <config>.
    fn parse(config: &Config, word: &str) -> Result<Target> {
        Ok(Target::of(Lane::parse_in_or_fail(&config.lanes, word)?))
    }

    fn of(lane: Lane) -> Target {
        Target {
            lane,
            install: app_platform::of(lane).install(),
        }
    }

    fn lane(self) -> Lane {
        self.lane
    }

    /// Where the build may run: the Mac build, on any Mac, since the build copies its app back here, unless its command is
    /// one a `here` line names (a step only this Mac can run, such
    /// as the signed app); the Android build installs the app on the device
    /// of the Mac it runs on.
    fn allowed(self, config: &Config) -> Result<Where> {
        match self.install {
            Install::CopiedApp => Ok(place_of(std::slice::from_ref(self.step(config)?))),
            Install::OnDevice => Ok(Where::Here),
            Install::None => fail!(
                "{} is an app on the {} platform, which has no build-app",
                self.word(),
                self.lane.platform().word()
            ),
        }
    }

    fn word(&self) -> &str {
        self.lane.word()
    }

    /// The step whose command is the lane's build, which gives the build what
    /// it uses. A build with no such step is refused.
    fn step(self, config: &Config) -> Result<&Step> {
        let build = self.build(config)?;
        match config
            .steps
            .iter()
            .find(|step| step.lane == self.lane && step.command == build)
        {
            Some(step) => Ok(step),
            None => fail!(
                "{CONFIG} has no `step {} <name> {}` line for the {} build",
                self.word(),
                build.join(" "),
                self.word()
            ),
        }
    }

    fn build(self, config: &Config) -> Result<&[String]> {
        match config.test_app_of(self.lane) {
            Some(install) => Ok(&install.build),
            None => fail!("{CONFIG} has no {} lines", self.word()),
        }
    }
}

/// The `app` and `bundle` lines of <lane>, which a build that copies its app
/// out has.
fn copied_app(config: &Config, lane: Lane) -> Result<&CopiedApp> {
    match config
        .test_app_of(lane)
        .and_then(|test| test.copied.as_ref())
    {
        Some(copied) => Ok(copied),
        None => fail!(
            "{CONFIG} has no build, app and bundle lines for {}",
            lane.word()
        ),
    }
}

/// Where the test app lives: outside the checkout, under the home folder.
fn copy_path(places: &Places, repo: &str, lane: Lane, built: &CopiedApp) -> Result<PathBuf> {
    let Some(name) = Path::new(&built.app).file_name() else {
        fail!("{CONFIG}: {} app names no file", lane.word());
    };
    Ok(places
        .home
        .join("Applications")
        .join(format!("{repo}-test"))
        .join(name))
}

fn with_new(app: &Path) -> PathBuf {
    let mut path = app.as_os_str().to_owned();
    path.push(".new");
    PathBuf::from(path)
}

/// Copies the built app beside the test app, as `<app>.new`, and returns
/// when the copy was made.
fn copy_out(built: &Path, app: &Path) -> Result<SystemTime> {
    let folder = app.parent().expect("the test app has a folder");
    std::fs::create_dir_all(folder).context(|| format!("creating {}", folder.display()))?;
    let copy = with_new(app);
    if copy.exists() {
        std::fs::remove_dir_all(&copy).context(|| format!("removing {}", copy.display()))?;
    }
    let mut command = Command::new("ditto");
    command.arg(built).arg(&copy);
    let status = command.status().context(|| "running ditto".to_string())?;
    if !status.success() {
        fail!("copying {} to {} failed", built.display(), copy.display());
    }
    Ok(SystemTime::now())
}

/// Puts the copy made at <copied> in the test app's place and dates it then.
/// ditto keeps the built bundle's dates, and an incremental build keeps the
/// bundle folder of an earlier build. The dates are set after the rename.
fn replace(app: &Path, copied: SystemTime) -> Result<()> {
    if app.exists() {
        std::fs::remove_dir_all(app).context(|| format!("removing {}", app.display()))?;
    }
    let copy = with_new(app);
    std::fs::rename(&copy, app)
        .context(|| format!("moving {} to {}", copy.display(), app.display()))?;
    finder_dates::set(app, copied)
}

fn running(system: &System, bundle: &str) -> Result<bool> {
    let output = system
        .command(Program::Osascript)?
        .arg("-e")
        .arg(format!("application id \"{bundle}\" is running"))
        .output()
        .context(|| "running osascript".to_string())?;
    if !output.status.success() {
        fail!(
            "asking whether {bundle} runs: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim() == "true")
}

/// Quits the running app, if one runs, and waits for it to go.
fn quit(system: &System, bundle: &str, app: &Path) -> Result<()> {
    if !running(system, bundle)? {
        return Ok(());
    }
    note(format!("quitting the running {bundle}"));
    let status = system
        .command(Program::Osascript)?
        .arg("-e")
        .arg(format!("tell application id \"{bundle}\" to quit"))
        .status()
        .context(|| "running osascript".to_string())?;
    if !status.success() {
        fail!(
            "asking {bundle} to quit failed; the new app is at {}",
            with_new(app).display()
        );
    }
    for _ in 0..QUIT_CHECKS {
        group_run::refuse_when_stopped(&format!(
            "waited for {bundle} to quit; the new app is at {}",
            with_new(app).display()
        ))?;
        if !running(system, bundle)? {
            return Ok(());
        }
        sleep(QUIT_CHECK_EVERY);
    }
    fail!(
        "{bundle} is still running after being asked to quit; the new app is at {}",
        with_new(app).display()
    )
}

/// What a build with no ref builds: origin's main as the fetch left it. The
/// repo's checkout's own `main` can lag behind it.
const DEFAULT_REF: &str = "origin/main";

fn parse_args(args: &crate::args::Args) -> Result<(&String, &str, &str)> {
    match args.positional() {
        [repo, app] => Ok((repo, app, DEFAULT_REF)),
        [repo, app, commit] => Ok((repo, app, commit.as_str())),
        _ => fail!("{}", crate::command::Command::BuildApp.usage_text()),
    }
}

/// Runs the command of <step>, the app's build, in <site>, with no time
/// limit: here, or on the other Mac through `builds remote step`. It
/// reserves the things of the step on the tree's Mac first, as the person's
/// own job, and runs with the reservation's variables (`BUILDS_CORES`, its
/// Mac's cores, among them), which the build passes on to its build tool
/// (xcodebuild's `-jobs`, Gradle's `--max-workers`) and to its `builds
/// cargo` runs. The step joins the token pool of the Mac it runs on
/// (token_pool.rs), whose FIFO its processes take their cores from.
fn run_build(job: &AppJob, site: &mut Site, step: &Step) -> Result<Within> {
    let reservation = job.take(crate::app_build::ask_of(step))?;
    let mut variables = reservation.variables().to_vec();
    let command = &step.command;
    let (started_ms, what) = job.pool_job(&step.name);
    job.runs(&step.name)?;
    match site {
        Site::Local(tree) => {
            let tokens = crate::token_pool_job::Tokens::of_env(
                job.pool_root(),
                &|name| std::env::var_os(name),
                started_ms,
                &what,
            )?;
            variables.extend(tokens.variables());
            run_command_with(&tree.top, command, &variables)
        }
        Site::Remote(remote) => {
            let started = reservation.niced(crate::app_build::with_variables(
                crate::token_pool_job::joined_there(started_ms, &what, None, command.clone()),
                &variables,
            ));
            remote.run_step(&started, &command[0], None, group_run::Keep::default())
        }
    }
}

/// The folder on this Mac that holds the built app of <mac>: the checkout
/// itself, or for a checkout on a host the folder the build's output was
/// copied to.
fn built_app(site: &mut Site, built: &CopiedApp) -> Result<PathBuf> {
    match site {
        Site::Local(tree) => Ok(tree.top.join(&built.app)),
        Site::Remote(remote) => {
            remote.pull_bundle(&built.app)?;
            Ok(remote.local_folder().join(&built.app))
        }
    }
}

pub fn cmd_build_app(tool: &Tool, args: &crate::args::Args) -> Result<()> {
    ended(build_app(tool, args), group_run::stop_signal())
}

/// What <result> exits with, given the stop <signal> the command got, if
/// any: 128 plus the signal when it ended the command, and 1 for every other
/// failure, whatever status the build command had. The dashboard reads a
/// status above 128 as stopped (daemon/runs.rs), so a build that crashed
/// must not exit with one.
fn ended(result: Result<()>, signal: Option<libc::c_int>) -> Result<()> {
    match (result, signal) {
        (Err(fail), Some(signal)) => {
            note(fail.text());
            Err(fail::Fail::Exit(128 + signal))
        }
        (Err(fail), None) => {
            note(fail.text());
            Err(fail::Fail::Exit(1))
        }
        (Ok(()), _) => Ok(()),
    }
}

fn build_app(tool: &Tool, args: &crate::args::Args) -> Result<()> {
    let (repo, word, commit) = parse_args(args)?;
    group_run::end_on_stop_signals();
    let places = &tool.places;
    let ssh = tool.ssh();
    let source = crate::app_remote::fetched_local_source(places, repo)?;
    let sha = crate::app_config::resolve(&source, commit)?;
    let first_config = config_at(places, repo, &sha)?;
    let platform = Target::parse(&first_config, word)?;
    let lane = platform.lane();
    // The build goes to a Mac where its step starts.
    let takes = crate::app_place::Takes {
        allowed: platform.allowed(&first_config)?,
        rule: crate::reservations::Rule::live(places)?,
        windows: crate::host_display::Windows::default(),
        need: crate::app_build::ask_of(platform.step(&first_config)?).things,
        floor_kib: tool.rules.floor_target_kib(),
    };
    let joined_at = crate::app_timing::now();
    let mut hosts = crate::app_place::Hosts::new(places, &ssh, lane, &takes);
    let mut left: Vec<String> = Vec::new();
    let placing = format!(
        "{repo}'s {} build, step {}",
        lane.word(),
        platform.step(&first_config)?.name
    );
    let (mut site, host) = loop {
        let placement = crate::token_place::new_name();
        let (name, passed_over) = hosts.pick(
            &left,
            ((&placement, joined_at * 1000, &placing), true),
            &|_| Ok(crate::token_place::Extra::default()),
            &|words| note(words),
        )?;
        for line in passed_over {
            note(format!("passed over {line}"));
        }
        let host = crate::host::named(places, &name)?;
        if host.target.is_none() {
            let site = Site::job_here(places, &ssh, (repo, &source), &sha, &tool.changed)?;
            break (site, host);
        }
        match RemoteApp::claim(places, &ssh, (repo, lane), &host, (&source, &sha))? {
            Ok(remote) => break (Site::Remote(remote), host),
            Err(said) => {
                note(format!(
                    "host {name} took no job worktree for the build: {said}"
                ));
                left.push(name);
            }
        }
    };
    let job = AppJob::new(
        places,
        &ssh,
        crate::app_job::For {
            repo,
            lane,
            host,
            name: &site.name(),
            joined_at,
            worktree: None,
            person: true,
            gradle: crate::app_build::ask_of(platform.step(&first_config)?)
                .things
                .gradle,
        },
        takes,
    )?;
    note(format!(
        "building {commit}'s {} app in {}",
        platform.word(),
        site.shown()
    ));
    let config = site.check_out(places, repo, &sha, &job)?.config;
    let ran = run_build(&job, &mut site, platform.step(&config)?);
    group_run::refuse_when_stopped(&format!("built {commit}'s {} app", platform.word()))?;
    match ran? {
        Within::Finished => {}
        Within::TimedOut => unreachable!("build-app sets no time limit"),
    }
    if platform.install != Install::CopiedApp {
        return Ok(());
    }
    let built = copied_app(&config, lane)?;
    let app = copy_path(places, repo, lane, built)?;
    let copied = copy_out(&built_app(&mut site, built)?, &app)?;
    let bundle = built.bundle.clone();
    group_run::refuse_when_stopped(&format!(
        "copied the built app to {}",
        with_new(&app).display()
    ))?;
    // The build and the copy are done: the next build can use the tree.
    drop(job);
    drop(site);
    quit(&tool.system, &bundle, &app)?;
    replace(&app, copied)?;
    note(format!("built {}", app.display()));
    Ok(())
}

#[cfg(test)]
#[path = "build_app_tests.rs"]
mod tests;
