use super::*;
use crate::compare::Aspect;
use crate::findings_file::Element;
use crate::shots::Role;

const MISSING: &str = "Shot is missing the button “Set up”";
const EXTRA: &str = "Shot has the text “Beta”, which the board does not";

/// A before run of version v1 at commit abc that checked mac.a.b, with one
/// finding and one warning, and mac.a.c, with none.
fn before() -> Before {
    let text = serde_json::json!({
        "version": "v1",
        "capture_version": "c1",
        "commit": "abc",
        "scenes": ["mac.a.b", "mac.a.c"], "boards": {},
        "failed": [],
        "problems": 0,
        "failing": [],
        "sizes": {},
        "components": [],
        "seen": {
            "mac.a.b": {
                "board": [
                    {"role": "button", "words": "Set up"},
                    {"role": "slider", "words": "Position"},
                    {"role": "slider", "words": "Volume"},
                    {"role": "text", "words": "Beta"},
                ],
                "shot": [
                    {"role": "slider", "words": "Position"},
                    {"role": "slider", "words": "Volume"},
                    {"role": "text", "words": "Beta"},
                ],
            },
            "mac.a.c": {
                "board": [{"role": "button", "words": "Set up"}],
                "shot": [{"role": "button", "words": "Set up"}],
            },
        },
        "findings": [
            {"scene": "mac.a.b", "level": "finding", "kind": "missing",
             "element": {"role": "button", "words": "Set up"}, "sentence": MISSING},
            {"scene": "mac.a.b", "level": "finding", "kind": "state-differs",
             "element": {"role": "slider", "words": "Position"}, "aspect": "value",
             "board": "35", "shot": "0.3366", "sentence": "x"},
            {"scene": "mac.a.b", "level": "warning", "kind": "moved",
             "element": {"role": "text", "words": "Beta"}, "dx": 1.0, "dy": 0.0,
             "sentence": EXTRA},
        ],
    })
    .to_string();
    Before::parse(&text, "before.json", "v1").unwrap()
}

fn element(role: &str, words: &str) -> Element {
    serde_json::from_value(serde_json::json!({"role": role, "words": words})).unwrap()
}

/// A pair that is worse by a finding only.
fn worse() -> Against {
    Against::Worse {
        findings: true,
        warnings: Vec::new(),
        old_board: false,
    }
}

fn missing() -> What {
    What::Missing {
        element: element("button", "Set up"),
    }
}

fn slider(shot: &str) -> What {
    What::StateDiffers {
        element: element("slider", "Position"),
        aspect: Aspect::Value,
        board: "35".to_string(),
        shot: shot.to_string(),
    }
}

#[test]
fn a_scene_the_before_run_did_not_check_is_new() {
    assert_eq!(before().against("mac.a.d", &[], &[], None), Against::New);
}

#[test]
fn a_pair_with_only_the_before_runs_findings_holds() {
    let before = before();
    assert_eq!(
        before.against("mac.a.b", &[missing(), slider("0.3366")], &[], None),
        Against::Held { old_board: false }
    );
    assert_eq!(
        before.against("mac.a.b", &[], &[], None),
        Against::Held { old_board: false }
    );
    assert_eq!(
        before.against("mac.a.c", &[], &[], None),
        Against::Held { old_board: false }
    );
}

#[test]
fn a_pair_with_a_finding_the_before_run_lacks_is_worse() {
    let before = before();
    assert_eq!(before.against("mac.a.c", &[missing()], &[], None), worse());
    assert_eq!(
        before.against(
            "mac.a.b",
            &[missing(), missing(), slider("0.3366")],
            &[],
            None
        ),
        worse(),
        "each before finding covers one finding"
    );
    let extra = What::Extra {
        element: element("text", "Beta"),
    };
    assert_eq!(
        before.against("mac.a.b", &[extra], &[], None),
        worse(),
        "a warning of the before run is no finding"
    );
}

#[test]
fn a_value_closer_to_the_board_is_no_new_finding() {
    assert_eq!(
        before().against("mac.a.b", &[missing(), slider("34")], &[], None),
        Against::Held { old_board: false },
        "board 35, base 0.3366, branch 34"
    );
}

