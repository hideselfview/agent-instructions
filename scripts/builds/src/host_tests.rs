use super::*;
use crate::fail::Fail;
use crate::host_memory::{Memory, Pressure};
use crate::testing::Scratch;

/// The scratch's stand-in system with a program in place of ssh: it runs the
/// command it is given in <home> (which stands for the remote Mac's home), and
/// refuses the host named `unreachable` as ssh refuses a host that does not
/// answer. As ssh passes a host none of the caller's variables, the command
/// gets only the ones set here, whatever the test's own process has. Named
/// `ssh`, so git treats it as ssh.
pub fn fake_ssh(scratch: &Scratch, home: &Path) -> Ssh {
    // A session on a Mac has a temporary folder of its own.
    std::fs::create_dir_all(home.join("tmp")).unwrap();
    scratch.stand_in(
        "ssh",
        &format!(
            r#"while [ $# -gt 0 ]; do
  case "$1" in
    -o|-p|-i|-l) shift 2;;
    -*) shift;;
    *) break;;
  esac
done
host=$1
shift
if [ "$host" = unreachable ]; then
  echo "ssh: connect to host unreachable port 22: Connection refused" >&2
  exit 255
fi
cd '{home}' && exec env -i HOME='{home}' PATH='{system}':"$PATH" TMPDIR='{home}/tmp' BUILDS_VOLUME='{home}/volume' sh -c "$*""#,
            home = home.display(),
            system = scratch.dir.join("system").display()
        ),
    );
    scratch.ssh()
}

use std::path::Path;

#[test]
fn reads_what_a_host_prints() {
    let probe = parse_probe(
        "os=Linux\narch=x86_64\ncores=10\nload=1.50 1.20 1.10 \ncpu_used_percent=10\nfree_kib=447000000\nmemory_free_percent=61\nmemory_bytes=16000000000\nswap_used_mib=12.50\nprocs=300\nmax_procs=8000\n",
    )
    .unwrap();
    assert_eq!(
        probe,
        Probe {
            platform: crate::host_platform::Platform {
                os: crate::host_platform::Os::Linux,
                arch: "x86_64".to_string(),
            },
            cores: 10,
            load: [1.5, 1.2, 1.1],
            free_kib: 447_000_000,
            memory: Memory {
                free_percent: 61,
                total_bytes: 16_000_000_000,
                swap_used_mib: 12.5,
                pressure: Pressure::Normal,
                vm: None,
            },
            git_fails: None,
            nextest: crate::cargo_program::Has::Nothing,
            mutants: crate::cargo_program::Has::Nothing,
            node: crate::cargo_program::Has::Nothing,
            cpu_used_percent: Some(10),
            processes: crate::proc_limit::ProcessUse {
                count: 300,
                limit: 8000,
            },
        }
    );
    assert!((probe.load_per_core() - 0.15).abs() < 1e-9);
    assert!(parse_probe("cores=10\n").is_err());
    assert!(parse_probe("cores=10\nload=1.50\ncpu_used_percent=10\nfree_kib=4\n").is_err());
    let refusing = parse_probe(
        "os=Darwin\narch=arm64\ncores=10\nload=1.50 1.20 1.10\ncpu_used_percent=10\nfree_kib=4\nmemory_free_percent=61\nmemory_bytes=16000000000\nswap_used_mib=0\ncompressor_bytes=4400000000\ncompressed_bytes=9800000000\nswapped_pages=0\nmemory_pressure_level=1\nprocs=1\nmax_procs=2\ngit_fails=You have not agreed to the Xcode license agreements. \n",
    )
    .unwrap();
    assert_eq!(
        refusing.git_fails.as_deref(),
        Some("You have not agreed to the Xcode license agreements.")
    );
}

