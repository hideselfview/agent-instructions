use super::*;

const ME: u32 = 501;
const ROOT: i32 = 100;
const SINCE: i64 = 1_000;
const GB: u64 = 1 << 30;

/// A host whose processes a test sets look by look.
#[derive(Default)]
struct Host {
    list: Vec<Process>,
    usage: HashMap<i32, Usage>,
    args: HashMap<i32, Vec<String>>,
    environment: HashMap<i32, Vec<OsString>>,
    /// The running processes whose arguments do not read.
    unreadable: HashSet<i32>,
}

impl Host {
    /// Adds process <pid> under <ppid>, named <name>, started at <started>,
    /// with <cpu> seconds of its own and <footprint> bytes.
    fn run(&mut self, pid: i32, ppid: i32, name: &str, started: i64, cpu: f64, footprint: u64) {
        self.list.retain(|process| process.pid != pid);
        self.list.push(Process {
            pid,
            ppid,
            uid: ME,
            name: name.to_string(),
            started,
        });
        self.usage.insert(
            pid,
            Usage {
                own_cpu: cpu,
                children_cpu: 0.0,
                footprint,
            },
        );
    }

    fn reaped(&mut self, pid: i32, children_cpu: f64) {
        self.usage.get_mut(&pid).unwrap().children_cpu = children_cpu;
    }

    fn end(&mut self, pid: i32) {
        self.list.retain(|process| process.pid != pid);
        self.usage.remove(&pid);
    }

    fn with_args(&mut self, pid: i32, args: &[&str]) {
        self.args
            .insert(pid, args.iter().map(|arg| arg.to_string()).collect());
    }

    fn with_environment(&mut self, pid: i32, entries: &[&str]) {
        self.environment
            .insert(pid, entries.iter().map(OsString::from).collect());
    }
}

impl Reader for Host {
    fn processes(&self) -> Result<Processes> {
        Ok(Processes::of(self.list.clone()))
    }

    fn usage(&self, pid: i32) -> Option<Usage> {
        self.usage.get(&pid).copied()
    }

    fn args(&self, pid: i32) -> std::result::Result<Option<Vec<String>>, String> {
        if self.unreadable.contains(&pid) {
            return Err(format!("process {pid} still runs"));
        }
        Ok(self
            .list
            .iter()
            .any(|process| process.pid == pid)
            .then(|| self.args.get(&pid).cloned().unwrap_or_default()))
    }

    fn environment(&self, pid: i32) -> Option<Vec<OsString>> {
        self.environment.get(&pid).cloned()
    }
}

fn watch(simulator: Option<&str>, gradle: bool) -> Watch {
    Watch {
        root: ROOT,
        step: StepId {
            uid: ME,
            reservation: "r7".to_string(),
            checkout: vec![PathBuf::from("/w/side-1")],
        },
        simulator: simulator.map(str::to_string),
        gradle,
        since: SINCE,
    }
}

/// A host with only the hold.
fn hold() -> Host {
    let mut host = Host::default();
    host.run(ROOT, 50, "builds", SINCE, 0.2, GB);
    host
}

/// The step's tree counts whole, a process that ends passes its time to the
/// parent that waits for it, and the hold's own CPU time and memory count in
/// neither figure. Each mark ends an interval with the CPU time used since
/// the mark before it.
#[test]
fn the_step_tree_counts_once_as_its_processes_end() {
    let mut host = hold();
    host.run(101, ROOT, "xcodebuild", SINCE, 1.0, 2 * GB);
    host.run(102, 101, "clang", SINCE + 1, 0.5, GB);
    let mut meter = Meter::new(watch(None, false));
    meter.look(&host).unwrap();
    assert_eq!(meter.measured(None).cpu_ms, 1500);
    meter.mark(5_000);
    host.end(102);
    host.run(101, ROOT, "xcodebuild", SINCE, 2.0, 2 * GB);
    host.reaped(101, 0.8);
    meter.look(&host).unwrap();
    assert_eq!(meter.measured(None).cpu_ms, 2800);
    host.end(101);
    host.reaped(ROOT, 3.0);
    meter.look(&host).unwrap();
    meter.mark(7_200);
    assert_eq!(
        meter.measured(None),
        Measured {
            cpu_ms: 3000,
            cpu: vec![
                CpuSample {
                    at_ms: 5_000,
                    cpu_ms: 1500
                },
                CpuSample {
                    at_ms: 7_200,
                    cpu_ms: 1500
                },
            ],
            peak_bytes: 3 * GB,
            simulator: None,
            gradle: None,
            tokens: None,
        }
    );
}

