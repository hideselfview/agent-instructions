use super::*;
use crate::host_display::parse;
use crate::lists::How;
use crate::lists::fixtures::{NOON, item, make_store, stamp};
use crate::lists::held::waits_on_open;
use crate::lists::question::Position;
use crate::testing::Scratch;
use std::cell::RefCell;

const WORKTREE: &str = "/d/bae-worktrees/side-1";

/// The lines a Mac with its lid open and its screen unlocked prints, with
/// loginwindow's low-memory panel on the screen when <panel> is set.
fn lines(panel: bool) -> String {
    format!(
        "lid=open\nscreen_locked=\"IOConsoleLocked\" = No \nfront_app=\"LSDisplayName\"=\"Terminal\" \"pid\"=43839 \nlogin_dialogs={}\nui_automation=This device DOES NOT REQUIRE user authentication to enable Automation Mode. \nalerts=\n",
        if panel { "392x458+261+433" } else { "" }
    )
}

/// What reading <lines> shows of host m1's dialogs.
fn shown(lines: &str) -> Vec<Observation> {
    let display = parse(lines).unwrap().unwrap();
    vec![Observation::of(
        "m1",
        &display.reasons(crate::host_display::Windows::default()),
    )]
}

fn build() -> HeldBuild {
    HeldBuild {
        host: "m1".to_string(),
        repo: "bae".to_string(),
        lane: "mac".to_string(),
        tree: "side-3".to_string(),
        step: "test".to_string(),
        worktree: Some(WORKTREE.to_string()),
    }
}

struct Demo {
    scratch: Scratch,
    notices: RefCell<Vec<Notice>>,
}

impl Demo {
    /// A store with one item that runs in the held build's worktree.
    fn new(name: &str) -> (Demo, Store, crate::lists::Id) {
        let scratch = Scratch::new(name);
        let store = make_store(&scratch.places(), &["bae"]);
        let id = store
            .write(&stamp(NOON), "start", |db| {
                let id = item(db, Vec::new());
                crate::lists::fixtures::run_on(db, id, "bae", "work");
                Ok(id)
            })
            .unwrap();
        let demo = Demo {
            scratch,
            notices: RefCell::new(Vec::new()),
        };
        (demo, store, id)
    }

    fn see(&self, observed: &[Observation], held: &[HeldBuild], at: i64) {
        let places = self.scratch.places();
        let loaded = crate::lists::store::load_all(&places).unwrap();
        reconcile(
            &places,
            &loaded,
            observed,
            Held::Every(held),
            at,
            &|notice| {
                self.notices.borrow_mut().push(notice.clone());
                Ok(())
            },
        )
        .unwrap();
    }
}

/// The dialog's reading gives a notification that names the host, the dialog
/// and the step that waits, and one question, first on the stack, that the
/// held build's item waits on; the dialog's end closes the question with its
/// time, and the item waits on nothing.
#[test]
fn a_dialog_over_a_held_step_notifies_and_asks_until_it_ends() {
    let (demo, store, id) = Demo::new("dialog-appears-and-ends");
    let at = NOON + 100;
    let held = [build()];
    demo.see(&shown(&lines(true)), &held, at);

    let notices = demo.notices.borrow().clone();
    assert_eq!(notices.len(), 1);
    let text = format!("{} {}", notices[0].title, notices[0].text);
    for named in ["host m1", "a dialog of loginwindow", "step test", "bae"] {
        assert!(text.contains(named), "{named} is not in {text}");
    }
    let lists = store.load().unwrap();
    let [question] = lists.questions.as_slice() else {
        panic!("one question: {:?}", lists.questions);
    };
    assert_eq!(question.kind, QuestionKind::YourStep);
    assert!(matches!(
        question.placed.as_ref().map(|placed| placed.at),
        Some(Position::First { .. })
    ));
    for named in ["host m1", "a dialog of loginwindow", "step test"] {
        assert!(
            question.details.contains(named),
            "{named}: {}",
            question.details
        );
    }
    let item = lists.item(id).unwrap();
    assert_eq!(item.waits, [Wait::Question(question.id)]);
    assert!(waits_on_open(&lists, item));

    // The dialog ends: its question closes with the time, and the item's
    // wait is met.
    let ended = at + 3600;
    demo.see(&shown(&lines(false)), &[], ended);
    let lists = store.load().unwrap();
    assert!(lists.questions.is_empty());
    let closed = lists.closed_record(question.id).expect("it closed");
    assert_eq!(
        closed.how,
        How::Done(format!(
            "the dialog on host m1 ended at {}",
            crate::text::local_second(ended)
        ))
    );
    assert!(!waits_on_open(&lists, lists.item(id).unwrap()));
    assert_eq!(demo.notices.borrow().len(), 1, "the end notifies nothing");
}

