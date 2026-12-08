use super::*;
use crate::cargo_program::Has;
use crate::host::tests::fake_ssh;
use crate::host::{Probe, Runs};
use crate::testing::{Scratch, git, repo};
use std::path::{Path, PathBuf};

/// The variables of a reservation of <cores> cores that marks no process.
fn cores(cores: u32) -> Vec<(&'static str, String)> {
    vec![(crate::reservations::VARIABLE, cores.to_string())]
}

fn args(words: &[&str]) -> Vec<String> {
    words.iter().map(|w| w.to_string()).collect()
}

/// A repo `demo` with its main checkout and one side worktree.
fn checkouts(scratch: &Scratch) -> (Checkout, Checkout) {
    let main = scratch.dir.join("demo");
    repo(&main, "target 1G\n");
    let side = scratch.dir.join("demo-worktrees/side-1");
    git(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            &side.display().to_string(),
        ],
    );
    (
        Checkout::at(&main).unwrap().unwrap(),
        Checkout::at(&side).unwrap().unwrap(),
    )
}

fn no_env(_: &str) -> Option<OsString> {
    None
}

/// <args> of a run in <dir> of <checkout> as a host runs them; panics when
/// they keep the run here.
fn leaving(args: &[String], checkout: &Checkout, dir: &Path) -> HostArgs {
    host_args(args, checkout, dir, &no_env).unwrap().unwrap()
}

#[test]
fn only_commands_that_compile_and_report_leave_this_mac() {
    let scratch = Scratch::new("place-rules");
    let (main, side) = checkouts(&scratch);
    let stays = |words: &[&str], checkout: &Checkout| {
        let tool = match words[0] {
            "nextest" => CargoTool::Nextest,
            "mutants" => CargoTool::Mutants,
            _ => CargoTool::Cargo,
        };
        may_leave(&args(words), tool, Some(checkout), &checkout.top, &no_env)
            .unwrap()
            .err()
    };
    for words in [
        &["test", "-p", "demo", "--features", "test-utils"][..],
        &["clippy", "--workspace", "--", "-D", "warnings"],
        &["check", "-p", "demo"],
        &["doc", "--workspace", "--no-deps"],
        &["nextest", "run", "-p", "demo", "-E", "test(x)"],
        &["nextest", "list", "--workspace"],
        &["mutants", "--file", "src/lib.rs", "--jobs", "2"],
        &[
            "test",
            "-p",
            "demo",
            "--",
            "--nocapture",
            "/looks/like/a/path",
        ],
    ] {
        assert_eq!(stays(words, &side), None, "{words:?}");
    }
    for (words, why) in [
        (&["build", "-p", "demo"][..], "leaves products"),
        (&["rustc", "-p", "demo", "--lib"], "leaves products"),
        (&["run", "-p", "bae-shots"], "acts on it"),
        (&["bench"], "measures it"),
        (&["install", "x"], "leaves products"),
        (&["nextest", "archive"], "leaves products"),
    ] {
        let said = stays(words, &side).unwrap_or_else(|| panic!("{words:?} went"));
        assert!(said.contains(why), "{words:?}: {said}");
    }
    assert!(
        stays(&["test"], &main).unwrap().contains("the person's"),
        "main stays"
    );
    assert!(
        may_leave(&args(&["test"]), CargoTool::Cargo, None, &side.top, &no_env)
            .unwrap()
            .unwrap_err()
            .contains("no git checkout")
    );
    let with =
        |name: &'static str| move |asked: &str| (asked == name).then(|| OsString::from("/x"));
    let leaves = |env: &dyn Fn(&str) -> Option<OsString>| {
        may_leave(
            &args(&["clippy"]),
            CargoTool::Cargo,
            Some(&side),
            &side.top,
            env,
        )
        .unwrap()
    };
    let bare = |asked: &str| (asked == "RUSTC_WRAPPER").then(|| OsString::from("sccache"));
    assert!(leaves(&bare).is_ok());
    let outside = |asked: &str| (asked == "RUSTC_WRAPPER").then(|| OsString::from("/opt/wrap.sh"));
    let said = leaves(&outside).unwrap_err();
    assert!(
        said.starts_with("RUSTC_WRAPPER names a program outside"),
        "{said}"
    );
    let inside_path = side.top.join("scripts/wrap.sh");
    let inside = |asked: &str| {
        (asked == "RUSTC_WORKSPACE_WRAPPER").then(|| inside_path.clone().into_os_string())
    };
    assert!(leaves(&inside).is_ok());
    for name in ["CARGO_TARGET_DIR", "FFMPEG_DIR"] {
        let said = leaves(&with(name)).unwrap_err();
        assert!(said.starts_with(name), "{said}");
    }
}

/// The top of `side`'s checkout.
const SIDE_TOP: &str = "/w/demo-worktrees/side-1";

/// A side worktree's checkout at <top>, made by hand: the argument checks
/// read only its paths.
fn side_at(top: &Path) -> Checkout {
    let main = top.parent().unwrap().parent().unwrap().join("demo");
    Checkout {
        top: top.to_path_buf(),
        git_dir: main.join(".git"),
        main,
    }
}

fn side() -> Checkout {
    side_at(Path::new(SIDE_TOP))
}

/// Why `cargo <words>` run in the top of `side` stays here; None when a host
/// may run it.
fn why_stays(words: &[&str]) -> Option<String> {
    let checkout = side();
    may_leave(
        &args(words),
        CargoTool::Cargo,
        Some(&checkout),
        &checkout.top,
        &no_env,
    )
    .unwrap()
    .err()
}

/// One test for each command that a host may run.
macro_rules! leaves {
    ($($name:ident: $words:expr;)*) => {$(
        #[test]
        fn $name() {
            assert_eq!(why_stays(&$words), None);
        }
    )*};
}

/// One test for each command that stays here, with a part of why.
macro_rules! stays_for {
    ($($name:ident: $words:expr, $why:expr;)*) => {$(
        #[test]
        fn $name() {
            let said = why_stays(&$words).expect("the command stays here");
            assert!(said.contains($why), "{said}");
        }
    )*};
}

