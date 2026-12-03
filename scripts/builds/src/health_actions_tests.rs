use super::*;
use crate::health::{Advice, FindingKind};

fn because(cause: Cause) -> Finding {
    Finding::because(FindingKind::Still, Advice::said("row".to_string()), cause)
}

fn unstarted(rank: usize, blocks: usize) -> Finding {
    because(Cause::Unstarted {
        project: "bae".to_string(),
        item: format!("#{}", rank + 10),
        rank,
        blocks,
    })
}

#[test]
fn each_kind_of_step_is_one_line_with_its_count_and_names() {
    let mut findings = vec![
        because(Cause::ReadyToLand {
            worktree: "bae/side-2".to_string(),
        }),
        because(Cause::ReadyToLand {
            worktree: "bae/side-1".to_string(),
        }),
        because(Cause::MustFix {
            worktree: "bae/side-3".to_string(),
            confirmed: 70,
        }),
        because(Cause::JudgeWaits { findings: 13 }),
        because(Cause::JudgeWaits { findings: 2 }),
    ];
    findings.extend((0..24).map(|rank| unstarted(rank, if rank == 5 { 4 } else { 0 })));
    assert_eq!(
        lines(&findings),
        [
            "reviewed and ready to land (2): bae/side-1, bae/side-2",
            "agent must fix confirmed findings (1): bae/side-3 (70)",
            "findings wait for the judge or coordinator: 15 findings in 2 reviews",
            "ready with no agent: 24 items; first in queue order: #10, #11, #12",
            "items that block others (1): #15 blocks 4 items",
        ]
    );
}

#[test]
fn a_finding_with_no_cause_keeps_its_own_line_before_the_kinds() {
    let plain = Finding::new(FindingKind::Disk, Advice::said("disk: low".to_string()));
    assert_eq!(
        lines(&[unstarted(0, 0), plain]),
        [
            "disk: low",
            "ready with no agent: 1 item; first in queue order: #10"
        ]
    );
}
