use super::*;

fn m1() -> Host {
    Host {
        name: "m1".to_string(),
        target: Some("u@m1".to_string()),
        cores: 10,
    }
}

fn scan(ps: &str, jobs: Vec<JobRun>) -> std::result::Result<Scan, String> {
    Ok(Scan {
        uid: 501,
        active: Default::default(),
        at: 0,
        rows: crate::host_scan::parse_ps(ps).unwrap(),
        detached: Default::default(),
        jobs,
        sccache: Ok(None),
        display: Ok(None),
        here: Default::default(),
    })
}

/// This Mac's processes under launchd: the tools whose caller is gone, and
/// the processes that run there on purpose or belong to another user.
const HERE: &str = "    1     0     0   0.0   1:00.00 9-00:00:00 S /sbin/launchd\n\
  300     1   501   0.0   0:01.00 2-07:16:47 S /usr/bin/git -C /tmp/builds-test-1/demo-worktrees/side-1 -c x commit\n\
  301   300   501   0.0   0:01.00 2-07:16:47 S /usr/bin/vim .git/COMMIT_EDITMSG\n\
  304     1   501   0.0   0:01.00 1-06:22:49 S /Users/x/.cargo/bin/sccache\n\
  305     1   501   0.0   0:01.00 1-06:22:49 S git fsmonitor--daemon run\n\
  306     1   501   0.0   0:01.00    00:30 S cargo test\n\
  307     1   501   0.0   0:01.00    40:00 S builds land side-3\n\
  308     1   501   0.0   0:01.00    40:00 S ssh -o BatchMode=yes -o ConnectTimeout=10 u@m1 sh -c x\n\
  309     1     0   0.0   0:01.00    40:00 S cargo test\n\
  310     1   501   0.0   0:01.00    40:00 S /Applications/Safari.app/Contents/MacOS/Safari\n\
  311     1   501   0.0   0:01.00    40:00 S /x/dev/bae-worktrees/side-2/target/debug/deps/bae_views-0123456789abcdef\n\
  313     1   501   0.0   0:00.00    40:00 Z cargo test\n";

/// The orphans among each host's processes, and the jobs whose caller on
/// this Mac is gone; a job whose caller runs is none.
#[test]
fn finds_the_processes_whose_caller_is_gone() {
    // A microsecond before the reading: the clock can read the same time
    // twice, and a claim made at the reading's time counts as running.
    let made = crate::job_claim::now_nanos() - 1_000;
    let holders = Holders::read().unwrap();
    let job = |caller: u32, leader: i32| JobRun {
        worktree: "/Users/u/dev/bae-worktrees/remote-side-5".to_string(),
        leader,
        run: format!("{caller}-{made}"),
    };
    let gone = job(999_999, 6000);
    let scans = vec![
        (Host::local(), scan(HERE, Vec::new())),
        (
            m1(),
            scan(
                "6000 5999 502 0.0 0:01.00 40:00 S cargo test\n",
                vec![gone.clone(), job(std::process::id(), 6001)],
            ),
        ),
    ];
    let found = find(&scans, &holders);
    let shown: Vec<(String, bool)> = found
        .iter()
        .map(|orphan| (orphan.host.name.clone(), orphan.stop_script().is_some()))
        .collect();
    assert_eq!(
        shown,
        [
            ("local".to_string(), true),
            ("local".to_string(), false),
            ("local".to_string(), true),
            ("local".to_string(), true),
            ("m1".to_string(), true),
        ]
    );
    assert_eq!(
        found[4].kind,
        Kind::Job {
            job: gone,
            caller: 999_999
        }
    );
}

#[test]
fn a_process_that_ignores_sigterm_remains_in_health() {
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};
    let mut child = Command::new("sh")
        .args(["-c", "trap '' TERM; echo ready; read line"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut ready = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut ready)
        .unwrap();
    assert_eq!(ready.trim(), "ready");
    let pid = child.id();
    let rows =
        crate::host_scan::parse_ps(&format!("{pid} 1 501 0.0 0:00 40:00 S cargo test")).unwrap();
    let orphan = Orphan {
        host: Host::local(),
        kind: Kind::Process {
            row: rows[0].clone(),
            tree: vec![pid as i32],
            stops: true,
        },
    };
    let output = Command::new("sh")
        .args(["-c", &orphan.stop_script().unwrap()])
        .output()
        .unwrap();
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        format!("{pid} still runs after SIGTERM\n")
    );
}

/// A process that builds detached has a record, so health leaves it alone,
/// with what runs under it, though no list names its command line.
#[test]
fn a_process_builds_detached_is_no_orphan_whatever_its_command_line() {
    let text = "uid=501\nnow=1000000\n\
        detached={\"pid\":300,\"started\":999880,\"purpose\":\"check out a commit\",\"caller\":{\"pid\":200,\"command\":\"builds app-build demo work\"}}\n\
        ps_follows=1\n\
        300 1 501 0.0 0:01.00 02:00 S git -C /w checkout -q --detach abc\n\
        301 300 501 0.0 0:01.00 02:00 S sh .git/hooks/post-checkout\n\
        302 1 501 0.0 0:01.00 02:00 S git -C /w status";
    let scan = crate::host_scan::parse(text, &[]).unwrap();
    let pids: Vec<i32> = find(&[(Host::local(), Ok(scan))], &Holders::read().unwrap())
        .iter()
        .filter_map(|orphan| match &orphan.kind {
            Kind::Process { row, .. } => Some(row.pid),
            Kind::Job { .. } => None,
        })
        .collect();
    assert_eq!(pids, [302]);
}