leaves! {
    a_release_run_leaves: ["test", "--release"];
    a_relative_manifest_inside_leaves: ["test", "--manifest-path", "x/Cargo.toml"];
    an_absolute_manifest_inside_leaves:
        ["test", "--manifest-path", "/w/demo-worktrees/side-1/x/Cargo.toml"];
    a_target_dir_inside_leaves: ["test", "--target-dir=target/t"];
    a_config_naming_a_folder_inside_leaves:
        ["test", "--config", "build.target-dir=\"target/t\""];
    a_config_naming_no_path_leaves: ["test", "--config=build.jobs=2"];
    the_typed_lints_tests_leave: [
        "test",
        "--manifest-path",
        "tools/typed-lints/Cargo.toml",
        "--config",
        "build.target-dir=\"target/typed-lints\"",
        "--release",
        "-p",
        "typed-lints-driver",
    ];
}

stays_for! {
    a_run_whose_output_the_caller_reads_stays:
        ["test", "--message-format=json"], "reads cargo's output";
    a_target_no_toolchain_file_lists_stays:
        ["check", "--target", "aarch64-apple-ios"], "no target of the toolchain file";
    a_target_given_inline_stays_alike:
        ["check", "--target=aarch64-apple-ios"], "no target of the toolchain file";
    a_relative_path_that_leaves_the_checkout_stays:
        ["test", "--manifest-path", "../other/Cargo.toml"], "outside the checkout";
    a_target_dir_outside_stays: ["test", "--target-dir=/tmp/t"], "outside the checkout";
    an_absolute_path_outside_stays: ["test", "/Users/x/Cargo.toml"], "outside the checkout";
    a_path_in_the_home_folder_stays:
        ["test", "--manifest-path", "~/x/Cargo.toml"], "outside the checkout";
    a_config_naming_a_folder_outside_stays:
        ["test", "--config", "build.target-dir=\"/tmp/t\""], "outside the checkout";
    a_config_builds_cannot_read_stays:
        ["test", "--config", "build.jobs=[unclosed"], "cannot read";
}

/// A checkout whose builds crate, in scripts/builds, pins a toolchain that
/// lists the Linux target, and that folder.
fn with_linux_target(scratch: &Scratch) -> (Checkout, PathBuf) {
    let checkout = side_at(&scratch.dir.join("demo-worktrees/side-1"));
    let crate_dir = checkout.top.join("scripts/builds");
    std::fs::create_dir_all(&crate_dir).unwrap();
    std::fs::write(
        crate_dir.join("rust-toolchain.toml"),
        "[toolchain]\nchannel = \"1.95.0\"\ntargets = [\"x86_64-unknown-linux-gnu\"]\n",
    )
    .unwrap();
    (checkout, crate_dir)
}

/// Why a Linux clippy run in <dir> of <checkout> stays here, None when it
/// may leave.
fn why_linux_stays(
    checkout: &Checkout,
    dir: &Path,
    env: &dyn Fn(&str) -> Option<OsString>,
) -> Option<String> {
    let linux = args(&[
        "clippy",
        "--target",
        "x86_64-unknown-linux-gnu",
        "--config",
        "env.CC_x86_64_unknown_linux_gnu=\"true\"",
    ]);
    may_leave(&linux, CargoTool::Cargo, Some(checkout), dir, env)
        .unwrap()
        .err()
}

#[test]
fn a_cross_build_leaves_from_a_folder_whose_toolchain_file_lists_its_target() {
    let scratch = Scratch::new("place-target-listed");
    let (checkout, crate_dir) = with_linux_target(&scratch);
    assert_eq!(why_linux_stays(&checkout, &crate_dir, &no_env), None);
}

#[test]
fn a_cross_build_stays_from_a_folder_whose_toolchain_file_lacks_its_target() {
    let scratch = Scratch::new("place-target-unlisted");
    let (checkout, _) = with_linux_target(&scratch);
    let said = why_linux_stays(&checkout, &checkout.top, &no_env).unwrap();
    assert!(said.contains("no target of the toolchain file"), "{said}");
}

/// That a Linux clippy run whose environment sets <variable> stays here,
/// naming it.
fn a_target_variable_keeps_the_run_here(variable: &str) {
    let scratch = Scratch::new("place-target-variable");
    let (checkout, crate_dir) = with_linux_target(&scratch);
    let env = |name: &str| (name == variable).then(|| OsString::from("/ndk/tool"));
    let said = why_linux_stays(&checkout, &crate_dir, &env).unwrap();
    assert!(said.starts_with(variable), "{said}");
}

#[test]
fn a_c_compiler_for_the_target_keeps_the_run_here() {
    a_target_variable_keeps_the_run_here("CC_x86_64_unknown_linux_gnu");
}

#[test]
fn an_archiver_named_with_the_targets_dashes_keeps_the_run_here() {
    a_target_variable_keeps_the_run_here("AR_x86_64-unknown-linux-gnu");
}

#[test]
fn a_c_compiler_for_any_cross_target_keeps_the_run_here() {
    a_target_variable_keeps_the_run_here("TARGET_CC");
}

#[test]
fn a_linker_for_the_target_keeps_the_run_here() {
    a_target_variable_keeps_the_run_here("CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER");
}

/// <words> as a host runs them from crates/one of `side`.
fn from_crate(words: &[&str]) -> Vec<String> {
    let checkout = side();
    host_args(
        &args(words),
        &checkout,
        &checkout.top.join("crates/one"),
        &no_env,
    )
    .unwrap()
    .unwrap()
    .words()
    .to_vec()
}

#[test]
fn a_host_gets_each_absolute_path_inside_from_the_folder_it_runs_in() {
    assert_eq!(
        from_crate(&[
            "test",
            "--release",
            "--manifest-path",
            "/w/demo-worktrees/side-1/tools/lints/Cargo.toml",
            "--target-dir=/w/demo-worktrees/side-1/target/lints",
            "--config",
            "build.target-dir=\"/w/demo-worktrees/side-1/target/lints\"",
            "--",
            "/w/demo-worktrees/side-1/kept",
        ]),
        args(&[
            "test",
            "--release",
            "--manifest-path",
            "../../tools/lints/Cargo.toml",
            "--target-dir=../../target/lints",
            "--config",
            "build.target-dir=\"../../target/lints\"",
            "--",
            "/w/demo-worktrees/side-1/kept",
        ])
    );
}

#[test]
fn a_host_gets_the_checkouts_top_as_the_way_up_to_it() {
    assert_eq!(from_crate(&[SIDE_TOP]), args(&["../.."]));
}

