use super::*;
use crate::reservations::WaitReason;
use crate::testing::Scratch;

/// A job that waits and a job that runs, both for one worktree, come out
/// with their builder, the waiting one first with how long it waited, what
/// it asks and what its latest look found on each host, the running one with
/// its host.
#[test]
fn a_waiting_job_and_a_running_job_name_their_builder_and_their_step() {
    let scratch = Scratch::new("core-jobs");
    let places = scratch.places();
    let dir = crate::reservations::dir_of(&places);
    std::fs::create_dir_all(&dir).unwrap();
    let pid = std::process::id();
    let now: u128 = 1_790_000_000_000_000_000;
    let joined = now - 3 * 60_000_000_000;
    std::fs::write(
        dir.join(format!("waiting.{joined:040}.{pid}.0")),
        "normal\txcodebuild\t0\t0\texclusive\tbae's mac-1, step test\t/d/side-25\tm1,m2\tm1:windows,m2:line\n",
    )
    .unwrap();
    let held = crate::reservations::Held {
        pid: pid as i32,
        id: format!("{pid}.1"),
        host: "m1".into(),
        uses: crate::reservations::Use::Run,
        named: crate::reservations::Named::default(),
        what: "builds cargo test in /d/side-25".into(),
        worktree: Some("/d/side-25".into()),
        standing: crate::reservations::Standing::waits(crate::reservations::Priority::Normal),
        started: 100,
    };
    std::fs::write(dir.join(format!("reserved.{}", held.id)), held.record()).unwrap();
    let ledger = crate::reservations::read(&places).unwrap();
    let running = Running::from([(
        "/d/side-25".to_string(),
        RunningItem {
            branch: "lightbox-no-toolbar".into(),
            title: "Lightbox without a toolbar".into(),
        },
    )]);
    let listed = jobs(&ledger, &running, now);
    let steps: Vec<Step> = listed.iter().map(|job| job.step.clone()).collect();
    assert_eq!(
        steps,
        [
            Step::Waiting {
                hosts: vec!["m1".into(), "m2".into()],
                minutes: 3,
                looks: vec![
                    Look {
                        host: "m1".into(),
                        reason: WaitReason::Windows,
                    },
                    Look {
                        host: "m2".into(),
                        reason: WaitReason::Line,
                    },
                ],
            },
            Step::Running { host: "m1".into() }
        ]
    );
    for job in &listed {
        let builder = job.builder.as_ref().unwrap();
        let item = builder.item.as_ref().unwrap();
        assert_eq!(
            (
                builder.worktree.as_str(),
                item.title.as_str(),
                item.branch.as_str()
            ),
            (
                "side-25",
                "Lightbox without a toolbar",
                "lightbox-no-toolbar"
            )
        );
    }
}