/// A process that ends between two looks together with the parent that
/// waited for it passes its time to that parent, which passes it on to the
/// process that waited for the parent: it counts once, as cargo and the last
/// compiler it waits for do at the end of a run.
#[test]
fn a_process_that_ends_with_its_parent_counts_once() {
    let mut host = hold();
    host.run(101, ROOT, "cargo", SINCE, 1.0, GB);
    host.run(102, 101, "rustc", SINCE + 1, 20.0, GB);
    let mut meter = Meter::new(watch(None, false));
    meter.look(&host).unwrap();
    assert_eq!(meter.measured(None).cpu_ms, 21_000);
    host.end(102);
    host.end(101);
    host.reaped(ROOT, 21.5);
    meter.look(&host).unwrap();
    assert_eq!(meter.measured(None).cpu_ms, 21_500);
}

/// A process whose parent ends while it runs on under launchd, outside the
/// counted processes, keeps the time the last look read: no parent waits
/// for it.
#[test]
fn a_process_left_running_by_its_parent_keeps_its_time() {
    let mut host = hold();
    host.run(101, ROOT, "sh", SINCE, 1.0, GB);
    host.run(102, 101, "daemon", SINCE + 1, 5.0, GB);
    let mut meter = Meter::new(watch(None, false));
    meter.look(&host).unwrap();
    host.end(101);
    host.reaped(ROOT, 1.0);
    host.run(102, 1, "daemon", SINCE + 1, 6.0, GB);
    meter.look(&host).unwrap();
    assert_eq!(meter.measured(None).cpu_ms, 6_000);
}

/// The step's simulator device counts from the first look, with its memory
/// then as its idle size; another device, and a process that launchd
/// started for no step, count in nothing.
#[test]
fn a_leased_device_counts_from_the_first_look_and_another_not_at_all() {
    let mut host = hold();
    host.run(200, 1, "launchd_sim", SINCE - 600, 30.0, GB / 2);
    host.with_args(
        200,
        &["launchd_sim", "/Devices/AAA/data/launchd_bootstrap.plist"],
    );
    host.run(201, 200, "SpringBoard", SINCE - 600, 10.0, 4 * GB);
    host.run(300, 1, "launchd_sim", SINCE - 600, 50.0, GB);
    host.with_args(
        300,
        &["launchd_sim", "/Devices/BBB/data/launchd_bootstrap.plist"],
    );
    host.run(400, 1, "Safari", SINCE - 60, 5.0, GB);
    host.with_args(400, &["/Applications/Safari.app/Contents/MacOS/Safari"]);
    let mut meter = Meter::new(watch(Some("AAA"), false));
    meter.look(&host).unwrap();
    host.run(201, 200, "SpringBoard", SINCE - 600, 12.0, 5 * GB);
    host.run(202, 200, "bae", SINCE + 5, 3.0, GB);
    host.run(300, 1, "launchd_sim", SINCE - 600, 80.0, 9 * GB);
    host.run(400, 1, "Safari", SINCE - 60, 9.0, 9 * GB);
    meter.look(&host).unwrap();
    assert_eq!(
        meter.measured(None),
        Measured {
            cpu_ms: 5000,
            cpu: Vec::new(),
            peak_bytes: GB / 2 + 6 * GB,
            simulator: Some(WarmMemory {
                idle_bytes: Some(GB / 2 + 4 * GB),
                peak_bytes: GB / 2 + 6 * GB,
            }),
            gradle: None,
            tokens: None,
        }
    );
}