#[test]
fn a_host_gets_a_relative_path_inside_as_it_is() {
    assert_eq!(from_crate(&["../two"]), args(&["../two"]));
}

#[test]
fn a_host_command_runs_the_arguments_the_host_reads() {
    let checkout = side();
    let folder = checkout.top.join("crates/one");
    let words = host_command(
        &leaving(
            &args(&[
                "check",
                "--manifest-path",
                "/w/demo-worktrees/side-1/crates/one/Cargo.toml",
            ]),
            &checkout,
            &folder,
        ),
        &checkout,
        &folder,
        &no_env,
        &cores(4),
    );
    assert!(
        words.ends_with(&args(&["check", "--manifest-path", "Cargo.toml"])),
        "{words:?}"
    );
}

#[test]
fn a_host_gets_the_forwarded_environment_and_runs_builds_as_local() {
    let env = |name: &str| match name {
        "RUSTDOCFLAGS" => Some(OsString::from("-D warnings")),
        "RUST_BACKTRACE" => Some(OsString::from("1")),
        "RUSTC_BOOTSTRAP" => Some(OsString::from("1")),
        "CLIPPY_ARGS" => Some(OsString::from(
            "-D__CLIPPY_HACKERY__warnings__CLIPPY_HACKERY__",
        )),
        "HOME" => Some(OsString::from("/Users/me")),
        _ => None,
    };
    let scratch = Scratch::new("place-command");
    let (_main, side) = checkouts(&scratch);
    assert_eq!(
        host_command(
            &leaving(&args(&["doc", "--workspace"]), &side, &side.top),
            &side,
            &side.top,
            &env,
            &cores(4)
        ),
        args(&[
            "env",
            "BUILDS_CARGO_HOST=local",
            "CLIPPY_ARGS=-D__CLIPPY_HACKERY__warnings__CLIPPY_HACKERY__",
            "RUSTC_BOOTSTRAP=1",
            "RUSTDOCFLAGS=-D warnings",
            "RUST_BACKTRACE=1",
            "BUILDS_CORES=4",
            "BUILDS_CARGO_MEASURE=1",
            "BUILDS_CARGO_UNITS=1",
            "builds",
            "cargo",
            "doc",
            "--workspace"
        ])
    );
}

#[test]
fn a_hook_checks_run_tells_the_host_it_runs_for_a_hook() {
    let env = |name: &str| match name {
        "BUILDS_HOOK_CHECK" => Some(OsString::from("1700000000:2")),
        "BUILDS_CARGO_BEFORE" => Some(OsString::from("tools/before.sh")),
        _ => None,
    };
    let scratch = Scratch::new("place-hook");
    let (_main, side) = checkouts(&scratch);
    let words = host_command(
        &leaving(&args(&["check"]), &side, &side.top),
        &side,
        &side.top,
        &env,
        &cores(4),
    );
    assert_eq!(&words[..2], &args(&["sh", "-c"]));
    assert!(
        words[2].starts_with(
            "BUILDS_HOOK_CHECK='1700000000:2'; export BUILDS_HOOK_CHECK\nBUILDS_CORES='4' \"$PWD\"/'tools/before.sh'"
        ),
        "{}",
        words[2]
    );
}

fn host(name: &str, target: Option<&str>) -> Host {
    Host {
        name: name.to_string(),
        target: target.map(str::to_string),
        cores: 10,
    }
}

fn probe(load: f64) -> std::result::Result<Probe, String> {
    Ok(Probe {
        platform: crate::host_platform::Platform::here(),
        memory: crate::host_memory::Memory::at_rest(),
        cores: 10,
        load: [load, load, load],
        free_kib: 1 << 30,
        git_fails: None,
        nextest: crate::cargo_program::Has::Nothing,
        mutants: crate::cargo_program::Has::Nothing,
        node: crate::cargo_program::Has::Nothing,
        cpu_used_percent: Some(10),
        processes: crate::proc_limit::ProcessUse {
            count: 100,
            limit: 10_000,
        },
    })
}

/// Starts <args> on <host> and runs it there; panics when the host refuses.
fn run_on(
    places: &Places,
    ssh: &Ssh,
    host: &Host,
    checkout: &Checkout,
    args: &[String],
    env: &dyn Fn(&str) -> Option<OsString>,
) -> Result<i32> {
    run_in(places, ssh, host, checkout, &checkout.top, args, env)
}

/// `run_on`, run from <dir> in <checkout>.
fn run_in(
    places: &Places,
    ssh: &Ssh,
    host: &Host,
    checkout: &Checkout,
    dir: &Path,
    args: &[String],
    env: &dyn Fn(&str) -> Option<OsString>,
) -> Result<i32> {
    match start(
        places,
        ssh,
        Choice::On(
            host.clone(),
            Box::new(probe(1.0).unwrap()),
            "named".to_string(),
        ),
        checkout,
        "cargo",
        host_command(&leaving(args, checkout, dir), checkout, dir, env, &cores(4)),
        env,
    )? {
        Some(job) => {
            finish(job, &crate::cargo_run_outcome::Watch::default()).map(|exited| exited.code)
        }
        None => panic!("host {} refused the job", host.name),
    }
}

struct Remote {
    scratch: Scratch,
    home: PathBuf,
    ssh: Ssh,
}

/// A fake host whose home holds a clone of `demo` (when <clone>) and a
/// `builds` that writes down how it was run.
fn remote(name: &str, clone: bool, builds_script: &str) -> (Remote, Checkout, Checkout) {
    let scratch = Scratch::new(name);
    let (main, side) = checkouts(&scratch);
    let home = scratch.dir.join("remote-home");
    std::fs::create_dir_all(home.join("dev")).unwrap();
    if clone {
        git(
            &scratch.dir,
            &[
                "clone",
                "-q",
                &main.top.display().to_string(),
                &home.join("dev/demo").display().to_string(),
            ],
        );
    }
    host_builds(&home, builds_script);
    let ssh = fake_ssh(&scratch, &home);
    (Remote { scratch, home, ssh }, main, side)
}

/// Writes the host's `builds` into <home>: `builds setup`, which each job's
/// claim runs, does nothing, and every other command runs the shell lines
/// <body>.
fn host_builds(home: &Path, body: &str) {
    crate::testing::host_builds(home, &format!("[ \"$1\" = setup ] && exit 0\n{body}"));
}

