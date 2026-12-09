//! `builds lock` on a scratch repo and build volume, with `sleep` standing in
//! for a build: a waiting command does not start while any process of the
//! holder's build lives, whether the holder is killed outright or asked to
//! stop.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

mod common;
mod spawned;
use spawned::{Spawned, wait_for_free_lanes};

mod test_dir;
use test_dir::test_dir;

const PATIENCE: Duration = Duration::from_secs(30);

/// A repo `demo` with origin/main, its app checkout mac-1, and side-2,
/// claimed three hours ago, where agent B made one commit three hours ago and
/// none since. The demo has a build volume of its own.
struct Demo {
    dir: PathBuf,
    side: PathBuf,
    app: PathBuf,
    started: Vec<Spawned>,
}

fn git(top: &Path, args: &[&str], date: Option<&str>) -> String {
    let mut command = Command::new("git");
    command.arg("-C").arg(top).args(args);
    if let Some(date) = date {
        command
            .env("GIT_AUTHOR_DATE", date)
            .env("GIT_COMMITTER_DATE", date);
    }
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_string()
}

impl Demo {
    fn new(name: &str) -> Demo {
        let dir = test_dir(&format!("bl-{name}"));
        let main = dir.join("demo");
        let app = dir.join("demo-worktrees/mac-1");
        let side = dir.join("demo-worktrees/side-2");
        let three_hours_ago = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
            - 3 * 3600;
        let old = format!("{three_hours_ago} +0000");
        // Health counts every `builds app-build <repo> <branch>` process on
        // the machine as a build of the worktree on that branch, so this
        // branch is named for this run: another test's or agent's
        // `app-build demo work` must not make side-2 look busy.
        let branch = format!("bl-{name}-{}", std::process::id());
        std::fs::create_dir_all(&main).unwrap();
        git(&main, &["init", "-q", "-b", "main"], None);
        git(&main, &["config", "user.email", "test@example.com"], None);
        git(&main, &["config", "user.name", "test"], None);
        std::fs::write(main.join(".build-dirs"), "target 1G\n").unwrap();
        std::fs::write(main.join(".gitignore"), "target\n").unwrap();
        git(&main, &["add", ".build-dirs", ".gitignore"], None);
        git(&main, &["commit", "-q", "-m", "Start"], Some(&old));
        let origin = dir.join("origin.git");
        let made = Command::new("git")
            .args(["init", "-q", "--bare"])
            .arg(&origin)
            .output()
            .unwrap();
        assert!(made.status.success());
        git(
            &main,
            &["remote", "add", "origin", origin.to_str().unwrap()],
            None,
        );
        git(&main, &["push", "-q", "origin", "main"], None);
        git(
            &main,
            &["worktree", "add", "-q", "--detach", app.to_str().unwrap()],
            None,
        );
        git(
            &main,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                &branch,
                side.to_str().unwrap(),
                "origin/main",
            ],
            None,
        );
        std::fs::write(side.join("file"), "change\n").unwrap();
        git(&side, &["add", "file"], None);
        git(&side, &["commit", "-q", "-m", "Work"], Some(&old));
        for (name, top) in [("main", &main), ("mac-1", &app), ("side-2", &side)] {
            let root = dir.join("volume/demo").join(name);
            std::fs::create_dir_all(&root).unwrap();
            std::fs::write(root.join(".checkout"), format!("{}\n", top.display())).unwrap();
        }
        let demo = Demo {
            dir,
            side,
            app,
            started: Vec::new(),
        };
        let app = demo.app.to_str().unwrap().to_string();
        let side = demo.side.to_str().unwrap().to_string();
        assert!(demo.run(&["app-checkout", "mac", &app]).status.success());
        assert!(
            demo.run(&["claim", &side, "agent B"]).status.success(),
            "claim"
        );
        demo.date_claim(three_hours_ago);
        demo
    }

    /// Moves side-2's claim's start to <epoch>, as if `builds claim` had run
    /// then: the claim file is `<who>\t<YYYY-MM-DD HH:MM>`, in local time, and
    /// its last write, which health counts as the claim's last change, is
    /// <epoch> too.
    fn date_claim(&self, epoch: u64) {
        let file = PathBuf::from(git(&self.side, &["rev-parse", "--absolute-git-dir"], None))
            .join("builds-claim");
        let date = Command::new("date")
            .args(["-r", &epoch.to_string(), "+%Y-%m-%d %H:%M"])
            .output()
            .unwrap();
        assert!(date.status.success());
        let date = String::from_utf8(date.stdout).unwrap();
        let claim = std::fs::read_to_string(&file).unwrap();
        let (who, _) = claim.split_once('\t').unwrap();
        std::fs::write(&file, format!("{who}\t{}\n", date.trim())).unwrap();
        std::fs::File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH + Duration::from_secs(epoch))
            .unwrap();
    }

    /// Returns a `builds` command that uses the demo's volume, lists and
    /// hosts, and its stand-in system.
    fn builds(&self) -> Command {
        let mut command = common::builds(&self.dir);
        command.env("BUILDS_LISTS", self.dir.join("lists"));
        command
    }

    fn run(&self, args: &[&str]) -> std::process::Output {
        self.builds().args(args).output().unwrap()
    }

    /// Starts `builds lock demo --lane mac <script>` in <cwd>, <script> run
    /// by sh with the arguments <args> after its name.
    fn lock(&mut self, cwd: &Path, script: &str, args: &[String]) -> i32 {
        let child = Spawned::start(
            self.builds()
                .current_dir(cwd)
                .args(["lock", "demo", "--lane", "mac", "sh", "-c", script, "sh"])
                .args(args)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null()),
        );
        let pid = child.id() as i32;
        self.started.push(child);
        pid
    }

    /// Starts a `builds lock demo --lane mac` that records in <out> whether
    /// <flag> existed when it started: `during` or `after`.
    fn waiter(&mut self, flag: &Path, out: &Path) -> Spawned {
        Spawned::start(
            self.builds()
                .args([
                    "lock",
                    "demo",
                    "--lane",
                    "mac",
                    "sh",
                    "-c",
                    r#"if [ -f "$1" ]; then echo after; else echo during; fi > "$2""#,
                    "sh",
                ])
                .arg(flag)
                .arg(out)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null()),
        )
    }
}

