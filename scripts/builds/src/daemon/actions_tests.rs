use super::*;

/// What the 1.9.4 scheduler's admin endpoints answered at one moment on
/// 2026-12-10, while bae's builds filled every slot of both Macs' workers:
/// its workers, and its queue of one action.
const WORKERS: &str = include_str!("../../nativelink/admin-workers-busy.json");
const QUEUED: &str = include_str!("../../nativelink/admin-demand-busy.json");

/// When the queue's action had waited 2.5 s.
const NOW_MS: u64 = 1_796_933_995_768;

/// A run of <command> in <checkout> for <project>, whose event file says
/// <events>.
fn run(
    checkout: &str,
    project: Option<&str>,
    command: &str,
    events: std::result::Result<Option<Progress>, String>,
) -> Running {
    Running {
        owner: crate::bazel::Owner {
            run: "1-1".into(),
            checkout: checkout.into(),
            repo: Some("bae".into()),
            project: project.map(str::to_string),
            claim: None,
            agent: None,
            command: command.into(),
        },
        events,
    }
}

fn reading() -> Reading {
    Reading {
        workers: Ok(crate::nativelink_workers::parse(WORKERS).unwrap()),
        queued: Ok(crate::nativelink_queue::parse(QUEUED).unwrap()),
        invocations: Ok((Vec::new(), Vec::new())),
    }
}

/// The recorded answers read as each worker's slots and the counted
/// resources its actions hold, this Mac's first, and the one queued action
/// with what it asks for, its priority and how long it waited.
#[test]
fn the_recorded_answers_read_as_each_workers_slots_and_the_queue() {
    let page = page(&reading(), NOW_MS);
    let worker = |name: &str, slots, running, held: &[&str]| WorkerRow {
        name: name.to_string(),
        slots,
        running,
        draining: false,
        held: held.iter().map(|held| held.to_string()).collect(),
    };
    assert_eq!(
        page.workers,
        vec![
            worker("local", 10, 10, &["10 of 10 cores", "0 of 1 simulator"]),
            worker("local-display", 1, 1, &["1 of 4 cores", "1 of 1 display"]),
            worker("m1", 7, 7, &["7 of 7 cores"]),
            worker("m1-display", 1, 0, &["0 of 3 cores", "0 of 1 display"]),
        ]
    );
    assert_eq!(
        page.waiting,
        vec![WaitingRow {
            asks: "1 core, pool main".to_string(),
            properties: "OSFamily=macos, cpu_arch=arm64, cpu_count=1, pool=main, xcode_build=27B52"
                .to_string(),
            priority: "normal".to_string(),
            count: 1,
            waited_ms: 2_500,
        }]
    );
    assert!(page.invocations.is_empty() && page.errors.is_empty());
}

/// The queue recorded while a display action waited reads as one row for
/// each request: the person's two actions that ask for one core together,
/// with the longer wait, then the display action, then an action that asks
/// for nothing counted at a priority builds never passes, which shows as its
/// number.
#[test]
fn the_queue_reads_as_one_row_for_each_request() {
    let mut queued =
        crate::nativelink_queue::parse(crate::nativelink_queue::tests::ANSWER).unwrap();
    queued[3].priority = 100;
    let reading = Reading {
        queued: Ok(queued),
        ..reading()
    };
    let rows: Vec<(String, String, usize, u64)> = page(&reading, NOW_MS)
        .waiting
        .into_iter()
        .map(|row| (row.priority, row.asks, row.count, row.waited_ms))
        .collect();
    let row = |priority: &str, asks: &str, count, queued_since_ms: u64| {
        (
            priority.to_string(),
            asks.to_string(),
            count,
            NOW_MS - queued_since_ms,
        )
    };
    assert_eq!(
        rows,
        vec![
            row("commit", "1 core", 2, 1_796_930_055_855),
            row("normal", "1 core, 1 display", 1, 1_796_930_064_469),
            row("100", "", 1, 1_796_930_062_648),
        ]
    );
}

/// Each invocation's row names its project, its worktree, its command and
/// what Bazel's events say of it, by project and then worktree; a folder
/// that names no owner, an event file that cannot be read and a part the
/// daemon could not read each show as an error while the rest shows.
#[test]
fn the_invocations_name_their_project_worktree_and_command() {
    let progress = Progress {
        targets: 2,
        targets_done: 1,
        actions: Some((10, 40)),
        open: vec!["//c:d".to_string()],
        ..Progress::default()
    };
    let reading = Reading {
        workers: Err("connecting: refused".to_string()),
        invocations: Ok((
            vec![
                run(
                    "/w/bae-worktrees/side-2",
                    Some("bae"),
                    "test //a:b",
                    Ok(Some(progress.clone())),
                ),
                run("/w/agent-instructions", None, "build //...", Ok(None)),
                run(
                    "/w/bae-worktrees/side-1",
                    Some("bae"),
                    "build //c",
                    Err("Bazel's event 3 is not JSON".to_string()),
                ),
            ],
            vec!["reading /v/.invocations/x: EOF".to_string()],
        )),
        ..reading()
    };
    let page = page(&reading, NOW_MS);
    let rows: Vec<(Option<&str>, &str, &str, Option<&Progress>)> = page
        .invocations
        .iter()
        .map(|row| {
            (
                row.project.as_deref(),
                row.agent.as_str(),
                row.command.as_str(),
                row.progress.as_ref(),
            )
        })
        .collect();
    assert_eq!(
        rows,
        vec![
            (None, "agent-instructions", "build //...", None),
            (Some("bae"), "side-1", "build //c", None),
            (Some("bae"), "side-2", "test //a:b", Some(&progress)),
        ]
    );
    assert!(page.workers.is_empty());
    assert_eq!(page.waiting.len(), 1);
    assert_eq!(
        page.errors,
        vec![
            "NativeLink's workers: connecting: refused".to_string(),
            "Bazel's events of the run in /w/bae-worktrees/side-1: Bazel's event 3 is not JSON"
                .to_string(),
            "reading /v/.invocations/x: EOF".to_string(),
        ]
    );
}