const RECORDING_BUILDS: &str = r#"echo "host=$BUILDS_CARGO_HOST args=$* flags=$RUSTFLAGS" > ../ran.txt
pwd >> ../ran.txt
cat marker.txt >> ../ran.txt 2>/dev/null
exit ${EXIT:-0}
"#;

/// `choose` for the repo `demo` with no priority, which drops the
/// reservation at once.
fn chosen(places: &Places, ssh: &Ssh, wanted: Wanted, runs: Runs) -> Result<Choice> {
    chosen_with(places, ssh, wanted, runs).map(|(choice, _held)| choice)
}

/// `chosen`, with the reservation kept.
fn chosen_with(
    places: &Places,
    ssh: &Ssh,
    wanted: Wanted,
    runs: Runs,
) -> Result<(Choice, crate::reservations::Reservation)> {
    choose(
        places,
        ssh,
        0,
        &Placing {
            repo: "demo",
            wanted,
            runs,
            macos: None,
            standing: crate::reservations::Standing::waits(crate::reservations::Priority::Normal),
            what: "a test",
            worktree: None,
            booking: &crate::testing::booking(),
            rule: crate::testing::live_rule(places),
        },
        &|_| {},
    )
}

/// Reserves every core of <host> in the ledger, as a run of this process, so
/// that the host has no unreserved core. The reservation ends with the
/// value.
fn fill(places: &Places, host: &str, cores: u32) -> crate::reservations::Reservation {
    crate::reservations::Reservation::in_ledger_for_test(places, host, cores)
}

/// Records m1, which has the clone of `demo` unless <clone> is false, and
/// m2, which never does, in the hosts file.
fn two_hosts(places: &Places) {
    let file = host::hosts_file(places);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "m1 user@m1 10\n").unwrap();
}

#[test]
fn the_host_with_the_most_unreserved_cores_and_the_clone_runs_it() {
    let (r, _main, _side) = remote("place-pick", true, RECORDING_BUILDS);
    let places = r.scratch.places();
    two_hosts(&places);
    let local_cores = Host::local().cores;

    // This Mac has no unreserved core: m1 takes the run.
    let full = fill(&places, "local", local_cores);
    let Choice::On(picked, _, why) = chosen(&places, &r.ssh, Wanted::Room, Runs::Cargo).unwrap()
    else {
        panic!("expected a host");
    };
    assert_eq!(picked.name, "m1");
    assert!(
        why.contains(&format!("m1 has {local_cores} cores")),
        "{why}"
    );
    drop(full);

    // m1 has none: this Mac runs it.
    let full = fill(&places, "m1", local_cores);
    assert!(matches!(
        chosen(&places, &r.ssh, Wanted::Room, Runs::Cargo).unwrap(),
        Choice::Here(_)
    ));
    drop(full);

    // A host without the clone is passed over.
    std::fs::remove_dir_all(r.home.join("dev/demo")).unwrap();
    let Choice::Here(why) = chosen(&places, &r.ssh, Wanted::Room, Runs::Cargo).unwrap() else {
        panic!("expected this Mac");
    };
    assert!(why.contains("m1 cannot build demo"), "{why}");

    // An unreachable host is skipped and named.
    std::fs::write(host::hosts_file(&places), "gone unreachable 4\n").unwrap();
    let Choice::Here(why) = chosen(&places, &r.ssh, Wanted::Room, Runs::Cargo).unwrap() else {
        panic!("expected this Mac");
    };
    assert!(why.contains("gone is unreachable"), "{why}");
}

/// With the same unreserved cores on this Mac and on m1, the run goes to m1,
/// so that both Macs take work at once.
#[test]
fn a_tie_in_unreserved_cores_goes_to_the_other_host() {
    let (r, _main, _side) = remote("place-tie", true, RECORDING_BUILDS);
    let places = r.scratch.places();
    let cores = Host::local().cores;
    let file = host::hosts_file(&places);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, format!("m1 user@m1 {cores}\n")).unwrap();
    let Choice::On(picked, _, _) = chosen(&places, &r.ssh, Wanted::Room, Runs::Cargo).unwrap()
    else {
        panic!("expected m1");
    };
    assert_eq!(picked.name, "m1");
}

/// A run goes to the host that ran the checkout's last run of its
/// subcommand, whose build folder holds that build, while that host has room
/// for it, even when another host has more unreserved cores.
#[test]
fn the_host_of_the_checkouts_last_run_takes_the_run_while_it_fits() {
    let (r, _main, _side) = remote("place-warm", true, RECORDING_BUILDS);
    let places = r.scratch.places();
    // Rule::BASE takes the warm host; the live rule sends a run to
    // m1 whenever it has room (reservations_tests.rs).
    std::fs::write(places.live_rule_file(), "before-2026-12-08\n").unwrap();
    two_hosts(&places);
    let local_cores = Host::local().cores;
    let warm = |host| Wanted::Warm(Warm { host });

    // m1 has fewer cores than this Mac can have, and the run still goes to
    // the host that ran the last clippy.
    let first = fill(&places, "local", Host::local().cores.saturating_sub(4));
    assert!(matches!(
        chosen(&places, &r.ssh, warm("local"), Runs::Cargo).unwrap(),
        Choice::Here(_)
    ));
    let Choice::On(picked, _, _) = chosen(&places, &r.ssh, warm("m1"), Runs::Cargo).unwrap() else {
        panic!("expected m1");
    };
    assert_eq!(picked.name, "m1");

    // m1 has no unreserved core, so the run goes where it fits.
    let full = fill(&places, "m1", local_cores);
    assert!(matches!(
        chosen(&places, &r.ssh, warm("m1"), Runs::Cargo).unwrap(),
        Choice::Here(_)
    ));
    drop(full);
    drop(first);

    // m1 does not answer, so the run goes where it fits.
    std::fs::write(host::hosts_file(&places), "m1 unreachable 10\n").unwrap();
    let Choice::Here(why) = chosen(&places, &r.ssh, warm("m1"), Runs::Cargo).unwrap() else {
        panic!("expected this Mac");
    };
    assert!(why.contains("m1 is unreachable"), "{why}");

    // A host no longer recorded is no host to wait for.
    assert!(matches!(
        chosen(&places, &r.ssh, warm("m2"), Runs::Cargo).unwrap(),
        Choice::Here(_) | Choice::On(..)
    ));
}