#[test]
fn a_value_farther_from_the_board_is_worse() {
    assert_eq!(
        before().against("mac.a.b", &[missing(), slider("100")], &[], None),
        worse()
    );
}

#[test]
fn a_finding_of_another_element_or_aspect_is_worse() {
    let other = What::StateDiffers {
        element: element("slider", "Volume"),
        aspect: Aspect::Value,
        board: "35".to_string(),
        shot: "34".to_string(),
    };
    assert_eq!(
        before().against("mac.a.b", &[missing(), other], &[], None),
        worse()
    );
    let enabled = What::StateDiffers {
        element: element("slider", "Position"),
        aspect: Aspect::Enabled,
        board: "on".to_string(),
        shot: "off".to_string(),
    };
    assert_eq!(
        before().against("mac.a.b", &[missing(), enabled], &[], None),
        worse()
    );
}

/// The finding of a state on a button the before run could not compare.
fn state_of_set_up(aspect: Aspect, board: &str, shot: &str) -> What {
    What::StateDiffers {
        element: element("button", "Set up"),
        aspect,
        board: board.to_string(),
        shot: shot.to_string(),
    }
}

#[test]
fn a_finding_on_an_element_the_before_run_reported_missing_is_a_first_observation() {
    // mac.a.b's before run holds `Set up` as missing from the shot. On the
    // branch the shot has the button, and it differs in its state.
    let before = before();
    assert_eq!(
        before.against(
            "mac.a.b",
            &[
                state_of_set_up(Aspect::Enabled, "enabled", "disabled"),
                slider("0.3366")
            ],
            &[],
            None
        ),
        Against::Held { old_board: false }
    );
    let role = What::RoleDiffers {
        element: element("button", "Set up"),
        shot_role: Role::Text,
    };
    let out_of_order = What::OutOfOrder {
        element: element("button", "Set up"),
    };
    assert_eq!(
        before.against(
            "mac.a.b",
            &[role, out_of_order, slider("0.3366")],
            &[],
            None
        ),
        Against::Held { old_board: false }
    );
}

#[test]
fn a_finding_on_an_element_the_before_run_reported_extra_is_a_first_observation() {
    let text = serde_json::json!({
        "version": "v1", "capture_version": "c1", "commit": "abc", "scenes": ["s"], "boards": {}, "failed": [], "problems": 0, "failing": [], "sizes": {},
        "components": [], "seen": {},
        "findings": [{"scene": "s", "level": "finding", "kind": "extra",
            "element": {"role": "text", "words": "Beta"}, "sentence": EXTRA}],
    })
    .to_string();
    let before = Before::parse(&text, "before.json", "v1").unwrap();
    let state = What::StateDiffers {
        element: element("text", "Beta"),
        aspect: Aspect::Value,
        board: "a".to_string(),
        shot: "b".to_string(),
    };
    assert_eq!(
        before.against("s", &[state], &[], None),
        Against::Held { old_board: false }
    );
}

/// A text element as a record names it.
fn text(words: &str) -> Element {
    element("text", words)
}

#[test]
fn a_finding_on_a_row_the_before_run_never_had_in_view_is_a_first_observation() {
    // The before run's board and shot hold no row `7`: its shot ended above
    // it. The branch reaches it, so the row's findings show for the first
    // time, whichever side lacks it.
    let before = before();
    let new_row = [
        What::Missing { element: text("7") },
        What::Extra {
            element: text("7 Weather Report Card 3:34"),
        },
        What::OutOfOrder { element: text("7") },
    ];
    let mut findings = vec![missing(), slider("0.3366")];
    findings.extend(new_row);
    assert_eq!(
        before.against("mac.a.b", &findings, &[], None),
        Against::Held { old_board: false }
    );
}

#[test]
fn a_finding_on_an_element_the_before_run_compared_is_still_worse_beside_new_rows() {
    // `Beta` is on the before run's board, so a missing `Beta` is new.
    let before = before();
    let findings = [
        missing(),
        slider("0.3366"),
        What::Missing { element: text("7") },
        What::Missing {
            element: text("Beta"),
        },
    ];
    assert_eq!(before.against("mac.a.b", &findings, &[], None), worse());
    // An extra element the before run's shot held is new too.
    let extra = What::Extra {
        element: element("slider", "Volume"),
    };
    assert_eq!(
        before.against("mac.a.b", &[missing(), slider("0.3366"), extra], &[], None),
        worse()
    );
}

