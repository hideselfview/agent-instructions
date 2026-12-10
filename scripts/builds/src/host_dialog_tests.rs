use super::*;
use crate::host_display::parse;
use crate::lists::fixtures::{NOON, item, make_store, stamp};
use crate::lists::question::Position;
use crate::testing::Scratch;
use std::cell::RefCell;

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

struct Demo {
    scratch: Scratch,
    notices: RefCell<Vec<Notice>>,
}

impl Demo {
    /// A store with one item.
    fn new(name: &str) -> (Demo, Store, crate::lists::Id) {
        let scratch = Scratch::new(name);
        let store = make_store(&scratch.places(), &["bae"]);
        let id = store
            .write(&stamp(NOON), "start", |db| Ok(item(db, Vec::new())))
            .unwrap();
        let demo = Demo {
            scratch,
            notices: RefCell::new(Vec::new()),
        };
        (demo, store, id)
    }

    /// A reading of <observed> while <waiting> actions that ask for a
    /// display wait in the queue.
    fn see(&self, observed: &[Observation], waiting: usize, at: i64) {
        let places = self.scratch.places();
        let loaded = crate::lists::store::load_all(&places).unwrap();
        reconcile(&places, &loaded, observed, waiting, at, &|notice| {
            self.notices.borrow_mut().push(notice.clone());
            Ok(())
        })
        .unwrap();
    }
}

/// Readings every minute notify once; the notification repeats every five
/// minutes while the dialog stands, and the question stays one.
#[test]
fn a_dialog_that_stands_notifies_again_every_five_minutes() {
    let (demo, store, _) = Demo::new("dialog-repeats");
    let panel = shown(&lines(true));
    let at = NOON + 100;
    demo.see(&panel, 1, at);
    demo.see(&panel, 1, at + 60);
    demo.see(&panel, 1, at + 299);
    assert_eq!(demo.notices.borrow().len(), 1);
    demo.see(&panel, 1, at + 300);
    assert_eq!(demo.notices.borrow().len(), 2);
    demo.see(&panel, 1, at + 359);
    assert_eq!(demo.notices.borrow().len(), 2);
    assert_eq!(store.load().unwrap().questions.len(), 1);
}

/// A reading of a host with no dialog writes nothing to a store that has no
/// question for it.
#[test]
fn a_host_with_no_dialog_and_no_question_writes_nothing() {
    let (demo, store, _) = Demo::new("dialog-no-write");
    let before = store.revision().unwrap();
    demo.see(&shown(&lines(false)), 0, NOON + 100);
    assert_eq!(store.revision().unwrap(), before);
}

/// A dialog while no action asks for a display, and a host whose reading
/// names no dialog while one does, ask and notify nothing.
#[test]
fn a_dialog_that_holds_no_action_tells_nobody() {
    let (demo, store, _) = Demo::new("dialog-without-a-hold");
    demo.see(&shown(&lines(true)), 0, NOON + 100);
    demo.see(&shown(&lines(false)), 1, NOON + 160);
    assert!(demo.notices.borrow().is_empty());
    assert!(store.load().unwrap().questions.is_empty());
}

/// A system alert in front of every app is a dialog too.
#[test]
fn an_alert_in_front_of_the_apps_asks_too() {
    let (demo, store, _) = Demo::new("dialog-alert");
    let alert = "lid=open\nscreen_locked=\"IOConsoleLocked\" = No \nfront_app=\"UserNotificationCenter\" ASN:0x0-0x1a01a: (in front) pid = 812 \nlogin_dialogs=\nui_automation=This device DOES NOT REQUIRE user authentication to enable Automation Mode. \nalerts=UserNotificationCenter:812 \n";
    demo.see(&shown(alert), 1, NOON + 100);
    assert_eq!(store.load().unwrap().questions.len(), 1);
    assert!(
        demo.notices.borrow()[0]
            .text
            .contains("UserNotificationCenter")
    );
}

/// Readings that find the dialog as the stack already says, and readings of
/// a host with no dialog and no question, write nothing to the store.
#[test]
fn a_reading_that_changes_nothing_writes_nothing() {
    let (demo, store, _) = Demo::new("dialog-quiet");
    let at = NOON + 100;
    demo.see(&shown(&lines(true)), 1, at);
    let asked = store.revision().unwrap();
    demo.see(&shown(&lines(true)), 1, at + 2);
    assert_eq!(
        store.revision().unwrap(),
        asked,
        "the same dialog wrote again"
    );
    demo.see(&shown(&lines(false)), 0, at + 4);
    let ended = store.revision().unwrap();
    assert_ne!(ended, asked, "the dialog's end closes its question");
    demo.see(&shown(&lines(false)), 0, at + 6);
    assert_eq!(store.revision().unwrap(), ended, "no dialog wrote again");
}

/// A reading of every dialog with the scheduler's queue as recorded, which
/// holds one action that asks for a display.
fn see_queue(demo: &Demo, observed: &[Observation], answer: &str, at: i64) {
    let waiting = crate::nativelink_queue::parse(answer)
        .unwrap()
        .iter()
        .filter(|action| action.asks_for_display())
        .count();
    demo.see(observed, waiting, at);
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