/// Two hosts with a checkout's warm run on m1: m1's screen is unlocked, and
/// this Mac's is unlocked too unless <locked_here>.
fn screens(name: &str, locked_here: bool) -> Remote {
    screens_with_lid(name, locked_here, "No")
}

/// `screens`, with m1's lid closed and no other display when <closed> is
/// `Yes`.
fn screens_with_lid(name: &str, locked_here: bool, closed: &str) -> Remote {
    let (r, _main, _side) = remote(name, true, RECORDING_BUILDS);
    two_hosts(&r.scratch.places());
    let here = if locked_here { "Yes" } else { "No" };
    // The fake ssh runs a host's script with the host's home.
    r.scratch.stand_in(
        "ioreg",
        &format!(
            "case \"$*\" in *AppleClamshellState*) if [ \"$HOME\" = '{home}' ]; then echo '\"AppleClamshellState\" = {closed}'; else echo '\"AppleClamshellState\" = No'; fi; exit;; esac\nif [ \"$HOME\" = '{home}' ]; then echo '\"IOConsoleLocked\" = No'; else echo '\"IOConsoleLocked\" = {here}'; fi",
            home = r.home.display()
        ),
    );
    r.scratch
        .stand_in("lsappinfo", r#"echo '"LSDisplayName"="Terminal" "pid"=1'"#);
    r.scratch.stand_in("osascript", "exit 0");
    r.scratch.stand_in("system_profiler", "exit 0");
    r.scratch.stand_in("pgrep", "exit 1");
    r.scratch.stand_in(
        "automationmodetool",
        "echo 'This device DOES NOT REQUIRE user authentication to enable Automation Mode.'",
    );
    r
}

/// The host that a run warm on m1 goes to. Its item is placed first, so it
/// stands ahead of the window job in line.
fn warm_on_m1(r: &Remote) -> String {
    let (_choice, reserved) = choose(
        &r.scratch.places(),
        &r.ssh,
        0,
        &Placing {
            repo: "demo",
            wanted: Wanted::Warm(Warm { host: "m1" }),
            runs: Runs::Cargo,
            macos: None,
            standing: crate::reservations::Standing::waits(crate::reservations::Priority::First),
            what: "a test",
            worktree: None,
            booking: &crate::testing::booking(),
            rule: crate::testing::live_rule(&r.scratch.places()),
        },
        &|_| {},
    )
    .unwrap();
    reserved.host.clone()
}

/// A job waits for m1's windows that <draws> window scenes, draws none, or
/// may (None).
fn window_job_waits_for_m1(r: &Remote, draws: Option<bool>) {
    crate::reservations::Reservation::window_wait_for_test(&r.scratch.places(), "m1", draws);
}

#[test]
fn a_warm_run_leaves_the_only_window_host_to_the_window_job_that_waits_for_it() {
    let r = screens("place-window-left", true);
    window_job_waits_for_m1(&r, Some(false));
    assert_eq!(warm_on_m1(&r), "local");
}

#[test]
fn a_warm_run_stays_on_the_only_window_host_while_no_window_job_waits() {
    let r = screens("place-window-none", true);
    assert_eq!(warm_on_m1(&r), "m1");
}

#[test]
fn a_warm_run_stays_on_the_only_window_host_when_no_other_host_has_room() {
    let r = screens("place-window-full", true);
    window_job_waits_for_m1(&r, Some(false));
    let _full = fill(&r.scratch.places(), "local", Host::local().cores);
    assert_eq!(warm_on_m1(&r), "m1");
}

#[test]
fn a_closed_lid_leaves_a_host_able_to_run_a_window_job_that_draws_nothing() {
    let r = screens_with_lid("place-window-lid", true, "Yes");
    window_job_waits_for_m1(&r, Some(false));
    assert_eq!(warm_on_m1(&r), "local");
}

#[test]
fn a_job_that_draws_nothing_gets_its_host_while_a_drawing_job_waits_there_too() {
    let r = screens_with_lid("place-window-both", true, "Yes");
    window_job_waits_for_m1(&r, Some(true));
    window_job_waits_for_m1(&r, Some(false));
    assert_eq!(warm_on_m1(&r), "local");
}

#[test]
fn a_job_that_may_draw_gets_the_host_that_could_run_it_drawing_nothing() {
    let r = screens_with_lid("place-window-may", true, "Yes");
    window_job_waits_for_m1(&r, None);
    assert_eq!(warm_on_m1(&r), "local");
}

#[test]
fn a_warm_run_stays_while_another_host_can_show_windows_too() {
    let r = screens("place-window-two", false);
    window_job_waits_for_m1(&r, Some(false));
    assert_eq!(warm_on_m1(&r), "m1");
}

#[test]
fn a_named_host_must_answer_and_this_mac_can_be_named() {
    let (r, _main, _side) = remote("place-named", true, RECORDING_BUILDS);
    let places = r.scratch.places();
    // No other host is recorded.
    assert!(matches!(
        chosen(&places, &r.ssh, Wanted::Room, Runs::Cargo).unwrap(),
        Choice::Here(_)
    ));
    let file = host::hosts_file(&places);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "gone unreachable 4\nm1 user@m1 10\n").unwrap();
    let Err(crate::fail::Fail::Message(message)) =
        chosen(&places, &r.ssh, Wanted::Named("gone"), Runs::Cargo)
    else {
        panic!("expected a failure");
    };
    assert!(message.contains("host gone is not reachable"), "{message}");
    assert!(matches!(
        chosen(&places, &r.ssh, Wanted::Named("local"), Runs::Cargo).unwrap(),
        Choice::Here(_)
    ));
    assert!(matches!(
        chosen(&places, &r.ssh, Wanted::Named("m1"), Runs::Cargo).unwrap(),
        Choice::On(..)
    ));
    assert!(chosen(&places, &r.ssh, Wanted::Named("nobody"), Runs::Cargo).is_err());
}