#[test]
fn a_probe_reads_what_a_host_has_of_cargo_nextest() {
    use crate::cargo_program::Has;
    let said = "os=Darwin\narch=arm64\ncores=10\nload=1.50 1.20 1.10\ncpu_used_percent=10\nfree_kib=4\nmemory_free_percent=61\nmemory_bytes=16000000000\nswap_used_mib=0\ncompressor_bytes=4400000000\ncompressed_bytes=9800000000\nswapped_pages=0\nmemory_pressure_level=1\nprocs=1\nmax_procs=2\n";
    assert_eq!(parse_probe(said).unwrap().nextest, Has::Nothing);
    assert_eq!(
        parse_probe(&format!("{said}nextest=0.9.143\n"))
            .unwrap()
            .nextest,
        Has::Version("0.9.143".to_string())
    );
    assert_eq!(
        parse_probe(&format!("{said}nextest_fails=dyld: missing \n"))
            .unwrap()
            .nextest,
        Has::Broken("dyld: missing".to_string())
    );
}

/// A nextest run skips a host that has no cargo-nextest at the version builds
/// installs, saying which, while a cargo run does not.
#[test]
fn a_nextest_run_passes_over_a_host_without_the_pinned_cargo_nextest() {
    use crate::cargo_program::Has;
    let with = |nextest: Has| {
        Ok(Probe {
            platform: crate::host_platform::Platform::here(),
            cores: 10,
            load: [0.0; 3],
            free_kib: 100,
            memory: crate::host_memory::Memory::at_rest(),
            git_fails: None,
            nextest,
            mutants: Has::Nothing,
            node: Has::Version(crate::cargo_program::NODE.version.to_string()),
            cpu_used_percent: Some(10),
            processes: crate::proc_limit::ProcessUse {
                count: 100,
                limit: 10_000,
            },
        })
    };
    let hosts = vec![
        (
            host("local"),
            with(Has::Version(
                crate::cargo_program::NEXTEST.version.to_string(),
            )),
        ),
        (host("m1"), with(Has::Nothing)),
        (host("m2"), with(Has::Version("0.9.1".to_string()))),
        (host("m3"), with(Has::Broken("dyld: missing".to_string()))),
    ];
    let names = |runs| {
        let (ranked, why) = takes_runs(&hosts, 50, runs);
        let names: Vec<String> = ranked.into_iter().map(|(host, _)| host.name).collect();
        (names, why)
    };
    assert_eq!(names(Runs::Cargo).0, ["local", "m1", "m2", "m3"]);
    let (names, why) = names(Runs::Nextest);
    assert_eq!(names, ["local"]);
    assert!(
        why.contains("m1 has no cargo-nextest (`builds host setup m1` installs 0.9.143)")
            && why.contains(
                "m2 has cargo-nextest 0.9.1, not 0.9.143 (`builds host setup m2` installs 0.9.143)"
            )
            && why.contains("m3's cargo-nextest does not start: dyld: missing"),
        "{why}"
    );
    assert_eq!(
        takes_run(&hosts[1].0, &hosts[1].1, 50, Runs::Nextest).unwrap_err(),
        CannotRun::LacksProgram(LacksProgram {
            host: "m1".to_string(),
            program: &crate::cargo_program::NEXTEST,
            has: Has::Nothing
        })
    );
}

#[test]
fn a_probe_reads_what_a_host_has_of_node() {
    use crate::cargo_program::Has;
    let said = "os=Darwin\narch=arm64\ncores=10\nload=1.50 1.20 1.10\ncpu_used_percent=10\nfree_kib=4\nmemory_free_percent=61\nmemory_bytes=16000000000\nswap_used_mib=0\ncompressor_bytes=4400000000\ncompressed_bytes=9800000000\nswapped_pages=0\nmemory_pressure_level=1\nprocs=1\nmax_procs=2\n";
    assert_eq!(parse_probe(said).unwrap().node, Has::Nothing);
    assert_eq!(
        parse_probe(&format!("{said}node=22.17.0\n")).unwrap().node,
        Has::Version("22.17.0".to_string())
    );
    assert_eq!(
        parse_probe(&format!("{said}node_fails=dyld: missing \n"))
            .unwrap()
            .node,
        Has::Broken("dyld: missing".to_string())
    );
}