/// A process launchd started for the step counts: one that runs a program
/// from the checkout, such as a Mac app under test, and one whose environment
/// carries the step's reservation. When it ends under launchd, its time at
/// the last look stays counted.
#[test]
fn processes_launchd_started_for_the_step_count_and_keep_their_time() {
    let mut host = hold();
    host.run(500, 1, "bae", SINCE + 2, 4.0, 3 * GB);
    host.with_args(
        500,
        &["/w/side-1/bae-macos/.build/bae.app/Contents/MacOS/bae"],
    );
    host.run(501, 1, "sccache", SINCE + 2, 1.0, GB);
    host.with_args(501, &["sccache"]);
    host.with_environment(501, &["BUILDS_RESERVATION=r7"]);
    host.run(502, 1, "sccache", SINCE + 2, 7.0, GB);
    host.with_args(502, &["sccache"]);
    host.with_environment(502, &["BUILDS_RESERVATION=r8"]);
    let mut meter = Meter::new(watch(None, false));
    meter.look(&host).unwrap();
    host.end(500);
    meter.look(&host).unwrap();
    assert_eq!(
        meter.measured(None),
        Measured {
            cpu_ms: 5000,
            cpu: Vec::new(),
            peak_bytes: 4 * GB,
            simulator: None,
            gradle: None,
            tokens: None,
        }
    );
}

/// A compile that sccache's server runs for the step's sccache client
/// carries the step's reservation and counts, whatever starts the server
/// (systemd here); the server's own time and a compile it runs for another
/// job's client count in nothing, and a compile the step's client runs
/// itself counts once.
#[test]
fn a_compile_sccache_s_server_runs_for_the_step_counts() {
    let mut host = hold();
    host.run(101, ROOT, "cargo", SINCE, 0.0, GB);
    host.run(102, 101, "sccache", SINCE + 1, 0.0, GB);
    host.run(103, 102, "rustc", SINCE + 1, 3.0, GB);
    host.with_args(103, &["rustc", "--crate-name", "builds_tests"]);
    host.with_environment(103, &["BUILDS_RESERVATION=r7"]);
    host.run(600, 300, "sccache", SINCE - 100, 50.0, GB);
    host.with_args(600, &["sccache"]);
    host.run(601, 600, "rustc", SINCE + 2, 9.0, GB);
    host.with_args(601, &["rustc", "--crate-name", "builds"]);
    host.with_environment(601, &["BUILDS_RESERVATION=r7"]);
    host.run(602, 600, "rustc", SINCE + 2, 4.0, GB);
    host.with_args(602, &["rustc", "--crate-name", "coven"]);
    host.with_environment(602, &["BUILDS_RESERVATION=r8"]);
    let mut meter = Meter::new(watch(None, false));
    meter.look(&host).unwrap();
    assert_eq!(meter.measured(None).cpu_ms, 12_000);
}

/// A process launchd started whose arguments do not read while it runs
/// counts from the look that reads them, and one that never reads is the
/// reason the figures may leave it out.
#[test]
fn a_process_whose_arguments_do_not_read_counts_once_they_read() {
    let mut host = hold();
    host.run(500, 1, "bae", SINCE + 2, 4.0, 3 * GB);
    host.with_args(
        500,
        &["/w/side-1/bae-macos/.build/bae.app/Contents/MacOS/bae"],
    );
    host.run(501, 1, "bae", SINCE + 2, 1.0, GB);
    host.with_args(
        501,
        &["/w/side-1/bae-macos/.build/bae.app/Contents/MacOS/bae"],
    );
    host.unreadable.extend([500, 501]);
    let mut meter = Meter::new(watch(None, false));
    meter.look(&host).unwrap();
    assert_eq!(meter.measured(None).cpu_ms, 0);
    host.unreadable.remove(&500);
    meter.look(&host).unwrap();
    assert_eq!(meter.measured(None).cpu_ms, 4000);
    assert_eq!(meter.unread(), ["process 501 still runs"]);
}