impl Drop for Demo {
    fn drop(&mut self) {
        self.started.clear();
        wait_for_free_lanes(&self.dir.join("volume/demo"));
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !done() {
        assert!(Instant::now() < deadline, "never saw {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn path(path: &Path) -> String {
    path.to_str().unwrap().to_string()
}

fn kill(pid: i32, signal: i32) {
    unsafe { libc::kill(pid, signal) };
}

fn wait_for(child: &mut Child) -> std::process::ExitStatus {
    child.wait().unwrap()
}

#[test]
fn a_repo_without_an_app_checkout_has_no_app_lock_to_take() {
    let demo = Demo::new("noapp");
    let output = demo.run(&["lock", "other", "--lane", "mac", "true"]);
    assert!(!output.status.success());
}

/// The holder killed outright (SIGKILL: nothing is passed on). Its build keeps
/// running and keeps the lock until it ends.
#[test]
fn a_killed_holders_build_keeps_the_lock_until_it_ends() {
    let mut demo = Demo::new("kill");
    let dir = demo.dir.clone();
    let holder = demo.lock(
        &dir,
        r#"touch "$1/started"; sleep 3; touch "$1/build.done""#,
        &[path(&dir)],
    );
    until("the build to start", || dir.join("started").exists());
    let mut waiter = demo.waiter(&dir.join("build.done"), &dir.join("waiter"));
    kill(holder, libc::SIGKILL);
    let index = demo
        .started
        .iter()
        .position(|child| child.id() as i32 == holder)
        .unwrap();
    let _ = wait_for(&mut demo.started[index]);
    assert!(wait_for(&mut waiter).success());
    assert_eq!(
        std::fs::read_to_string(dir.join("waiter")).unwrap(),
        "after\n",
        "the waiter started while the killed holder's build still ran"
    );
}

/// The holder asked to stop (SIGTERM). It passes the signal on to its build's
/// whole process group, the background sleep included, and the waiter starts
/// once all of it has exited, well before the sleep would have ended.
#[test]
fn a_stopped_holder_stops_its_whole_build_before_the_waiter_starts() {
    let mut demo = Demo::new("term");
    let dir = demo.dir.clone();
    let holder = demo.lock(
        &dir,
        r#"trap 'touch "$1/build.stopped"; exit 1' TERM; sleep 60 & touch "$1/started"; wait"#,
        &[path(&dir)],
    );
    until("the build to start", || dir.join("started").exists());
    let mut waiter = demo.waiter(&dir.join("build.stopped"), &dir.join("waiter"));
    let begun = Instant::now();
    kill(holder, libc::SIGTERM);
    let index = demo
        .started
        .iter()
        .position(|child| child.id() as i32 == holder)
        .unwrap();
    let status = wait_for(&mut demo.started[index]);
    assert!(wait_for(&mut waiter).success());
    assert_eq!(
        std::fs::read_to_string(dir.join("waiter")).unwrap(),
        "after\n",
        "the waiter started before the stopped build had exited"
    );
    assert!(
        !status.success(),
        "the holder exited 0 for a build that was stopped"
    );
    assert!(
        begun.elapsed() < Duration::from_secs(30),
        "the build's background sleep was not stopped"
    );
}