#[test]
fn a_finding_on_an_element_the_before_run_matched_is_still_worse() {
    // The before run had no finding on `Position`'s enabled state, so the
    // element matched there: a new finding is a regression.
    let enabled = What::StateDiffers {
        element: element("slider", "Position"),
        aspect: Aspect::Enabled,
        board: "enabled".to_string(),
        shot: "disabled".to_string(),
    };
    assert_eq!(
        before().against(
            "mac.a.b",
            &[missing(), slider("0.3366"), enabled],
            &[],
            None
        ),
        worse()
    );
    // `Set up` was missing, and a new missing or extra finding is no
    // newly matched element.
    assert_eq!(
        before().against("mac.a.c", &[missing()], &[], None),
        worse()
    );
}

#[test]
fn a_first_observation_is_not_spent_by_one_finding() {
    // Two aspects of the newly matched button both show for the first time.
    assert_eq!(
        before().against(
            "mac.a.b",
            &[
                state_of_set_up(Aspect::Enabled, "enabled", "disabled"),
                state_of_set_up(Aspect::Selected, "selected", "not selected"),
                slider("0.3366"),
            ],
            &[],
            None
        ),
        Against::Held { old_board: false }
    );
}

#[test]
fn a_value_that_is_no_number_counts_as_farther_than_a_number() {
    let state = |board: &str, shot: &str| What::StateDiffers {
        element: element("field", "Name"),
        aspect: Aspect::Value,
        board: board.to_string(),
        shot: shot.to_string(),
    };
    let text = serde_json::json!({
        "version": "v1", "capture_version": "c1", "commit": "abc", "scenes": ["s"], "boards": {}, "failed": [], "problems": 0, "failing": [], "sizes": {},
        "components": [], "seen": {},
        "findings": [{"scene": "s", "level": "finding", "kind": "state-differs",
            "element": {"role": "field", "words": "Name"}, "aspect": "value",
            "board": "35", "shot": "34", "sentence": "x"}],
    })
    .to_string();
    let before = Before::parse(&text, "before.json", "v1").unwrap();
    assert_eq!(
        before.against("s", &[state("a", "c")], &[], None),
        Against::Held { old_board: false }
    );
    assert_eq!(
        before.against("s", &[state("35", "10")], &[], None),
        Against::Held { old_board: false },
        "a field's text is no measured number, even when it parses as one"
    );
}

#[test]
fn an_empty_run_makes_every_scene_new() {
    let before = Before::empty("abc");
    assert_eq!(before.commit(), "abc");
    assert_eq!(
        before.against("mac.a.b", &[missing()], &[], None),
        Against::New
    );
    assert_eq!(before.against("mac.a.b", &[], &[], None), Against::New);
}

#[test]
fn a_file_of_another_version_is_refused() {
    let text = r#"{"version": "v2", "capture_version": "c1", "commit": "abc", "scenes": [], "boards": {}, "failed": [], "problems": 0, "failing": [], "sizes": {}, "components": [], "seen": {}, "findings": []}"#;
    let error = Before::parse(text, "before.json", "v1").unwrap_err();
    assert!(error.contains("shots checker version v2"), "{error}");
    assert!(error.contains("this is version v1"), "{error}");
}

