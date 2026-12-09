use super::*;
use crate::claim::cmd_note;
use crate::lists::fixtures::{NOON, item, question, stamp};
use crate::lists::item_fixtures::{Demo, demo, refusal};
use crate::lists::{How, Running};

fn args(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|p| p.to_string()).collect()
}

fn running_in_db(db: &rusqlite::Connection, id: crate::lists::Id, worktree: &str) {
    crate::lists::running::start(
        db,
        &[id],
        &[Running {
            worktree: worktree.into(),
            branch: "work".into(),
            brief: "b.md".into(),
            since: stamp(NOON),
            tier: crate::model_tier::Tier::Implementation,
        }],
    )
    .unwrap();
}

/// Starts an item running in <top> that waits on <waits>, in the demo store.
fn start(
    demo: &Demo,
    top: &std::path::Path,
    waits: impl FnOnce(&rusqlite::Connection) -> Vec<Wait>,
) {
    demo.store
        .write(&stamp(NOON), "start", |db| {
            let waits = waits(db);
            let id = item(db, waits);
            running_in_db(db, id, &top.display().to_string());
            Ok(())
        })
        .unwrap();
}

fn held(demo: &Demo, top: &std::path::Path) -> Result<()> {
    cmd_note(
        &demo.tool.places,
        &crate::args::Args::of(
            crate::command::Command::Note,
            &args(&[
                &top.display().to_string(),
                "--state",
                "held",
                "waits on the lock",
            ]),
        )
        .unwrap(),
        NOON,
    )
}

fn claim_of(top: &std::path::Path) -> Claim {
    Claim::read(&Checkout::at(top).unwrap().unwrap().claim_file())
        .unwrap()
        .unwrap()
}

#[test]
fn a_hold_is_refused_while_nothing_runs_in_the_worktree() {
    let demo = demo("held-nothing");
    let top = demo.add_side(1, "agent", "work");
    let fault = refusal(held(&demo, &top));
    assert!(
        fault.contains("runs no item") && fault.contains("builds item wait N --on REF"),
        "{fault}"
    );
    assert!(claim_of(&top).note.is_none());
}

#[test]
fn a_hold_is_refused_for_an_item_that_waits_on_nothing() {
    let demo = demo("held-no-wait");
    let top = demo.add_side(1, "agent", "work");
    start(&demo, &top, |_| Vec::new());
    let fault = refusal(held(&demo, &top));
    assert!(fault.contains("waits on nothing open"), "{fault}");
}

#[test]
fn a_hold_is_refused_for_an_item_whose_question_closed() {
    let demo = demo("held-closed");
    let top = demo.add_side(1, "agent", "work");
    start(&demo, &top, |db| {
        let q = question(db);
        crate::lists::record::close(db, q, How::Done("shown".into()), &stamp(NOON)).unwrap();
        vec![Wait::Question(q)]
    });
    assert!(refusal(held(&demo, &top)).contains("waits on nothing open"));
}

#[test]
fn a_hold_on_an_open_question_or_condition_is_taken() {
    let first = demo("held-open");
    let top = first.add_side(1, "agent", "work");
    start(&first, &top, |db| vec![Wait::Question(question(db))]);
    held(&first, &top).unwrap();
    assert_eq!(claim_of(&top).state(), Some("held"));

    let other = demo("held-condition");
    let top = other.add_side(1, "agent", "work");
    start(&other, &top, |_| {
        vec![Wait::condition(
            "the screen is unlocked",
            crate::lists::Ender::Coordinator,
        )]
    });
    held(&other, &top).unwrap();
}

#[test]
fn other_states_need_no_wait() {
    let demo = demo("held-other-states");
    let top = demo.add_side(1, "agent", "work");
    cmd_note(
        &demo.tool.places,
        &crate::args::Args::of(
            crate::command::Command::Note,
            &args(&[
                &top.display().to_string(),
                "--state",
                "winding-down",
                "last item",
            ]),
        )
        .unwrap(),
        NOON,
    )
    .unwrap();
}

#[test]
fn noting_a_worktree_held_and_then_not_held_keeps_a_held_span_on_its_items() {
    use crate::lists::{Span, SpanKind};
    let demo = demo("held-span");
    let top = demo.add_side(1, "agent", "work");
    start(&demo, &top, |db| vec![Wait::Question(question(db))]);
    let top_arg = top.display().to_string();
    for (words, at) in [
        (vec!["--state", "held", "waits on the lock"], NOON + 100),
        (vec!["--state", "held", "still waits"], NOON + 200),
        (vec!["back at work"], NOON + 300),
    ] {
        let mut note = vec![top_arg.as_str()];
        note.extend(words);
        cmd_note(
            &demo.tool.places,
            &crate::args::Args::of(crate::command::Command::Note, &args(&note)).unwrap(),
            at,
        )
        .unwrap();
    }
    assert_eq!(
        demo.store.load().unwrap().items[0].spans,
        [
            Span {
                kind: SpanKind::Held,
                since: NOON + 100,
                ended: Some(NOON + 300),
            },
            Span {
                kind: SpanKind::Waiting,
                since: NOON,
                ended: None,
            },
        ]
    );
    assert_eq!(claim_of(&top).note_text(), Some("back at work"));
}

fn take_held(demo: &Demo, id: &str, top: &std::path::Path, extra: &[&str]) -> Result<()> {
    let brief = demo.brief("brief.md");
    let top = top.display().to_string();
    let mut args = vec![
        "take",
        id,
        "--worktree",
        &top,
        "--branch",
        "work",
        "--brief",
        &brief,
    ];
    args.extend_from_slice(extra);
    crate::lists::item_words(
        &demo.tool,
        &crate::testing::no_ssh(),
        &crate::lists::item_fixtures::words(&args),
    )
}

#[test]
fn held_takes_only_an_item_that_waits_on_something_open() {
    let demo = demo("held-take-nothing");
    let top = demo.add_side(1, "agent", "work");
    demo.store
        .write(&stamp(NOON), "item", |db| {
            item(db, Vec::new());
            Ok(())
        })
        .unwrap();
    let fault = refusal(take_held(&demo, "1", &top, &["--held", "why"]));
    assert!(fault.contains("waits on nothing open"), "{fault}");
    assert!(claim_of(&top).note.is_none());
}