/// A nextest run goes to a host that has the pinned cargo-nextest, which the
/// probe finds by asking the host, and a host without it is passed over, and
/// fails when `BUILDS_CARGO_HOST` names it.
#[test]
fn a_nextest_run_goes_only_to_a_host_with_cargo_nextest() {
    let (r, _main, _side) = remote("place-nextest", true, RECORDING_BUILDS);
    let places = r.scratch.places();
    two_hosts(&places);
    // This Mac has no unreserved core, so a host that takes the run gets it.
    let _full = fill(&places, "local", Host::local().cores);

    let probes = host::probe_all(&places, &r.ssh, vec![host("m1", Some("user@m1"))]);
    assert_eq!(probes[0].1.as_ref().unwrap().nextest, Has::Nothing);
    // No other host takes it, so it waits for this Mac: name m1 instead.
    let Err(crate::fail::Fail::Message(message)) =
        chosen(&places, &r.ssh, Wanted::Named("m1"), Runs::Nextest)
    else {
        panic!("expected a failure");
    };
    assert!(message.contains("m1 has no cargo-nextest"), "{message}");
    assert!(matches!(
        chosen(&places, &r.ssh, Wanted::Room, Runs::Cargo).unwrap(),
        Choice::On(..)
    ));

    // The host gets the pinned version and takes nextest runs.
    crate::cargo_program::tests::fake_program(
        &crate::cargo_program::NEXTEST,
        &r.home.join(".cargo/bin"),
        crate::cargo_program::NEXTEST.version,
    );
    crate::cargo_program::tests::fake_program(
        &crate::cargo_program::NODE,
        &r.home.join(".cargo/bin"),
        crate::cargo_program::NODE.version,
    );
    assert!(matches!(
        chosen(&places, &r.ssh, Wanted::Room, Runs::Nextest).unwrap(),
        Choice::On(..)
    ));
    assert!(matches!(
        chosen(&places, &r.ssh, Wanted::Named("m1"), Runs::Nextest).unwrap(),
        Choice::On(..)
    ));
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap()
}

#[test]
fn a_host_builds_the_working_tree_and_its_exit_status_comes_back() {
    let (r, _main, side) = remote("place-run", true, RECORDING_BUILDS);
    let places = r.scratch.places();
    let m1 = host("m1", Some("user@m1"));
    std::fs::write(side.top.join("marker.txt"), "an untracked edit\n").unwrap();
    let env = |name: &str| (name == "RUSTFLAGS").then(|| OsString::from("-Dx"));
    let code = run_on(
        &places,
        &r.ssh,
        &m1,
        &side,
        &args(&["test", "-p", "demo"]),
        &env,
    )
    .unwrap();
    assert_eq!(code, 0);
    let ran = read(&r.home.join("dev/demo-worktrees/ran.txt"));
    assert!(
        ran.starts_with("host=local args=cargo test -p demo flags=-Dx\n"),
        "{ran}"
    );
    assert!(ran.contains("demo-worktrees/remote-side-1"), "{ran}");
    assert!(ran.ends_with("an untracked edit\n"), "{ran}");

    // A failing command fails the same way.
    host_builds(&r.home, "exit 101\n");
    assert_eq!(
        run_on(&places, &r.ssh, &m1, &side, &args(&["test"]), &no_env).unwrap(),
        101
    );
}

#[test]
fn a_command_run_in_a_folder_of_the_checkout_runs_in_the_same_folder_on_the_host() {
    let (r, _main, side) = remote("place-folder", true, RECORDING_BUILDS);
    let places = r.scratch.places();
    let m1 = host("m1", Some("user@m1"));
    let folder = side.top.join("crates/one");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("marker.txt"), "the crate's folder\n").unwrap();
    let env = |name: &str| (name == "BUILDS_CARGO_BEFORE").then(|| OsString::from("before.sh"));
    let words = host_command(
        &leaving(&args(&["test"]), &side, &folder),
        &side,
        &folder,
        &env,
        &cores(4),
    );
    assert!(
        words[2].starts_with(
            "BUILDS_CORES='4' \"$PWD\"/'before.sh'  || exit $?\ncd 'crates/one' || exit $?\n"
        ),
        "the before program runs from the top, then the host moves into the folder: {}",
        words[2]
    );
    let code = run_in(
        &places,
        &r.ssh,
        &m1,
        &side,
        &folder,
        &args(&["test"]),
        &no_env,
    )
    .unwrap();
    assert_eq!(code, 0);
    // The fake `builds` writes beside the folder it runs in.
    let ran = read(
        &r.home
            .join("dev/demo-worktrees/remote-side-1/crates/ran.txt"),
    );
    assert!(
        ran.contains("demo-worktrees/remote-side-1/crates/one\n"),
        "{ran}"
    );
    assert!(ran.ends_with("the crate's folder\n"), "{ran}");
}

#[test]
fn a_lake_job_runs_builds_lake_in_the_callers_folder_on_the_host() {
    let (r, _main, side) = remote("place-lake", true, RECORDING_BUILDS);
    let places = r.scratch.places();
    let m1 = host("m1", Some("user@m1"));
    let folder = side.top.join("proofs");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("marker.txt"), "the package's folder\n").unwrap();
    let words = crate::lake_run::host_command(&args(&["build", "runner"]), &side, &folder, &no_env);
    let job = start(
        &places,
        &r.ssh,
        Choice::On(m1, Box::new(probe(1.0).unwrap()), "named".to_string()),
        &side,
        "lake",
        words,
        &no_env,
    )
    .unwrap()
    .expect("the host takes the job");
    assert_eq!(finish_untimed(job).unwrap(), 0);
    let ran = read(&r.home.join("dev/demo-worktrees/remote-side-1/ran.txt"));
    assert!(
        ran.starts_with("host=local args=lake build runner flags=\n"),
        "{ran}"
    );
    assert!(
        ran.contains("demo-worktrees/remote-side-1/proofs\n"),
        "{ran}"
    );
    assert!(ran.ends_with("the package's folder\n"), "{ran}");
}

#[test]
fn a_host_that_drops_fails_loudly_naming_it() {
    let (r, _main, side) = remote("place-drop", true, "exit 255\n");
    let places = r.scratch.places();
    let m1 = host("m1", Some("user@m1"));
    let Err(crate::fail::Fail::Message(message)) =
        run_on(&places, &r.ssh, &m1, &side, &args(&["test"]), &no_env)
    else {
        panic!("expected a failure");
    };
    assert!(message.contains("ssh to host m1 exited 255"), "{message}");
    assert!(
        message.contains("nothing ran the command again"),
        "{message}"
    );
}