#[test]
fn a_file_that_is_no_findings_file_is_refused() {
    let error = Before::parse(r#"{"findings": []}"#, "before.json", "v1").unwrap_err();
    assert!(
        error.contains("before.json is not a shots run's findings.json"),
        "{error}"
    );
}

#[test]
fn the_before_run_names_its_commit() {
    assert_eq!(before().commit(), "abc");
}

#[test]
fn several_before_runs_merge_into_one_that_holds_what_each_checked() {
    let other = Before::parse(
        &serde_json::json!({
            "version": "v1", "capture_version": "c1", "commit": "abc",
            "scenes": ["mac.z.a"], "boards": {}, "failed": [], "problems": 0,
            "failing": [], "sizes": {}, "components": [],
            "seen": {"mac.z.a": {"board": [], "shot": []}},
            "findings": [],
        })
        .to_string(),
        "other.json",
        "v1",
    )
    .unwrap();
    let merged = Before::merge(before(), vec![other]);
    assert_eq!(
        merged.against("mac.z.a", &[], &[], None),
        Against::Held { old_board: false }
    );
    assert_eq!(
        merged.against("mac.a.b", &[missing()], &[], None),
        Against::Held { old_board: false }
    );
    assert_eq!(merged.against("mac.q.a", &[], &[], None), Against::New);
}

/// A pair that is worse by the warnings at <warnings> only.
fn worse_by(warnings: &[usize]) -> Against {
    Against::Worse {
        findings: false,
        warnings: warnings.to_vec(),
        old_board: false,
    }
}

/// A before run that checked `s`, whose board and shot hold the texts
/// `Albums` and `Songs`, with the warnings <warnings>.
fn warned(warnings: serde_json::Value) -> Before {
    let elements = serde_json::json!([
        {"role": "text", "words": "Albums"},
        {"role": "text", "words": "Songs"},
    ]);
    let records: Vec<serde_json::Value> = warnings
        .as_array()
        .unwrap()
        .iter()
        .map(|warning| {
            let mut record = warning.clone();
            record["scene"] = "s".into();
            record["level"] = "warning".into();
            record["sentence"] = "x".into();
            record
        })
        .collect();
    let text = serde_json::json!({
        "version": "v1", "capture_version": "c1", "commit": "abc", "scenes": ["s"],
        "boards": {}, "failed": [], "problems": 0, "failing": [], "sizes": {},
        "components": [], "seen": {"s": {"board": elements, "shot": elements}},
        "findings": records,
    })
    .to_string();
    Before::parse(&text, "before.json", "v1").unwrap()
}

fn what(value: serde_json::Value) -> What {
    serde_json::from_value(value).unwrap()
}

fn moved(words: &str, dx: f64, dy: f64) -> serde_json::Value {
    serde_json::json!({"kind": "moved", "element": {"role": "text", "words": words}, "dx": dx, "dy": dy})
}

fn colour(delta: f64) -> serde_json::Value {
    serde_json::json!({"kind": "colour", "element": {"role": "text", "words": "Albums"},
        "part": "text", "board": "#FFFFFF", "shot": "#888888", "delta": delta})
}

fn foreground(side: &str, colour: &str) -> serde_json::Value {
    serde_json::json!({"kind": "foreground-colour",
        "element": {"role": "text", "words": "Albums"}, "side": side, "colour": colour})
}

fn region(x: f64, width: f64, delta: f64) -> serde_json::Value {
    serde_json::json!({"kind": "region", "x": x, "y": 0.0, "width": width, "height": 16.0, "delta": delta})
}

#[test]
fn a_warning_the_before_run_lacks_makes_the_pair_worse_and_one_it_has_does_not() {
    let before = warned(serde_json::json!([moved("Songs", 0.0, 4.0)]));
    assert_eq!(
        before.against("s", &[], &[what(moved("Songs", 0.0, 4.0))], None),
        Against::Held { old_board: false }
    );
    let lost = foreground("board", "#FFFFFF");
    assert_eq!(
        before.against(
            "s",
            &[],
            &[what(moved("Songs", 0.0, 4.0)), what(lost.clone())],
            None
        ),
        worse_by(&[1])
    );
    assert_eq!(
        before.against("s", &[], &[], None),
        Against::Held { old_board: false }
    );
}

#[test]
fn a_measured_warning_holds_while_it_is_no_farther_from_the_board_than_the_before_runs() {
    let before = warned(serde_json::json!([moved("Songs", 0.0, 10.0), colour(20.0)]));
    let held = |warning| {
        before.against("s", &[], &[what(warning)], None) == Against::Held { old_board: false }
    };
    assert!(held(moved("Songs", 0.0, 4.0)), "closer to the board");
    assert!(held(moved("Songs", 0.0, 12.0)), "within the box tolerance");
    assert!(!held(moved("Songs", 0.0, 13.0)), "farther");
    assert!(!held(moved("Songs", 0.0, -10.0)), "to the other side");
    assert!(!held(moved("Songs", 6.0, 10.0)), "along another axis");
    assert!(!held(moved("Albums", 0.0, 4.0)), "another element");
    assert!(held(colour(5.0)));
    assert!(held(colour(23.0)), "within the colour tolerance");
    assert!(!held(colour(60.0)));
}

#[test]
fn a_foreground_colour_holds_for_the_same_side_and_a_colour_within_the_tolerance() {
    let before = warned(serde_json::json!([foreground("shot", "#808080")]));
    let held = |warning| {
        before.against("s", &[], &[what(warning)], None) == Against::Held { old_board: false }
    };
    assert!(held(foreground("shot", "#818181")));
    assert!(!held(foreground("shot", "#FF0000")));
    assert!(!held(foreground("board", "#808080")));
}

#[test]
fn one_before_region_holds_every_region_inside_it_that_differs_no_more() {
    let before = warned(serde_json::json!([region(0.0, 64.0, 20.0)]));
    assert_eq!(
        before.against(
            "s",
            &[],
            &[what(region(0.0, 16.0, 20.0)), what(region(48.0, 16.0, 9.0))],
            None
        ),
        Against::Held { old_board: false },
        "a fix that splits a region adds no difference"
    );
    assert_eq!(
        before.against(
            "s",
            &[],
            &[
                what(region(48.0, 32.0, 20.0)),
                what(region(0.0, 16.0, 40.0))
            ],
            None
        ),
        worse_by(&[0, 1]),
        "one reaches past the before region and one differs more"
    );
}

#[test]
fn each_before_warning_holds_one_warning_whichever_order_the_pair_lists_them() {
    // Two elements with the same words: the nearer warning must not take the
    // only before warning that covers the farther one.
    let before = warned(serde_json::json!([
        moved("Songs", 0.0, 10.0),
        moved("Songs", 0.0, 4.0)
    ]));
    assert_eq!(
        before.against(
            "s",
            &[],
            &[
                what(moved("Songs", 0.0, 4.0)),
                what(moved("Songs", 0.0, 10.0))
            ],
            None
        ),
        Against::Held { old_board: false }
    );
    assert_eq!(
        before.against(
            "s",
            &[],
            &[
                what(moved("Songs", 0.0, 4.0)),
                what(moved("Songs", 0.0, 10.0)),
                what(moved("Songs", 0.0, 4.0))
            ],
            None
        ),
        worse_by(&[2])
    );
}

#[test]
fn a_warning_on_an_element_the_before_run_could_not_compare_is_a_first_observation() {
    assert_eq!(
        warned(serde_json::json!([])).against("s", &[], &[what(moved("Artists", 0.0, 4.0))], None),
        Against::Held { old_board: false },
        "the before run's board holds no Artists"
    );
    let resized = serde_json::json!({"kind": "resized",
        "element": {"role": "button", "words": "Set up"}, "dw": 8.0, "dh": 0.0});
    assert_eq!(
        before().against("mac.a.b", &[], &[what(resized)], None),
        Against::Held { old_board: false },
        "the before run reported `Set up` missing from the shot"
    );
}

#[test]
fn a_file_with_a_colour_that_is_no_colour_is_refused() {
    let text = serde_json::json!({
        "version": "v1", "capture_version": "c1", "commit": "abc", "scenes": ["s"], "boards": {},
        "failed": [], "problems": 0, "failing": [], "sizes": {}, "components": [], "seen": {},
        "findings": [{"scene": "s", "level": "warning", "kind": "foreground-colour",
            "element": {"role": "text", "words": "Albums"}, "side": "shot",
            "colour": "grey", "sentence": "x"}],
    })
    .to_string();
    let error = Before::parse(&text, "before.json", "v1").unwrap_err();
    assert!(error.contains("before.json"), "{error}");
    assert!(error.contains("\"grey\" is no #RRGGBB colour"), "{error}");
}
