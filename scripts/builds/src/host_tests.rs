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
        "os=Darwin\narch=arm64\ncores=10\nload=1.50 1.20 1.10 \ncpu_used_percent=10\nfree_kib=447000000\nmemory_free_percent=61\nmemory_bytes=16000000000\nswap_used_mib=12.50\nmemory_pressure_level=1\nprocs=300\nmax_procs=8000\n",
    )
    .unwrap();
    assert_eq!(
        probe,
        Probe {
            platform: crate::host_platform::Platform {
                arch: "arm64".to_string(),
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
fn adds_lists_and_removes_a_host() {
    let scratch = Scratch::new("host-add");
    let places = scratch.places();
    std::fs::create_dir_all(&places.home).unwrap();
    let ssh = fake_ssh(&scratch, &scratch.dir.join("remote-home"));
    let added = add(&places, &ssh, "m1", "dmitry@example.local").unwrap();
    assert!(added.cores >= 1);
    assert_eq!(read_remote(&places).unwrap(), vec![added.clone()]);
    assert_eq!(all(&places).unwrap().len(), 2);
    let listed = probe_all(&ssh, all(&places).unwrap());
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

/// This Mac answers a probe with the script every host runs. A stand-in host,
/// whose ssh runs the script on this Mac in another home, reads the same
/// platform, cores and process limit.
#[test]
fn this_mac_and_a_stand_in_host_answer_the_probe_through_one_script() {
    let scratch = Scratch::new("probe-one-script");
    let home = scratch.dir.join("remote-home");
    let ssh = fake_ssh(&scratch, &home);
    let here = read_probe(&ssh, None).unwrap();
    let there = read_probe(&ssh, Some("u@m1")).unwrap();
    assert_eq!(here.platform, there.platform);
    assert_eq!(here.cores, there.cores);
    assert_eq!(here.processes.limit, there.processes.limit);
    assert_eq!((&here.git_fails, &there.git_fails), (&None, &None));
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
fn each_host_has_the_core_share_recorded_for_it_until_it_is_removed() {
    let scratch = Scratch::new("host-core-share");
    let places = scratch.places();
    let file = hosts_file(&places);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "m1 u@m1 10\n").unwrap();
    assert_eq!(core_share(&places, LOCAL).unwrap(), 70);
    record(&core_share_dir(&places), LOCAL, 85).unwrap();
    record(&core_share_dir(&places), "m1", 80).unwrap();
    assert_eq!(core_share(&places, LOCAL).unwrap(), 85);
    assert_eq!(core_share(&places, "m1").unwrap(), 80);
    remove(&places, "m1").unwrap();
    assert_eq!(core_share(&places, "m1").unwrap(), 70);
    assert_eq!(core_share(&places, LOCAL).unwrap(), 85);
}

#[test]
fn each_host_has_the_worker_cache_recorded_for_it_until_it_is_removed() {
    let scratch = Scratch::new("host-worker-cache");
    let places = scratch.places();
    let file = hosts_file(&places);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "m1 u@m1 10\n").unwrap();
    assert_eq!(worker_cache_gib(&places, LOCAL).unwrap(), 10);
    record(&worker_cache_dir(&places), LOCAL, 60).unwrap();
    record(&worker_cache_dir(&places), "m1", 25).unwrap();
    assert_eq!(worker_cache_gib(&places, LOCAL).unwrap(), 60);
    assert_eq!(worker_cache_gib(&places, "m1").unwrap(), 25);
    remove(&places, "m1").unwrap();
    assert_eq!(worker_cache_gib(&places, "m1").unwrap(), 10);
    assert_eq!(worker_cache_gib(&places, LOCAL).unwrap(), 60);
}

#[test]
fn a_worker_cache_no_larger_than_what_it_evicts_or_beyond_any_disk_is_refused() {
    assert!(parse_worker_cache("1").is_err());
    assert!(parse_worker_cache("17179869184").is_err());
    assert_eq!(parse_worker_cache("1048576").unwrap(), 1 << 20);
    assert!(parse_worker_cache("60GiB").is_err());
    assert_eq!(parse_worker_cache("2").unwrap(), 2);
}

#[test]
fn a_core_share_of_all_the_cores_reads() {
    assert_eq!(parse_core_share("100").unwrap(), 100);
}

#[test]
fn a_core_share_of_zero_is_refused() {
    assert!(parse_core_share("0").is_err());
}

#[test]
fn a_core_share_above_all_the_cores_reads() {
    assert_eq!(parse_core_share("129").unwrap(), 129);
}

#[test]
fn a_core_share_above_twice_the_cores_is_refused() {
    assert!(parse_core_share("201").is_err());
}

#[test]
fn a_core_share_with_a_percent_sign_is_refused() {
    assert!(parse_core_share("85%").is_err());
}

#[test]
fn a_core_share_in_words_is_refused() {
    assert!(parse_core_share("half").is_err());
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