/// A run of tests skips a host that has no node at the version builds
/// installs, saying which, while a run that tests nothing does not: builds'
/// own tests run page scripts in node.
#[test]
fn a_test_run_passes_over_a_host_without_the_pinned_node() {
    use crate::cargo_program::{Has, NEXTEST, NODE};
    let with = |node: Has| {
        Ok(Probe {
            platform: crate::host_platform::Platform::here(),
            cores: 10,
            load: [0.0; 3],
            free_kib: 100,
            memory: crate::host_memory::Memory::at_rest(),
            git_fails: None,
            nextest: Has::Version(NEXTEST.version.to_string()),
            mutants: Has::Nothing,
            node,
            cpu_used_percent: Some(10),
            processes: crate::proc_limit::ProcessUse {
                count: 100,
                limit: 10_000,
            },
        })
    };
    let hosts = vec![
        (host("local"), with(Has::Version(NODE.version.to_string()))),
        (host("m1"), with(Has::Nothing)),
        (host("m2"), with(Has::Version("20.0.0".to_string()))),
    ];
    for runs in [Runs::Test, Runs::Nextest] {
        let (ranked, why) = takes_runs(&hosts, 50, runs);
        let names: Vec<String> = ranked.into_iter().map(|(host, _)| host.name).collect();
        assert_eq!(names, ["local"], "{runs:?}");
        assert!(
            why.contains("m1 has no node (`builds host setup m1` installs 22.17.0)")
                && why.contains(
                    "m2 has node 20.0.0, not 22.17.0 (`builds host setup m2` installs 22.17.0)"
                ),
            "{why}"
        );
    }
    let (ranked, _) = takes_runs(&hosts, 50, Runs::Cargo);
    assert_eq!(ranked.len(), 3, "a clippy or check run needs no node");
}

#[test]
fn a_host_whose_git_fails_is_passed_over_saying_what_git_said() {
    let refusing = || {
        Ok(Probe {
            platform: crate::host_platform::Platform::here(),
            memory: crate::host_memory::Memory::at_rest(),
            cores: 10,
            load: [0.0; 3],
            free_kib: 100,
            git_fails: Some("no license".to_string()),
            nextest: crate::cargo_program::Has::Nothing,
            mutants: crate::cargo_program::Has::Nothing,
            node: crate::cargo_program::Has::Nothing,
            cpu_used_percent: Some(10),
            processes: crate::proc_limit::ProcessUse {
                count: 100,
                limit: 10_000,
            },
        })
    };
    let hosts = vec![
        (host("local"), probe_with(8, 6.0, 100)),
        (host("m1"), refusing()),
    ];
    let (ranked, why) = takes_runs(&hosts, 50, crate::host::Runs::Cargo);
    let names: Vec<&str> = ranked.iter().map(|(h, _)| h.name.as_str()).collect();
    assert_eq!(names, ["local"]);
    assert!(
        why.contains("m1 refuses jobs (git fails there: no license)"),
        "{why}"
    );
}

