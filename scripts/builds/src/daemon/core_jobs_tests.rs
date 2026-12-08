use super::*;
use crate::reservations::WaitReason;
use crate::testing::Scratch;

/// A job that waits and a job that runs, both for one worktree, come out
/// with their builder, the waiting one first with how long it waited, what
/// it asks and what its latest look found on each host, the running one with
/// its host and cores.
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
        "normal\txcodebuild\t4\t2097152000\t0\t0\t\tbae's mac-1, step test\t/d/side-25\tm1,m2\tm1:memory:6442450944:1395864371,m2:cores:2097152000:9000000000\n",
    )
    .unwrap();
    let held = crate::reservations::Held {
        pid: pid as i32,
        id: format!("{pid}.1"),
        host: "m1".into(),
        cores: 2,
        uses: crate::reservations::Use::Run {
            memory: 4_404_019_200,
        },
        named: crate::reservations::Named::default(),
        what: "builds cargo test in /d/side-25".into(),
        worktree: Some("/d/side-25".into()),
        from: "`--cores 2`".into(),
        standing: crate::reservations::Standing::waits(crate::reservations::Priority::Normal),
        started: 100,
        lent: Vec::new(),
        back: Vec::new(),
        suspension: None,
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
                cores: 4,
                minutes: 3,
                looks: vec![
                    Look {
                        host: "m1".into(),
                        reason: WaitReason::Memory,
                        adds: 6_442_450_944,
                        left: 1_395_864_371,
                    },
                    Look {
                        host: "m2".into(),
                        reason: WaitReason::Cores,
                        adds: 2_097_152_000,
                        left: 9_000_000_000,
                    },
                ],
            },
            Step::Running {
                host: "m1".into(),
                cores: 2
            }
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