/// Readings every minute notify once; the notification repeats every five
/// minutes while the dialog stands, and the question stays one.
#[test]
fn a_dialog_that_stands_notifies_again_every_five_minutes() {
    let (demo, store, _) = Demo::new("dialog-repeats");
    let held = [build()];
    let panel = shown(&lines(true));
    let at = NOON + 100;
    demo.see(&panel, &held, at);
    demo.see(&panel, &held, at + 60);
    demo.see(&panel, &held, at + 299);
    assert_eq!(demo.notices.borrow().len(), 1);
    demo.see(&panel, &held, at + 300);
    assert_eq!(demo.notices.borrow().len(), 2);
    demo.see(&panel, &held, at + 359);
    assert_eq!(demo.notices.borrow().len(), 2);
    assert_eq!(store.load().unwrap().questions.len(), 1);
}

/// A reading of a host with no dialog writes nothing to a store that has no
/// question for it.
#[test]
fn a_host_with_no_dialog_and_no_question_writes_nothing() {
    let (demo, store, _) = Demo::new("dialog-no-write");
    let before = store.revision().unwrap();
    demo.see(&shown(&lines(false)), &[], NOON + 100);
    assert_eq!(store.revision().unwrap(), before);
}

/// A dialog with no held step, and a host whose reading names no dialog,
/// ask and notify nothing.
#[test]
fn a_dialog_that_holds_no_step_tells_nobody() {
    let (demo, store, _) = Demo::new("dialog-without-a-hold");
    demo.see(&shown(&lines(true)), &[], NOON + 100);
    demo.see(&shown(&lines(false)), &[build()], NOON + 160);
    assert!(demo.notices.borrow().is_empty());
    assert!(store.load().unwrap().questions.is_empty());
}

/// A system alert in front of every app is a dialog too, and a build whose
/// worktree no item runs in still puts the question on the stack, blocking
/// nothing.
#[test]
fn an_alert_with_no_item_for_the_build_still_asks() {
    let (demo, store, id) = Demo::new("dialog-alert-no-item");
    let alert = "lid=open\nscreen_locked=\"IOConsoleLocked\" = No \nfront_app=\"UserNotificationCenter\" ASN:0x0-0x1a01a: (in front) pid = 812 \nlogin_dialogs=\nui_automation=This device DOES NOT REQUIRE user authentication to enable Automation Mode. \nalerts=UserNotificationCenter:812 \n";
    let mut elsewhere = build();
    elsewhere.worktree = Some("/d/other".to_string());
    demo.see(&shown(alert), &[elsewhere], NOON + 100);
    let lists = store.load().unwrap();
    let [question] = lists.questions.as_slice() else {
        panic!("one question: {:?}", lists.questions);
    };
    assert!(question.blocks_nothing.is_some());
    assert!(lists.item(id).unwrap().waits.is_empty());
    assert!(
        demo.notices.borrow()[0]
            .text
            .contains("UserNotificationCenter")
    );
}

/// A build that leaves the host stops its item's wait on the question, which
/// stays open while the dialog stands.
#[test]
fn a_build_that_leaves_the_host_stops_its_items_wait_on_the_dialog() {
    let (demo, store, id) = Demo::new("dialog-build-leaves");
    demo.see(&shown(&lines(true)), &[build()], NOON + 100);
    assert!(!store.load().unwrap().item(id).unwrap().waits.is_empty());

    release(&demo.scratch.places(), &build(), NOON + 200).unwrap();
    let lists = store.load().unwrap();
    assert!(lists.item(id).unwrap().waits.is_empty());
    let [question] = lists.questions.as_slice() else {
        panic!("the dialog still stands: {:?}", lists.questions);
    };
    assert!(
        !question.details.contains("step test"),
        "the question no longer names the build that left: {}",
        question.details
    );
}

/// Readings that find the dialog as the stack already says, and readings of
/// a host with no dialog and no question, write nothing to the store.
#[test]
fn a_reading_that_changes_nothing_writes_nothing() {
    let (demo, store, _) = Demo::new("dialog-quiet");
    let held = [build()];
    let at = NOON + 100;
    demo.see(&shown(&lines(true)), &held, at);
    let asked = store.revision().unwrap();
    demo.see(&shown(&lines(true)), &held, at + 2);
    assert_eq!(
        store.revision().unwrap(),
        asked,
        "the same dialog wrote again"
    );
    demo.see(&shown(&lines(false)), &[], at + 4);
    let ended = store.revision().unwrap();
    assert_ne!(ended, asked, "the dialog's end closes its question");
    demo.see(&shown(&lines(false)), &[], at + 6);
    assert_eq!(store.revision().unwrap(), ended, "no dialog wrote again");
}