#[test]
fn a_wrapper_and_a_before_program_inside_the_checkout_run_from_the_hosts_worktree() {
    let (r, _main, side) = remote("place-wrapper", true, RECORDING_BUILDS);
    let places = r.scratch.places();
    let m1 = host("m1", Some("user@m1"));
    let wrapper = side.top.join("scripts/wrap.sh");
    let env = |name: &str| match name {
        "RUSTC_WRAPPER" => Some(wrapper.clone().into_os_string()),
        "BUILDS_CARGO_BEFORE" => Some(OsString::from("scripts/before.sh one two")),
        _ => None,
    };
    let words = host_command(
        &leaving(&args(&["clippy", "-p", "demo"]), &side, &side.top),
        &side,
        &side.top,
        &env,
        &cores(4),
    );
    assert_eq!(&words[..2], ["sh", "-c"]);
    assert!(
        words[2]
            .starts_with("BUILDS_CORES='4' \"$PWD\"/'scripts/before.sh' 'one' 'two' || exit $?\n"),
        "{}",
        words[2]
    );
    assert!(
        words[2].contains("RUSTC_WRAPPER=\"$PWD\"/'scripts/wrap.sh'"),
        "{}",
        words[2]
    );
    // The fake `builds` writes down the wrapper it got; the before program
    // (a file of the checkout, so also in the host's clone) writes its own
    // arguments, the folder it ran in and the cores it got, before cargo.
    host_builds(
        &r.home,
        "echo \"$RUSTC_WRAPPER\" > ../wrapper.txt\ncat ../before.txt > ../seen-before.txt\n",
    );
    let script = side.top.join("scripts/before.sh");
    std::fs::create_dir_all(script.parent().unwrap()).unwrap();
    crate::testing::executable(
        &script,
        "#!/bin/sh\necho \"$* $(basename \"$PWD\") $BUILDS_CORES ${BUILDS_CARGO_MEASURE-no}\" > ../before.txt\n",
    );
    let code = run_on(
        &places,
        &r.ssh,
        &m1,
        &side,
        &args(&["clippy", "-p", "demo"]),
        &env,
    )
    .unwrap();
    assert_eq!(code, 0);
    let wts = r.home.join("dev/demo-worktrees");
    assert_eq!(
        read(&wts.join("wrapper.txt")).trim(),
        format!("{}/remote-side-1/scripts/wrap.sh", wts.display())
    );
    assert_eq!(
        read(&wts.join("seen-before.txt")).trim(),
        "one two remote-side-1 4 no"
    );

    // A program that fails stops the command before cargo, with its status.
    std::fs::write(&script, "#!/bin/sh\nexit 7\n").unwrap();
    std::fs::remove_file(wts.join("wrapper.txt")).unwrap();
    assert_eq!(
        run_on(&places, &r.ssh, &m1, &side, &args(&["clippy"]), &env).unwrap(),
        7
    );
    assert!(!wts.join("wrapper.txt").exists(), "cargo did not run");
}

#[test]
fn a_before_program_outside_the_checkout_keeps_the_command_here_and_runs_here() {
    let scratch = Scratch::new("place-before");
    let (_main, side) = checkouts(&scratch);
    let outside = |name: &str| (name == "BUILDS_CARGO_BEFORE").then(|| OsString::from("/opt/x.sh"));
    let leaves = |env: &dyn Fn(&str) -> Option<OsString>| {
        may_leave(
            &args(&["clippy"]),
            CargoTool::Cargo,
            Some(&side),
            &side.top,
            env,
        )
        .unwrap()
    };
    let said = leaves(&outside).unwrap_err();
    assert!(
        said.starts_with("BUILDS_CARGO_BEFORE names a program outside"),
        "{said}"
    );
    let escapes = |name: &str| (name == "BUILDS_CARGO_BEFORE").then(|| OsString::from("../x.sh"));
    assert!(leaves(&escapes).is_err());
    let inside =
        |name: &str| (name == "BUILDS_CARGO_BEFORE").then(|| OsString::from("scripts/x.sh a"));
    assert!(leaves(&inside).is_ok());

    // Here, the program runs in the checkout's top.
    let script = side.top.join("scripts/before.sh");
    std::fs::create_dir_all(script.parent().unwrap()).unwrap();
    crate::testing::executable(&script, "#!/bin/sh\necho \"$1\" > ran-here.txt\n");
    Before::from_env(&|_| Some(OsString::from("scripts/before.sh hello")))
        .unwrap()
        .run_here(&side, &[])
        .unwrap();
    assert_eq!(read(&side.top.join("ran-here.txt")).trim(), "hello");
    assert!(
        Before::from_env(&|_| Some(OsString::from("scripts/missing.sh")))
            .unwrap()
            .run_here(&side, &[])
            .is_err()
    );
}