#[test]
fn refusals_keep_the_first_time_and_go_with_their_host() {
    let scratch = Scratch::new("host-refusals");
    let places = scratch.places();
    let file = hosts_file(&places);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "m1 u@m1 10\n").unwrap();
    record_refusal(&places, Refused::Jobs, "m1", "first").unwrap();
    record_refusal(&places, Refused::Jobs, "m1", "second").unwrap();
    record_refusal(
        &places,
        Refused::AppBuilds(crate::host::AppFault::Xcode),
        "m1",
        "plugin",
    )
    .unwrap();
    // `refusals` lists this Mac's record of refusing mac and ios app builds too,
    // because this Mac is always a host.
    record_refusal(
        &places,
        Refused::AppBuilds(crate::host::AppFault::Xcode),
        LOCAL,
        "plugin here",
    )
    .unwrap();
    // A record of a host that is not recorded is not listed.
    record_refusal(&places, Refused::Jobs, "old", "gone").unwrap();
    let found = refusals(&places).unwrap();
    let listed: Vec<(&str, Refused, &str)> = found
        .iter()
        .map(|r| (r.host.as_str(), r.refused, r.said.as_str()))
        .collect();
    assert_eq!(
        listed,
        vec![
            (
                LOCAL,
                Refused::AppBuilds(crate::host::AppFault::Xcode),
                "plugin here"
            ),
            ("m1", Refused::Jobs, "first"),
            (
                "m1",
                Refused::AppBuilds(crate::host::AppFault::Xcode),
                "plugin"
            ),
        ]
    );
    assert!(found[0].at > 0);
    let lane = |places: &Places, lane| -> Vec<(String, Refused)> {
        refusing_builds_of(places, lane)
            .unwrap()
            .into_iter()
            .map(|refusal| (refusal.host, Refused::AppBuilds(refusal.fault)))
            .collect()
    };
    let mac = |places: &Places| lane(places, crate::lane::Lane::MAC);
    record_refusal(
        &places,
        Refused::AppBuilds(crate::host::AppFault::UiAutomation),
        "m1",
        "timed out",
    )
    .unwrap();
    record_refusal(
        &places,
        Refused::AppBuilds(crate::host::AppFault::Simulator),
        "m1",
        "it has no iOS simulator runtime",
    )
    .unwrap();
    assert_eq!(
        mac(&places),
        [
            (
                LOCAL.to_string(),
                Refused::AppBuilds(crate::host::AppFault::Xcode)
            ),
            (
                "m1".to_string(),
                Refused::AppBuilds(crate::host::AppFault::Xcode)
            ),
            (
                "m1".to_string(),
                Refused::AppBuilds(crate::host::AppFault::UiAutomation)
            ),
        ],
        "the mac lane skips Xcode and UI automation records but not job or simulator records"
    );
    assert_eq!(
        lane(&places, crate::lane::Lane::IOS),
        [
            (
                LOCAL.to_string(),
                Refused::AppBuilds(crate::host::AppFault::Xcode)
            ),
            (
                "m1".to_string(),
                Refused::AppBuilds(crate::host::AppFault::Xcode)
            ),
            (
                "m1".to_string(),
                Refused::AppBuilds(crate::host::AppFault::UiAutomation)
            ),
            (
                "m1".to_string(),
                Refused::AppBuilds(crate::host::AppFault::Simulator)
            ),
        ],
        "the ios lane builds with Xcode and uses the simulator"
    );
    assert!(lane(&places, crate::lane::Lane::ANDROID).is_empty());
    clear_refusal(&places, Refused::Jobs, "m1").unwrap();
    assert_eq!(mac(&places).len(), 3, "clearing one kind leaves the others");
    remove(&places, "m1").unwrap();
    std::fs::write(&file, "m1 u@m1 10\n").unwrap();
    assert_eq!(
        mac(&places),
        [(
            LOCAL.to_string(),
            Refused::AppBuilds(crate::host::AppFault::Xcode)
        )],
        "removing m1 removed its records"
    );
}

fn host(name: &str) -> Host {
    Host {
        name: name.to_string(),
        target: Some(format!("u@{name}")),
        cores: 10,
    }
}