/// A held build's own reading of a standing dialog leaves the question that
/// a reading of every held step wrote as it is, since it knows only its own
/// step.
#[test]
fn a_builds_own_reading_leaves_the_question_of_every_held_build() {
    let (demo, store, _) = Demo::new("dialog-own-reading");
    let other = HeldBuild {
        tree: "side-4".to_string(),
        worktree: None,
        ..build()
    };
    let every = [build(), other];
    let at = NOON + 100;
    demo.see(&shown(&lines(true)), &every, at);
    let asked = store.revision().unwrap();
    let details = store.load().unwrap().questions[0].details.clone();
    assert!(details.contains("side-4"), "{details}");
    let places = demo.scratch.places();
    let loaded = crate::lists::store::load_all(&places).unwrap();
    reconcile(
        &places,
        &loaded,
        &shown(&lines(true)),
        Held::Own(&every[0]),
        at + 2,
        &|_| Ok(()),
    )
    .unwrap();
    assert_eq!(store.revision().unwrap(), asked, "the own reading wrote");
    assert_eq!(store.load().unwrap().questions[0].details, details);
}

/// A reading of every dialog with the scheduler's queue as recorded, which
/// holds one action that asks for a display.
fn see_queue(demo: &Demo, observed: &[Observation], answer: &str, at: i64) {
    let waiting = crate::nativelink_queue::parse(answer)
        .unwrap()
        .iter()
        .filter(|action| action.asks_for_display())
        .count();
    let places = demo.scratch.places();
    let loaded = crate::lists::store::load_all(&places).unwrap();
    reconcile(
        &places,
        &loaded,
        observed,
        Held::Queued(waiting),
        at,
        &|notice| {
            demo.notices.borrow_mut().push(notice.clone());
            Ok(())
        },
    )
    .unwrap();
}

/// A dialog on a Mac while an action that asks for a display waits in the
/// queue notifies the person and puts one question first on the stack of
/// each project, blocking nothing, since the queue names no item; the
/// dialog's end closes each. A queue with no such action asks nothing.
#[test]
fn a_dialog_over_a_queued_display_action_asks_each_project() {
    let (demo, store, id) = Demo::new("dialog-queued");
    let other = crate::lists::fixtures::make_store_named(&demo.scratch.places(), "other", &["web"]);
    let answer = crate::nativelink_queue::tests::ANSWER;
    let at = NOON + 100;
    let no_display = answer.replace("\"display\":\"1\",", "");
    see_queue(&demo, &shown(&lines(true)), &no_display, at);
    assert!(demo.notices.borrow().is_empty());
    assert!(store.load().unwrap().questions.is_empty());

    see_queue(&demo, &shown(&lines(true)), answer, at);
    let notices = demo.notices.borrow().clone();
    assert_eq!(notices.len(), 1);
    assert!(
        notices[0]
            .text
            .contains("1 action that asks for a display, in NativeLink's queue"),
        "{}",
        notices[0].text
    );
    for store in [&store, &other] {
        let lists = store.load().unwrap();
        let [question] = lists.questions.as_slice() else {
            panic!("one question: {:?}", lists.questions);
        };
        assert_eq!(question.kind, QuestionKind::YourStep);
        assert!(matches!(
            question.placed.as_ref().map(|placed| placed.at),
            Some(Position::First { .. })
        ));
        assert!(question.blocks_nothing.is_some());
        for named in [
            "host m1",
            "a dialog of loginwindow",
            "display worker takes no action",
            "1 action that asks for a display",
        ] {
            assert!(
                question.details.contains(named),
                "{named}: {}",
                question.details
            );
        }
    }
    assert!(store.load().unwrap().item(id).unwrap().waits.is_empty());

    // The same reading writes nothing again; the dialog's end closes both.
    let asked = store.revision().unwrap();
    see_queue(&demo, &shown(&lines(true)), answer, at + 60);
    assert_eq!(store.revision().unwrap(), asked);
    see_queue(&demo, &shown(&lines(false)), answer, at + 120);
    assert!(store.load().unwrap().questions.is_empty());
    assert!(other.load().unwrap().questions.is_empty());
    assert_eq!(demo.notices.borrow().len(), 1);
}