/// An ssh that reaches the fake host's home with a `git` and a
/// `git-receive-pack` that fail as git does on a Mac whose Xcode license is
/// not accepted, while the file `refuses` is in <home>.
fn refusing_ssh(r: &Remote) -> Ssh {
    let bin = r.scratch.dir.join("refusing-bin");
    std::fs::create_dir_all(&bin).unwrap();
    let git = String::from_utf8(
        std::process::Command::new("sh")
            .args(["-c", "command -v git"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    for name in ["git", "git-receive-pack"] {
        let program = bin.join(name);
        let real_program = if name == "git" {
            git.trim().to_string()
        } else {
            format!("{} receive-pack", git.trim())
        };
        crate::testing::executable(
            &program,
            format!(
                "#!/bin/sh\nif [ -e '{home}/refuses' ]; then\n  echo \"You have not agreed to the Xcode license agreements. Please run 'sudo xcodebuild -license'.\" >&2\n  exit 69\nfi\nexec {real_program} \"$@\"\n",
                home = r.home.display()
            ),
        );
    }
    let wrapper = r.scratch.dir.join("refusing-ssh").join("ssh");
    std::fs::create_dir_all(wrapper.parent().unwrap()).unwrap();
    crate::testing::stand_in_top(wrapper.parent().unwrap());
    crate::testing::executable(
        &wrapper,
        format!(
            "#!/bin/sh\nPATH='{bin}':\"$PATH\" exec '{ssh}' \"$@\"\n",
            bin = bin.display(),
            ssh = r
                .ssh
                .system()
                .path(crate::system::Program::Ssh)
                .unwrap()
                .display()
        ),
    );
    crate::testing::ssh_at(&wrapper)
}

#[test]
fn a_host_that_refuses_the_job_leaves_it_to_this_mac_and_is_passed_over_until_git_runs() {
    let (r, _main, side) = remote("place-refuses", true, RECORDING_BUILDS);
    let places = r.scratch.places();
    let file = host::hosts_file(&places);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "m1 user@m1 10\n").unwrap();
    let ssh = refusing_ssh(&r);
    let m1 = host("m1", Some("user@m1"));
    std::fs::write(r.home.join("refuses"), "").unwrap();

    // The push of the commit fails on the host: the command runs here.
    let job = start(
        &places,
        &ssh,
        Choice::On(
            m1.clone(),
            Box::new(probe(1.0).unwrap()),
            "most room".to_string(),
        ),
        &side,
        "cargo",
        host_command(
            &leaving(&args(&["test"]), &side, &side.top),
            &side,
            &side.top,
            &no_env,
            &cores(4),
        ),
        &no_env,
    )
    .unwrap();
    assert!(job.is_none());
    assert!(!r.home.join("dev/demo-worktrees/ran.txt").exists());
    let refusals = host::refusals(&places).unwrap();
    assert_eq!(refusals.len(), 1);
    assert_eq!(refusals[0].host, "m1");
    assert!(
        refusals[0]
            .said
            .contains("You have not agreed to the Xcode license agreements"),
        "{:?}",
        refusals[0]
    );
    let finding = host::refusal_finding(&refusals[0]);
    assert!(
        finding.text.starts_with("host m1 refuses jobs (since ")
            && finding.text.contains("sudo xcodebuild -license")
            && finding.text.contains("Fix what m1 said on m1")
            && !finding.text.contains('`'),
        "{finding:?}"
    );
    assert_eq!(finding.command.as_deref(), Some("builds host list"));

    // A pick probes the host, finds git failing there and passes it over, so
    // the command runs here even though this Mac has no unreserved core
    // (it waits for none: m1 is no candidate).
    let probes = host::probe_all(&places, &ssh, vec![m1.clone()]);
    assert!(probes[0].1.as_ref().unwrap().git_fails.is_some());
    let Choice::Here(why) = chosen(&places, &ssh, Wanted::Room, Runs::Cargo).unwrap() else {
        panic!("expected this Mac");
    };
    assert!(
        why.contains("m1 refuses jobs (git fails there: You have not agreed"),
        "{why}"
    );
    assert_eq!(host::refusals(&places).unwrap().len(), 1);

    // Once git runs there, the probe removes the record and m1 takes jobs.
    std::fs::remove_file(r.home.join("refuses")).unwrap();
    let probes = host::probe_all(&places, &ssh, vec![m1.clone()]);
    assert_eq!(probes[0].1.as_ref().unwrap().git_fails, None);
    assert!(host::refusals(&places).unwrap().is_empty());
    let _full = fill(&places, "local", Host::local().cores);
    assert!(matches!(
        chosen(&places, &ssh, Wanted::Room, Runs::Cargo).unwrap(),
        Choice::On(..)
    ));
    assert_eq!(
        run_on(&places, &ssh, &m1, &side, &args(&["test"]), &no_env).unwrap(),
        0
    );

    // A host gone before the send refuses the same way.
    let gone = host("gone", Some("unreachable"));
    let job = start(
        &places,
        &ssh,
        Choice::On(gone, Box::new(probe(1.0).unwrap()), "most room".to_string()),
        &side,
        "cargo",
        host_command(
            &leaving(&args(&["test"]), &side, &side.top),
            &side,
            &side.top,
            &no_env,
            &cores(4),
        ),
        &no_env,
    )
    .unwrap();
    assert!(job.is_none());
}

#[test]
fn an_unset_or_empty_host_variable_names_no_host_and_one_not_utf8_fails() {
    use std::os::unix::ffi::OsStringExt;
    let reading = |value: Option<OsString>| {
        move |name: &str| {
            assert_eq!(name, HOST_VARIABLE);
            value.clone()
        }
    };
    assert_eq!(named_host(&reading(None)).unwrap(), None);
    assert_eq!(named_host(&reading(Some("".into()))).unwrap(), None);
    assert_eq!(
        named_host(&reading(Some("m1".into()))).unwrap(),
        Some("m1".to_string())
    );
    let said = named_host(&reading(Some(OsString::from_vec(vec![0x6d, 0xff]))))
        .unwrap_err()
        .text();
    assert!(said.contains("not UTF-8"), "{said}");
}

#[test]
fn only_a_named_other_host_gets_the_note_that_the_command_runs_here() {
    assert_eq!(runs_here_note(None, "why"), None);
    assert_eq!(runs_here_note(Some(host::LOCAL), "why"), None);
    assert_eq!(
        runs_here_note(Some("m1"), "why").unwrap(),
        format!("{HOST_VARIABLE} names host m1; this command runs on this Mac: why")
    );
}

/// A job that builds a package a `macos` line names goes to no Linux host,
/// and the line that says why names the host and the package.
#[test]
fn a_job_that_builds_a_macos_package_stays_off_linux_hosts() {
    let host = Host {
        name: "box".to_string(),
        target: Some("user@box".to_string()),
        cores: 10,
    };
    let mut probe = probe(0.0).unwrap();
    assert_eq!(
        needs_mac(&host, &probe, Some("bae-playback")),
        None,
        "a Mac"
    );
    probe.platform.os = crate::host_platform::Os::Linux;
    let why = needs_mac(&host, &probe, Some("bae-playback")).unwrap();
    assert!(
        why.starts_with("box runs Linux, and this job builds bae-playback"),
        "{why}"
    );
    assert_eq!(needs_mac(&host, &probe, None), None, "no such package");
}

#[test]
fn a_host_job_gets_the_cores_reserved_for_it() {
    let scratch = Scratch::new("place-cores-forwarded");
    let (_main, side) = checkouts(&scratch);
    let words = host_command(
        &leaving(&args(&["test"]), &side, &side.top),
        &side,
        &side.top,
        &no_env,
        &cores(3),
    );
    let reserved = format!("{}=3", crate::reservations::VARIABLE);
    assert!(words.contains(&reserved), "{words:?}");
}