#[test]
fn adds_lists_and_removes_a_host() {
    let scratch = Scratch::new("host-add");
    let places = scratch.places();
    std::fs::create_dir_all(&places.home).unwrap();
    let ssh = fake_ssh(&scratch, &scratch.dir.join("remote-home"));
    let added = add(&places, &ssh, "m1", "dmitry@example.local").unwrap();
    assert!(added.cores >= 1);
    assert_eq!(read_remote(&places).unwrap(), vec![added.clone()]);
    assert_eq!(all(&places).unwrap().len(), 2);
    let listed = probe_all(&places, &ssh, all(&places).unwrap());
    assert_eq!(listed[0].0.name, "local");
    assert!(listed.iter().all(|(_, probe)| probe.is_ok()));
    assert!(list_line(&listed[1].0, &listed[1].1).contains("m1  dmitry@example.local"));
    assert!(
        add(&places, &ssh, "m1", "x@y").is_err(),
        "a name is taken once"
    );
    assert!(add(&places, &ssh, LOCAL, "x@y").is_err());
    assert!(add(&places, &ssh, "bad name", "x@y").is_err());
    assert!(add(&places, &ssh, "evil", "-oProxyCommand=x").is_err());
    remove(&places, "m1").unwrap();
    assert!(read_remote(&places).unwrap().is_empty());
    assert!(remove(&places, "m1").is_err());
}

#[test]
fn an_unreachable_host_is_not_added() {
    let scratch = Scratch::new("host-unreachable");
    let places = scratch.places();
    let ssh = fake_ssh(&scratch, &scratch.dir.join("remote-home"));
    let Err(Fail::Message(message)) = add(&places, &ssh, "gone", "unreachable") else {
        panic!("expected a failure");
    };
    assert!(message.contains("host gone is not reachable"), "{message}");
    assert!(message.contains("Connection refused"), "{message}");
    assert!(read_remote(&places).unwrap().is_empty());
}

fn probe_with(cores: u32, load: f64, free_kib: u64) -> std::result::Result<Probe, String> {
    Ok(Probe {
        platform: crate::host_platform::Platform::here(),
        memory: crate::host_memory::Memory::at_rest(),
        cores,
        load: [load, load, load],
        free_kib,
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

#[test]
fn the_hosts_a_run_may_take_keep_their_order_and_the_others_are_named() {
    let hosts = vec![
        (host("local"), probe_with(8, 6.0, 100)),
        (host("m1"), probe_with(10, 2.0, 100)),
        (host("full"), probe_with(10, 0.0, 5)),
        (host("gone"), Err("refused".to_string())),
    ];
    let (taken, why) = takes_runs(&hosts, 50, crate::host::Runs::Cargo);
    let names: Vec<&str> = taken.iter().map(|(h, _)| h.name.as_str()).collect();
    assert_eq!(names, ["local", "m1"]);
    assert!(
        why.starts_with("local has 8 cores; m1 has 10 cores"),
        "{why}"
    );
    assert!(why.contains("full has"), "{why}");
    assert!(why.contains("gone is unreachable (refused)"), "{why}");
    assert!(
        takes_runs(
            &[(host("m1"), Err("x".into()))],
            0,
            crate::host::Runs::Cargo
        )
        .0
        .is_empty()
    );
}

/// The hosts file has one `<name> <target> <cores>` line for each recorded
/// host.
#[test]
fn the_hosts_file_keeps_each_host_on_a_line_of_three_fields() {
    let scratch = Scratch::new("host-file");
    let places = scratch.places();
    let file = hosts_file(&places);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "m1 u@m1 10\nnew u@new 8\n").unwrap();
    assert_eq!(read_remote(&places).unwrap().len(), 2);
    change(&places, |_| Ok(())).unwrap();
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "m1 u@m1 10\nnew u@new 8\n"
    );
}

/// Whether the hosts file holding <text> fails to read.
fn hosts_file_fails(name: &str, text: &str) -> bool {
    let scratch = Scratch::new(name);
    let places = scratch.places();
    let file = hosts_file(&places);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, text).unwrap();
    read_remote(&places).is_err()
}

#[test]
fn a_hosts_file_line_with_a_speed_column_fails() {
    assert!(hosts_file_fails("host-file-speed", "m1 u@m1 10 0.712\n"));
}

#[test]
fn a_hosts_file_band_line_fails() {
    assert!(hosts_file_fails(
        "host-file-band",
        "m1 u@m1 10\nband local 25 30\n"
    ));
}