/// A step's host after the step began: a Gradle daemon that a job of builds
/// started, which its reservation marks, and one of the person's own, which
/// carries none.
fn gradle_measured(gradle: bool) -> Measured {
    let mut host = hold();
    let mut meter = Meter::new(watch(None, gradle));
    meter.look(&host).unwrap();
    for (pid, environment) in [(600, &["BUILDS_RESERVATION=r1"][..]), (601, &[][..])] {
        host.run(pid, 1, "java", SINCE + 3, 20.0, 3 * GB);
        host.with_args(
            pid,
            &["java", "org.gradle.launcher.daemon.bootstrap.GradleDaemon"],
        );
        host.with_environment(pid, environment);
    }
    meter.look(&host).unwrap();
    meter.measured(None)
}

/// A step that uses Gradle counts the daemons of builds, never the person's,
/// and has no idle size for them when none ran as it began.
#[test]
fn a_gradle_step_counts_the_daemons_of_builds_only() {
    assert_eq!(
        gradle_measured(true),
        Measured {
            cpu_ms: 20_000,
            cpu: Vec::new(),
            peak_bytes: 3 * GB,
            simulator: None,
            gradle: Some(WarmMemory {
                idle_bytes: None,
                peak_bytes: 3 * GB,
            }),
            tokens: None,
        }
    );
}

/// A step that does not use Gradle counts no daemon.
#[test]
fn a_step_without_gradle_counts_no_daemon() {
    assert_eq!(
        gradle_measured(false),
        Measured {
            cpu_ms: 0,
            cpu: Vec::new(),
            peak_bytes: 0,
            simulator: None,
            gradle: None,
            tokens: None,
        }
    );
}

/// The figures read back from the line the hold prints, a line without the
/// marker carries none, and figures that do not read are an error that
/// quotes the line.
#[test]
fn the_figures_read_back_from_their_line() {
    let measured = Measured {
        cpu_ms: 12_345,
        cpu: vec![CpuSample {
            at_ms: 4_800,
            cpu_ms: 12_345,
        }],
        peak_bytes: 5 * GB,
        simulator: Some(WarmMemory {
            idle_bytes: Some(GB),
            peak_bytes: 2 * GB,
        }),
        gradle: None,
        tokens: Some(crate::step_tokens::TokenTime {
            held_ms: 9_000,
            taken_ms: 1_500,
        }),
    };
    assert_eq!(
        Measured::in_line(&format!("partial output{}", measured.line())),
        Some(Ok(measured))
    );
    assert_eq!(Measured::in_line("** BUILD SUCCEEDED **"), None);
    let said = Measured::in_line(&format!("{MARKER}{{"))
        .unwrap()
        .unwrap_err();
    assert!(said.contains(MARKER), "{said}");
}

/// On this host, a look finds the memory of a child of the root.
#[test]
fn a_look_here_reads_the_memory_of_the_roots_child() {
    let mut child = std::process::Command::new("sleep")
        .arg("30")
        .spawn()
        .unwrap();
    let mut meter = Meter::new(Watch {
        root: std::process::id() as i32,
        step: StepId::new("none".to_string(), &std::env::temp_dir()).unwrap(),
        simulator: None,
        gradle: false,
        since: crate::app_timing::now(),
    });
    let looked = meter.look(&Here);
    child.kill().unwrap();
    child.wait().unwrap();
    looked.unwrap();
    assert!(meter.measured(None).peak_bytes > 0);
}
