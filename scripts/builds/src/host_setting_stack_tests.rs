use super::*;
use crate::host_installed::{Installed, MacInstalled};
use crate::lists::How;
use crate::lists::fixtures::{NOON, make_store};
use crate::lists::question::Position;
use crate::testing::Scratch;
use crate::ui_test_settings::UiTestSettings;

fn read(host: &str, missing: Vec<Setting>) -> HostInstalled {
    HostInstalled {
        host: host.to_string(),
        read: Ok(Installed {
            builds: None,
            mac: Some(MacInstalled {
                ui_tests: UiTestSettings {
                    user: "dev".to_string(),
                    missing,
                },
            }),
            sccache_cap: true,
            unstartable_services: Vec::new(),
            sccache: None,
        }),
    }
}

/// A Mac that lacks Automation Mode has one your-step question first on the
/// stack, with the effect slows-agents, that names the host and the command;
/// a repeated reading adds none, and a reading with the setting on closes it.
#[test]
fn a_missing_setting_is_a_question_until_a_reading_shows_it_on() {
    let scratch = Scratch::new("host-setting-stack");
    let store = make_store(&scratch.places(), &["bae"]);
    let stores = [store];

    let lacking = [read("m1", vec![Setting::AutomationMode])];
    reconcile_in(&stores, &lacking, NOON).unwrap();
    reconcile_in(&stores, &lacking, NOON + 60).unwrap();

    let lists = stores[0].load().unwrap();
    let [question] = lists.questions.as_slice() else {
        panic!("one question: {:?}", lists.questions);
    };
    assert_eq!(question.kind, QuestionKind::YourStep);
    assert_eq!(question.effect, Effect::SlowsAgents);
    assert!(matches!(
        question.placed.as_ref().map(|placed| placed.at),
        Some(Position::First { .. })
    ));
    assert!(question.title.contains("m1"), "{}", question.title);
    assert!(
        question
            .details
            .contains("sudo automationmodetool enable-automationmode-without-authentication"),
        "{}",
        question.details
    );

    // A reading that failed changes nothing.
    let unread = HostInstalled {
        host: "m1".to_string(),
        read: Err("ssh failed".to_string()),
    };
    reconcile_in(&stores, &[unread], NOON + 120).unwrap();
    assert_eq!(stores[0].load().unwrap().questions.len(), 1);

    let ended = NOON + 3600;
    reconcile_in(&stores, &[read("m1", Vec::new())], ended).unwrap();
    let lists = stores[0].load().unwrap();
    assert!(lists.questions.is_empty());
    assert_eq!(
        lists.closed_record(question.id).expect("it closed").how,
        How::Done(format!(
            "a reading of host m1 at {} shows the setting on",
            crate::text::local_second(ended)
        ))
    );
}

/// A store that fails stops no other store: the error names the failed
/// project, and the other project still gets its question.
#[test]
fn a_store_that_fails_does_not_stop_the_others() {
    let scratch = Scratch::new("host-setting-stack-failing-store");
    let places = scratch.places();
    let stores = [
        Store::named(&places, "missing").unwrap(),
        make_store(&places, &["bae"]),
    ];
    let error = reconcile_in(&stores, &[read("m1", vec![Setting::DeveloperMode])], NOON)
        .expect_err("the first store fails");
    let text = error.text();
    assert!(text.contains("project missing"), "{text}");
    assert_eq!(stores[1].load().unwrap().questions.len(), 1);
}