#[test]
fn a_hosts_file_line_without_cores_fails() {
    assert!(hosts_file_fails("host-file-short", "m1 u@m1\n"));
}

/// Changes made to the hosts file at once are all kept: here each host's
/// removal, made by a thread of its own.
#[test]
fn changes_to_the_hosts_file_made_at_once_are_all_kept() {
    let scratch = Scratch::new("host-concurrent-changes");
    let places = scratch.places();
    let file = hosts_file(&places);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let names: Vec<String> = (0..16).map(|n| format!("m{n}")).collect();
    let text: String = names.iter().map(|n| format!("{n} u@{n} 8\n")).collect();
    std::fs::write(&file, text).unwrap();
    let start = std::sync::Barrier::new(names.len());
    std::thread::scope(|scope| {
        for name in &names {
            scope.spawn(|| {
                start.wait();
                remove(&places, name).unwrap();
            });
        }
    });
    assert_eq!(read_remote(&places).unwrap(), Vec::<Host>::new());
}

/// A script run at the terminal runs on the host through `ssh -t`.
#[test]
fn a_script_at_the_terminal_runs_on_the_host() {
    let scratch = Scratch::new("host-terminal");
    let home = scratch.dir.join("remote-home");
    let ssh = fake_ssh(&scratch, &home);
    let m1 = Host {
        name: "m1".to_string(),
        target: Some("u@m1".to_string()),
        cores: 10,
    };
    run_at_terminal(&ssh, &m1, "touch ran && touch 'ran too'").unwrap();
    assert!(home.join("ran").exists() && home.join("ran too").exists());
    let Err(Fail::Message(message)) = run_at_terminal(&ssh, &m1, "exit 1") else {
        panic!("expected a failure");
    };
    assert!(message.starts_with("sudo on host m1 failed"), "{message}");
}

/// Every ssh command, and the ssh that git runs, shares the host's first master
/// connection, whose socket is in a folder only the person can use.
#[test]
fn every_ssh_command_shares_the_hosts_master_connection() {
    let scratch = Scratch::new("host-master");
    let ssh = fake_ssh(&scratch, &scratch.dir.join("remote-home"));
    let masters = scratch.dir.join(".builds-ssh");
    let command = ssh.command("u@m1", "true", Terminal::None).unwrap();
    let said = format!("{:?} {}", command, ssh.git_command().unwrap());
    for option in [
        "ControlMaster=auto",
        "ControlPersist=",
        &format!("ControlPath={}/%C", masters.display()),
    ] {
        assert_eq!(said.matches(option).count(), 2, "{option} in {said}");
    }
    let mode = std::os::unix::fs::PermissionsExt::mode(&masters.metadata().unwrap().permissions());
    assert_eq!(mode & 0o777, 0o700);
}

fn sh(script: &str) -> Command {
    let mut command = Command::new("sh");
    command.arg("-c").arg(script);
    command
}

#[test]
fn output_of_requires_a_successful_exit() {
    assert_eq!(output_of(sh("echo a"), "x").unwrap(), "a\n");
    assert!(output_of(sh("echo a; exit 1"), "x").is_err());
    let said = output_of(sh("echo a; echo dropped >&2; exit 255"), "ssh").unwrap_err();
    assert!(said.contains("255") && said.contains("dropped"), "{said}");
}

#[test]
fn a_probe_reads_what_a_host_has_of_cargo_mutants() {
    use crate::cargo_program::Has;
    let said = "os=Darwin\narch=arm64\ncores=10\nload=1.50 1.20 1.10\ncpu_used_percent=10\nfree_kib=4\nmemory_free_percent=61\nmemory_bytes=16000000000\nswap_used_mib=0\ncompressor_bytes=4400000000\ncompressed_bytes=9800000000\nswapped_pages=0\nmemory_pressure_level=1\nprocs=1\nmax_procs=2\n";
    assert_eq!(parse_probe(said).unwrap().mutants, Has::Nothing);
    assert_eq!(
        parse_probe(&format!("{said}mutants=27.1.0\nnextest=0.9.143\n"))
            .unwrap()
            .mutants,
        Has::Version("27.1.0".to_string())
    );
    assert_eq!(
        parse_probe(&format!("{said}mutants_fails=dyld: missing \n"))
            .unwrap()
            .mutants,
        Has::Broken("dyld: missing".to_string())
    );
}

/// A mutants run skips a host that has no cargo-mutants at the version builds
/// installs, saying which, while a cargo run does not.
#[test]
fn a_mutants_run_passes_over_a_host_without_the_pinned_cargo_mutants() {
    use crate::cargo_program::{Has, MUTANTS};
    let with = |mutants: Has| {
        Ok(Probe {
            platform: crate::host_platform::Platform::here(),
            cores: 10,
            load: [0.0; 3],
            free_kib: 100,
            memory: crate::host_memory::Memory::at_rest(),
            git_fails: None,
            nextest: Has::Nothing,
            mutants,
            node: Has::Version(crate::cargo_program::NODE.version.to_string()),
            cpu_used_percent: Some(10),
            processes: crate::proc_limit::ProcessUse {
                count: 100,
                limit: 10_000,
            },
        })
    };
    let hosts = vec![
        (
            host("local"),
            with(Has::Version(MUTANTS.version.to_string())),
        ),
        (host("m1"), with(Has::Nothing)),
        (host("m2"), with(Has::Version("26.0.0".to_string()))),
    ];
    let (ranked, why) = takes_runs(&hosts, 50, Runs::Mutants);
    let names: Vec<String> = ranked.into_iter().map(|(host, _)| host.name).collect();
    assert_eq!(names, ["local"]);
    assert!(
        why.contains("m1 has no cargo-mutants (`builds host setup m1` installs 27.1.0)")
            && why.contains(
                "m2 has cargo-mutants 26.0.0, not 27.1.0 (`builds host setup m2` installs 27.1.0)"
            ),
        "{why}"
    );
    let (ranked, _) = takes_runs(&hosts, 50, Runs::Cargo);
    assert_eq!(ranked.len(), 3);
}

/// This Mac answers a probe with the script every host runs. A stand-in host,
/// whose ssh runs the script on this Mac in another home, reads the same
/// platform, cores and process limit, and the programs of its own home.
#[test]
fn this_mac_and_a_stand_in_host_answer_the_probe_through_one_script() {
    use crate::cargo_program::{Has, NEXTEST};
    let scratch = Scratch::new("probe-one-script");
    let home = scratch.dir.join("remote-home");
    let ssh = fake_ssh(&scratch, &home);
    crate::cargo_program::tests::fake_program(&NEXTEST, &home.join(".cargo/bin"), "0.9.1");
    let here = read_probe(&ssh, None).unwrap();
    let there = read_probe(&ssh, Some("u@m1")).unwrap();
    assert_eq!(here.platform, there.platform);
    assert_eq!(here.cores, there.cores);
    assert_eq!(here.processes.limit, there.processes.limit);
    assert_eq!((&here.git_fails, &there.git_fails), (&None, &None));
    assert_eq!(there.nextest, Has::Version("0.9.1".to_string()));
}

#[test]
fn a_host_keeps_simulator_devices_until_its_record_says_it_keeps_none() {
    let scratch = Scratch::new("host-no-simulators");
    let places = scratch.places();
    let file = hosts_file(&places);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "m1 u@m1 10\n").unwrap();
    assert!(keeps_simulators(&places, "m1").unwrap());
    set_keeps_simulators(&places, "m1", false).unwrap();
    assert!(!keeps_simulators(&places, "m1").unwrap());
    assert!(keeps_simulators(&places, LOCAL).unwrap());
    set_keeps_simulators(&places, "m1", true).unwrap();
    assert!(keeps_simulators(&places, "m1").unwrap());
}

#[test]
fn a_removed_host_forgets_that_it_keeps_no_simulator_devices() {
    let scratch = Scratch::new("host-no-simulators-removed");
    let places = scratch.places();
    let file = hosts_file(&places);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "m1 u@m1 10\n").unwrap();
    set_keeps_simulators(&places, "m1", false).unwrap();
    remove(&places, "m1").unwrap();
    assert!(keeps_simulators(&places, "m1").unwrap());
}

#[test]
fn a_host_that_could_not_measure_its_cpu_has_none_and_a_wrong_figure_is_refused() {
    let text = |cpu: &str| {
        format!(
            "os=Darwin\narch=arm64\ncores=10\nload=1.50 1.20 1.10\ncpu_used_percent={cpu}\nfree_kib=4\nmemory_free_percent=61\nmemory_bytes=16000000000\nswap_used_mib=0\ncompressor_bytes=4400000000\ncompressed_bytes=9800000000\nswapped_pages=0\nmemory_pressure_level=1\nprocs=1\nmax_procs=2\n"
        )
    };
    assert_eq!(parse_probe(&text("")).unwrap().cpu_used_percent, None);
    assert_eq!(parse_probe(&text("42")).unwrap().cpu_used_percent, Some(42));
    assert!(parse_probe(&text("101")).is_err());
    assert!(parse_probe(&text("busy")).is_err());
}

/// The value ssh takes for `ControlPath` from <command>'s options: its first.
fn control_path(command: &std::process::Command) -> String {
    command
        .get_args()
        .filter_map(|arg| arg.to_str()?.strip_prefix("ControlPath=").map(String::from))
        .next()
        .unwrap()
}

#[test]
fn a_command_line_that_would_fill_the_masters_socket_runs_on_a_connection_of_its_own() {
    let scratch = Scratch::new("host-request-limit");
    let ssh = crate::system::System::Real.ssh(&scratch.dir);
    // 8100 bytes of command line always failed the descriptor handoff to a
    // shared master (`REQUEST_LIMIT`).
    let long = format!("true {}", "x".repeat(8100));
    let command = ssh.command("user@m1", &long, Terminal::None).unwrap();
    assert_eq!(control_path(&command), "none");
    let command = ssh.command("user@m1", "true", Terminal::None).unwrap();
    assert!(control_path(&command).ends_with("/%C"));
}

#[test]
fn the_ninth_command_to_a_host_runs_on_a_second_master_connection() {
    let scratch = Scratch::new("host-second-master");
    // The real system, whose scripts are short enough for the shared master
    // (`REQUEST_LIMIT`), which a stand-in's are not always.
    let ssh = crate::system::System::Real.ssh(&scratch.dir);
    let masters = scratch.dir.join(".builds-ssh");
    std::fs::create_dir_all(&masters).unwrap();
    crate::ssh_sessions::record_limit(&masters, "u@m1", 10).unwrap();
    let commands: Vec<Command> = (0..9)
        .map(|_| ssh.command("u@m1", "true", Terminal::None).unwrap())
        .collect();
    let on_first = commands
        .iter()
        .filter(|command| control_path(command).ends_with("/%C"))
        .count();
    assert_eq!(on_first, 8);
    assert!(control_path(&commands[8]).ends_with("/%C-1"));
}

#[test]
fn a_host_at_an_address_that_accepts_no_connection_is_down_at_once() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    assert_eq!(silent_on("me@127.0.0.1", port), Ok(()));
    drop(listener);
    let said = silent_on("me@127.0.0.1", port).unwrap_err();
    assert!(
        said.starts_with("127.0.0.1 accepts no connection on port "),
        "{said}"
    );
    assert!(said.ends_with("so the host is down"), "{said}");
    // A machine named, not numbered, is left to ssh.
    assert_eq!(silent_on("me@m1.local", port), Ok(()));
}
