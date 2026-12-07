use super::*;
use crate::names::Apps;

fn name(text: &str) -> Name {
    Name::parse(text, &Apps::default()).unwrap()
}

#[test]
fn a_mac_window_compares_content_inside_its_corners() {
    let pair = compare_window(
        "mac.welcome.a",
        window_picture(1, 16, [255, 255, 255, 255], false),
        window_picture(2, 16, [0, 0, 0, 0], false),
    );
    assert!(pair.warnings.is_empty(), "{:?}", pair.warnings);
}

#[test]
fn a_different_window_shape_reports_one_warning() {
    for (board, shot) in [(24, 16), (16, 24)] {
        let pair = compare_window_cut(
            "mac.welcome.a",
            f64::from(board),
            window_picture(2, board, [255, 255, 255, 255], false),
            window_picture(2, shot, [0, 0, 0, 0], false),
        );
        assert_eq!(pair.warnings, [Warning::WindowCorners]);
    }
}

#[test]
fn a_board_whose_window_fill_matches_its_backdrop_compares_by_its_window_element() {
    let backdrop = [40, 40, 40, 255];
    let same = compare_window(
        "mac.welcome.a",
        window_picture(2, 16, backdrop, false),
        window_picture(2, 16, [0, 0, 0, 0], false),
    );
    assert!(same.warnings.is_empty(), "{:?}", same.warnings);
    let other = compare_window_cut(
        "mac.welcome.a",
        24.0,
        window_picture(2, 24, backdrop, false),
        window_picture(2, 16, [0, 0, 0, 0], false),
    );
    assert_eq!(other.warnings, [Warning::WindowCorners]);
}

#[test]
fn a_board_whose_page_draws_no_window_element_has_square_corners() {
    let pair = compare_window_cut(
        "mac.welcome.a",
        0.0,
        window_picture(2, 0, [255, 255, 255, 255], false),
        window_picture(2, 16, [0, 0, 0, 0], false),
    );
    assert_eq!(pair.warnings, [Warning::WindowCorners]);
}

#[test]
fn a_board_with_no_window_read_has_no_corners_to_compare() {
    let pair = compare_with_window(
        "mac.welcome.a",
        None,
        window_picture(2, 0, [255, 255, 255, 255], false),
        window_picture(2, 16, [0, 0, 0, 0], false),
    );
    // The pictures still differ at the corners, which the region check marks.
    assert!(!pair.warnings.contains(&Warning::WindowCorners));
    assert_eq!(pair.warnings.len(), 4, "{:?}", pair.warnings);
}

#[test]
fn a_one_pixel_shift_in_the_window_outline_draws_no_warning() {
    let pair = compare_window_cut(
        "mac.welcome.a",
        18.0,
        window_picture(1, 18, [255, 255, 255, 255], false),
        window_picture(1, 16, [0, 0, 0, 0], false),
    );
    assert!(pair.warnings.is_empty(), "{:?}", pair.warnings);
}

#[test]
fn a_difference_inside_a_mac_window_corner_still_marks_its_region() {
    let pair = compare_window(
        "mac.welcome.a",
        window_picture(2, 16, [255, 255, 255, 255], true),
        window_picture(2, 16, [0, 0, 0, 0], false),
    );
    let [Warning::Region { bounds, .. }] = &pair.warnings[..] else {
        panic!("expected one picture region, found {:?}", pair.warnings);
    };
    assert_eq!((bounds.x, bounds.y), (0.0, 0.0));
}

#[test]
fn an_android_picture_compares_its_corners() {
    let pair = compare_window(
        "android.welcome.a",
        window_picture(1, 16, [255, 255, 255, 255], false),
        window_picture(1, 16, [0, 0, 0, 0], false),
    );
    assert_eq!(pair.warnings.len(), 4);
    assert!(
        pair.warnings
            .iter()
            .all(|w| matches!(w, Warning::Region { .. }))
    );
}

#[test]
fn window_buttons_at_the_same_places_compare_equal_whatever_they_are_drawn_as() {
    let pair = compare_window(
        "mac.welcome.a",
        with_buttons(
            window_picture(2, 16, [255, 255, 255, 255], false),
            2,
            &BOARD_BUTTONS,
        ),
        with_buttons(window_picture(2, 16, [0, 0, 0, 0], false), 2, &SHOT_BUTTONS),
    );
    assert!(pair.warnings.is_empty(), "{:?}", pair.warnings);
}

#[test]
fn a_window_button_in_another_place_marks_the_area() {
    let mut moved = SHOT_BUTTONS;
    moved[1].0 += 4.0;
    let pair = compare_window(
        "mac.welcome.a",
        with_buttons(
            window_picture(2, 16, [255, 255, 255, 255], false),
            2,
            &BOARD_BUTTONS,
        ),
        with_buttons(window_picture(2, 16, [0, 0, 0, 0], false), 2, &moved),
    );
    assert!(
        matches!(&pair.warnings[..], [Warning::Region { .. }, ..]),
        "{:?}",
        pair.warnings
    );
}

#[test]
fn a_missing_window_button_marks_the_area() {
    let pair = compare_window(
        "mac.welcome.a",
        with_buttons(
            window_picture(2, 16, [255, 255, 255, 255], false),
            2,
            &BOARD_BUTTONS,
        ),
        with_buttons(
            window_picture(2, 16, [0, 0, 0, 0], false),
            2,
            &SHOT_BUTTONS[..2],
        ),
    );
    assert!(
        matches!(&pair.warnings[..], [Warning::Region { .. }, ..]),
        "{:?}",
        pair.warnings
    );
}

#[test]
fn a_difference_beside_the_window_buttons_still_marks_its_region() {
    let mut shot = with_buttons(window_picture(2, 16, [0, 0, 0, 0], false), 2, &SHOT_BUTTONS);
    paint_disc(&mut shot, 2, (56.0, 30.0), 5.0, [255, 255, 255]);
    let pair = compare_window(
        "mac.welcome.a",
        with_buttons(
            window_picture(2, 16, [255, 255, 255, 255], false),
            2,
            &BOARD_BUTTONS,
        ),
        shot,
    );
    assert!(
        matches!(&pair.warnings[..], [Warning::Region { .. }]),
        "{:?}",
        pair.warnings
    );
}

/// Where a 10 pt button's middle sits, in points, and its colour.
type Button = (f64, f64, [u8; 3]);
const BOARD_BUTTONS: [Button; 3] = [
    (17.0, 20.0, [255, 95, 87]),
    (31.0, 20.0, [254, 188, 46]),
    (45.0, 20.0, [40, 200, 64]),
];
/// The system's buttons: the same places, with a shaded look.
const SHOT_BUTTONS: [Button; 3] = [
    (17.0, 20.0, [160, 20, 20]),
    (31.0, 20.0, [200, 120, 0]),
    (45.0, 20.0, [0, 110, 0]),
];

fn with_buttons(mut picture: Picture, scale: u32, buttons: &[Button]) -> Picture {
    for (x, y, colour) in buttons {
        paint_disc(&mut picture, scale, (*x, *y), 5.0, *colour);
    }
    picture
}

fn paint_disc(picture: &mut Picture, scale: u32, middle: (f64, f64), radius: f64, colour: [u8; 3]) {
    let scale = f64::from(scale);
    for y in 0..picture.height {
        for x in 0..picture.width {
            let (px, py) = ((f64::from(x) + 0.5) / scale, (f64::from(y) + 0.5) / scale);
            if (px - middle.0).hypot(py - middle.1) <= radius {
                let at = (y * picture.width + x) as usize * 4;
                picture.pixels[at..at + 3].copy_from_slice(&colour);
            }
        }
    }
}

/// Compares a board whose window cuts its corners 16 pt with a shot.
fn compare_window(scene: &str, board: Picture, shot: Picture) -> Checked {
    compare_window_cut(scene, 16.0, board, shot)
}

/// Compares a board whose window element cuts each corner `cut` pt straight
/// with a shot.
fn compare_window_cut(scene: &str, cut: f64, board: Picture, shot: Picture) -> Checked {
    compare_with_window(scene, Some(cut), board, shot)
}

/// Compares a board whose list holds a window with the corner cut `cut` (none
/// when no one read the window) with a shot.
fn compare_with_window(scene: &str, cut: Option<f64>, board: Picture, shot: Picture) -> Checked {
    let scene = name(scene);
    let size = crate::shots::Size {
        width: 64.0,
        height: 64.0,
    };
    let list = |width, window| ElementList {
        board: scene.to_string(),
        platform: scene.platform(),
        size,
        scale: f64::from(width) / size.width,
        elements: Vec::new(),
        slots: Vec::new(),
        unshot: Vec::new(),
        window,
        clips: Vec::new(),
        materials: Vec::new(),
    };
    let window = cut.map(|radius| crate::shots::WindowShape {
        frame: crate::shots::Bounds {
            x: 0.0,
            y: 0.0,
            width: size.width,
            height: size.height,
        },
        radius,
        exponent: 1.0,
    });
    compare_pair(
        &scene,
        Drawn {
            list: list(board.width, window),
            picture: board,
            png: PathBuf::new(),
            hash: String::new(),
        },
        &Shot {
            list: list(shot.width, None),
            picture: shot,
        },
        PathBuf::new(),
    )
}

/// A flat 64 pt picture with four diagonal cuts and an optional white mark.
fn window_picture(scale: u32, cut: u32, outside: [u8; 4], mark: bool) -> Picture {
    let width = 64 * scale;
    let mut pixels = Vec::new();
    for y in 0..width {
        for x in 0..width {
            let corner_x = x.min(width - 1 - x);
            let corner_y = y.min(width - 1 - y);
            pixels.extend(if corner_x + corner_y < cut * scale {
                outside
            } else if mark
                && (9 * scale..15 * scale).contains(&x)
                && (9 * scale..15 * scale).contains(&y)
            {
                [255, 255, 255, 255]
            } else {
                [40, 40, 40, 255]
            });
        }
    }
    Picture {
        width,
        height: width,
        pixels,
    }
}

fn outcome(checked: Vec<Checked>) -> Outcome {
    Outcome {
        runtime: String::new(),
        checked,
        problems: Vec::new(),
        lists: Lists::default(),
        not_taken: Vec::new(),
        failed: Vec::new(),
        components: crate::component_files::Listing::default(),
    }
}

#[test]
fn a_run_passes_without_findings_or_problems() {
    let mut outcome = outcome(Vec::new());
    outcome.components = crate::component_files::Listing {
        components: Vec::new(),
        strays: vec![crate::component_files::Stray {
            file: "app/Shots/Components/MacGone.swift".into(),
            stem: "MacGone".to_string(),
            why: "no preview".to_string(),
        }],
        unnamed: Vec::new(),
        design_only: 0,
        design_only_rows: 0,
    };
    assert!(
        outcome.passed(),
        "a capture file with no preview fails nothing"
    );
    outcome.problems.push(Problem {
        name: "x".into(),
        sentence: "s".into(),
    });
    assert!(!outcome.passed());
}

/// A pair with one finding, standing <against> the before run.
fn pair_with_finding(against: Option<Against>) -> Checked {
    let finding = Finding::Missing(crate::compare::normalize::Entry {
        index: 0,
        folded: Vec::new(),
        kind: crate::shots::Role::Text,
        words: "x".into(),
        value: String::new(),
        enabled: None,
        selected: false,
    });
    let list = crate::shots::ElementList::parse(crate::shots::tests::LIST).unwrap();
    Checked {
        name: name("mac.welcome.a"),
        board: list.clone(),
        shot: list,
        pairs: Vec::new(),
        offset: (0.0, 0.0),
        board_png: PathBuf::new(),
        board_hash: String::new(),
        shot_png: PathBuf::new(),
        findings: vec![finding],
        warnings: Vec::new(),
        against,
    }
}

#[test]
fn a_pair_with_a_finding_fails_a_run_with_no_before_run() {
    let outcome = outcome(vec![pair_with_finding(None)]);
    assert!(!outcome.passed());
    assert_eq!(outcome.failing().count(), 1);
}

#[test]
fn a_worse_pair_with_a_finding_fails_the_run() {
    let outcome = outcome(vec![pair_with_finding(Some(worse_by_finding()))]);
    assert!(!outcome.passed());
    assert_eq!(outcome.failing().count(), 1);
}

#[test]
fn a_pair_the_base_did_not_check_lists_its_findings_and_fails_nothing() {
    let outcome = outcome(vec![pair_with_finding(Some(Against::New))]);
    assert!(
        outcome.passed(),
        "a scene with no run to compare with shows its findings for the first time"
    );
    assert_eq!(outcome.failing().count(), 0);
    assert_eq!(outcome.listed().count(), 1);
}

#[test]
fn a_new_pair_still_fails_the_run_when_a_shot_has_no_board_or_a_capture_failed() {
    let mut without_board = outcome(vec![pair_with_finding(Some(Against::New))]);
    without_board.problems.push(Problem {
        name: "mac.new.scene".to_string(),
        sentence: "its shot has no board".to_string(),
    });
    assert!(!without_board.passed());
    let mut failed = outcome(vec![pair_with_finding(Some(Against::New))]);
    failed.failed.push(Failed {
        name: name("mac.new.scene"),
        why: "the capture wrote no picture".to_string(),
    });
    assert!(!failed.passed());
}

#[test]
fn a_pair_that_holds_only_the_before_runs_findings_is_only_listed() {
    let outcome = outcome(vec![pair_with_finding(Some(Against::Held {
        old_board: false,
    }))]);
    assert!(outcome.passed());
    assert_eq!(outcome.listed().count(), 1);
}

#[test]
fn a_new_pair_without_findings_passes() {
    let mut pair = pair_with_finding(Some(Against::New));
    pair.findings.clear();
    assert!(outcome(vec![pair]).passed());
}

#[test]
fn a_pair_the_base_never_rendered_lists_its_findings_and_fails_nothing() {
    let mut without = pair_with_finding(Some(unrendered()));
    without.findings.clear();
    let outcome = outcome(vec![pair_with_finding(Some(unrendered())), without]);
    assert!(outcome.passed());
    assert_eq!(outcome.failing().count(), 0);
    assert_eq!(outcome.listed().count(), 1);
    assert_eq!(outcome.unrendered().count(), 2);
}

#[test]
fn the_run_of_the_merge_base_lists_every_finding_and_fails_no_pair() {
    let outcome = outcome(vec![
        pair_with_finding(Some(Against::Base)),
        pair_with_finding(Some(Against::Base)),
    ]);
    assert!(
        outcome.passed(),
        "a run with no base fails no pair for lack of one"
    );
    assert_eq!(outcome.failing().count(), 0);
    assert_eq!(outcome.listed().count(), 2);
    assert_eq!(mark(Some(&Against::Base)), " (the merge base's own run)");
    let without = pair_with_finding(None);
    assert!(
        !outcome_of(without).passed(),
        "a run with no base and no --base fails each pair with a finding"
    );
}

fn outcome_of(pair: Checked) -> Outcome {
    outcome(vec![pair])
}

#[test]
fn a_problem_fails_a_run_whose_pairs_hold() {
    let mut outcome = outcome(vec![pair_with_finding(Some(Against::Held {
        old_board: false,
    }))]);
    outcome.problems.push(Problem {
        name: "x".into(),
        sentence: "s".into(),
    });
    assert!(!outcome.passed());
}

#[test]
fn a_line_names_how_its_pair_stands_against_the_base() {
    assert_eq!(mark(Some(&Against::New)), " (new against the base)");
    assert_eq!(mark(Some(&worse_by_finding())), " (worse than the base)");
    assert_eq!(mark(Some(&unrendered())), " (the base never rendered it)");
    assert_eq!(mark(Some(&Against::Held { old_board: false })), "");
    assert_eq!(mark(None), "");
}

fn worse_by_finding() -> Against {
    Against::Worse {
        findings: true,
        warnings: Vec::new(),
        old_board: false,
    }
}

fn unrendered() -> Against {
    Against::Unrendered {
        why: "the ios shots-capture command failed (exit status: 65)".to_string(),
    }
}

#[test]
fn a_pair_the_base_never_rendered_says_why_the_base_has_no_shot_of_it() {
    let pair = pair_with_finding(Some(unrendered()));
    assert_eq!(
        unrendered_line(&pair).as_deref(),
        Some(
            "mac.welcome.a: the base never rendered it: the ios shots-capture command failed (exit status: 65)"
        )
    );
    assert_eq!(
        unrendered_line(&pair_with_finding(Some(Against::New))),
        None
    );
}

#[test]
fn the_failing_scenes_are_the_pairs_that_fail_the_capture_failures_and_the_problems() {
    let mut run = outcome(vec![
        pair_with_finding(Some(worse_by_finding())),
        pair_with_finding(Some(Against::Held { old_board: false })),
    ]);
    run.checked[1].name = name("mac.held.scene");
    run.failed.push(Failed {
        name: name("mac.new.scene"),
        why: "the capture wrote no picture".to_string(),
    });
    run.problems.push(Problem {
        name: "mac.no.board".into(),
        sentence: "s".into(),
    });
    let worse = run.checked[0].name.to_string();
    let mut expected = vec![
        worse,
        "mac.new.scene".to_string(),
        "mac.no.board".to_string(),
    ];
    expected.sort();
    assert_eq!(run.failing_scenes(), expected);
    assert!(outcome(Vec::new()).failing_scenes().is_empty());
}

#[test]
fn a_pair_that_is_worse_by_a_warning_alone_fails_the_run() {
    let mut pair = pair_with_finding(Some(Against::Worse {
        findings: false,
        warnings: vec![0],
        old_board: false,
    }));
    pair.findings.clear();
    pair.warnings = vec![Warning::WindowCorners];
    let outcome = outcome(vec![pair]);
    assert!(!outcome.passed());
    assert_eq!(outcome.failing_scenes(), ["mac.welcome.a"]);
}

#[test]
fn a_new_warning_s_lines_name_its_scene_kind_sentence_and_base_and_how_to_call_it() {
    let mut pair = pair_with_finding(Some(Against::Worse {
        findings: false,
        warnings: vec![1],
        old_board: false,
    }));
    pair.warnings = vec![
        Warning::FrameOffset { dx: 4.0, dy: 0.0 },
        Warning::WindowCorners,
    ];
    assert!(!pair.findings_fail(), "the base has the pair's finding");
    let lines = new_warning_lines(std::slice::from_ref(&pair), "0a1b2c3d4", "abc123def");
    assert_eq!(
        lines[0],
        format!(
            "FAIL mac.welcome.a: new warning (window-corners), which the run of the base 0a1b2c3d4 lacks: {}",
            Warning::WindowCorners.sentence()
        )
    );
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(
        lines[1].contains(
            "`builds shots warning-call <repo> abc123def <scene> <kind> real|noise --why TEXT`"
        ),
        "{}",
        lines[1]
    );
    pair.against = Some(Against::Held { old_board: false });
    assert!(new_warning_lines(&[pair], "0a1b2c3d4", "abc123def").is_empty());
}

/// A flat grey picture of 64 pt square, one pixel to the point, with white
/// blocks of 16 pt square at the grid cells <blocks>.
fn blocks_picture(blocks: &[(u32, u32)]) -> Picture {
    let pixels = (0..64 * 64)
        .flat_map(|at| {
            let cell = (at % 64 / 16, at / 64 / 16);
            if blocks.contains(&cell) {
                [255, 255, 255, 255]
            } else {
                [40, 40, 40, 255]
            }
        })
        .collect();
    Picture {
        width: 64,
        height: 64,
        pixels,
    }
}

/// The element list of a 64 pt square screen with a text at each grid cell of
/// <texts>.
fn cells_list(texts: &[(u32, u32)]) -> ElementList {
    let elements: Vec<serde_json::Value> = texts
        .iter()
        .map(|(column, row)| {
            serde_json::json!({"role": "text", "native": "AXStaticText", "label": "Caption",
                "value": null, "enabled": true, "selected": null, "parent": null,
                "bounds": {"x": column * 16 + 2, "y": row * 16 + 2, "width": 12, "height": 12}})
        })
        .collect();
    let mut list = ElementList::parse(crate::shots::tests::LIST).unwrap();
    list.size = crate::shots::Size {
        width: 64.0,
        height: 64.0,
    };
    list.scale = 1.0;
    list.elements = serde_json::from_value(elements.into()).unwrap();
    list.slots.clear();
    list.unshot.clear();
    list.window = None;
    list
}

/// A picture of a 64 pt square screen and the grid cells of its texts.
type Screen<'a> = (Picture, &'a [(u32, u32)]);

/// A board with nothing on it.
fn blank() -> Screen<'static> {
    (blocks_picture(&[]), &[])
}

/// The pair of the board <board>, whose hash is <hash>, and a shot of <shot>,
/// compared in <dir>, with its shot.
fn blocks_pair(dir: &std::path::Path, board: Screen, hash: &str, shot: Screen) -> (Checked, Shot) {
    std::fs::create_dir_all(dir).unwrap();
    let board_png = dir.join("board.png");
    write_png(&board_png, &board.0);
    let shot = Shot {
        list: cells_list(shot.1),
        picture: shot.0,
    };
    let pair = compare_pair(
        &name("mac.welcome.a"),
        Drawn {
            list: cells_list(board.1),
            picture: board.0,
            png: board_png,
            hash: hash.to_string(),
        },
        &shot,
        dir.join("shot.png"),
    );
    (pair, shot)
}

fn write_png(path: &std::path::Path, picture: &Picture) {
    image::save_buffer(
        path,
        &picture.pixels,
        picture.width,
        picture.height,
        image::ColorType::Rgba8,
    )
    .unwrap();
}

/// The report in <dir> of a base run that compared <base> with <board>.
fn base_report(dir: &std::path::Path, board: Screen, base: Screen) -> std::path::PathBuf {
    let (base_pair, base_shot) = blocks_pair(&dir.join("base"), board, "board", base);
    let report = dir.join("report");
    std::fs::create_dir_all(report.join("img")).unwrap();
    write_png(
        &report.join(crate::report::shot_picture("mac.welcome.a")),
        &base_shot.picture,
    );
    std::fs::write(
        report.join(crate::report::shot_list("mac.welcome.a")),
        serde_json::to_string(&base_shot.list).unwrap(),
    )
    .unwrap();
    std::fs::write(
        report.join(crate::findings_file::FILE),
        crate::findings_file::text(
            "v1",
            "c1",
            "abc",
            &[base_pair],
            &[],
            &Listing::default(),
            Default::default(),
        ),
    )
    .unwrap();
    report
}

/// The branch's pair of <now> with the board <board>, whose hash is <hash>,
/// judged against the base run whose report is <report>.
fn judged(
    dir: &std::path::Path,
    report: &std::path::Path,
    board: Screen,
    hash: &str,
    now: Screen,
) -> Checked {
    let before = Before::load(&report.join(crate::findings_file::FILE), "v1").unwrap();
    let (mut pair, shot) = blocks_pair(&dir.join("branch"), board, hash, now);
    pair.against = Some(against(&before, &pair, &shot).unwrap());
    pair
}

/// Where the branch's pair of <now> stands against the report of a base run
/// of <base>, both with a board that has nothing on it.
fn blocks_against(base: Screen, now: Screen) -> (Checked, Against) {
    let dir = tempfile::tempdir().unwrap();
    let report = base_report(dir.path(), blank(), base);
    let pair = judged(dir.path(), &report, blank(), "board", now);
    let against = pair.against.clone().unwrap();
    (pair, against)
}

fn regions_of(pair: &Checked) -> usize {
    pair.warnings
        .iter()
        .filter(|w| matches!(w, Warning::Region { .. }))
        .count()
}

/// Whether a region warning of the pair is new.
fn a_region_is_new(pair: &mut Checked, against: Against) -> bool {
    pair.against = Some(against);
    pair.new_warnings()
        .any(|w| matches!(w, Warning::Region { .. }))
}

#[test]
fn a_region_whose_outline_grows_over_pixels_that_did_not_change_is_held() {
    // The base's text leaves the second block out of its region, so the
    // region of a branch without the text reaches farther.
    let both = || blocks_picture(&[(1, 1), (2, 1)]);
    let (mut pair, against) = blocks_against((both(), &[(2, 1)]), (both(), &[]));
    assert_eq!(regions_of(&pair), 1);
    assert!(!a_region_is_new(&mut pair, against));
}

#[test]
fn a_region_whose_shot_moved_by_one_pixel_is_held() {
    // The difference from the board is the base's, one pixel to the right.
    let mut moved = blocks_picture(&[(1, 1)]);
    for row in moved.pixels.chunks_mut(64 * 4) {
        row.rotate_right(4);
    }
    let (mut pair, against) = blocks_against((blocks_picture(&[(1, 1)]), &[]), (moved, &[]));
    assert_eq!(regions_of(&pair), 1);
    assert!(!a_region_is_new(&mut pair, against));
}

#[test]
fn a_region_with_pixels_that_differ_where_the_base_s_shot_matched_the_board_is_new() {
    let (mut pair, against) = blocks_against(
        (blocks_picture(&[(1, 1)]), &[]),
        (blocks_picture(&[(1, 1), (2, 1)]), &[]),
    );
    assert!(a_region_is_new(&mut pair, against));
    // Inside the outline of a base region too: the base's blocks ring the
    // one the branch adds.
    let ring = [(0, 0), (1, 0), (2, 0), (0, 1), (0, 2), (1, 2), (2, 2)];
    let mut filled = ring.to_vec();
    filled.push((1, 1));
    let (mut pair, against) =
        blocks_against((blocks_picture(&ring), &[]), (blocks_picture(&filled), &[]));
    assert!(a_region_is_new(&mut pair, against));
}

/// A redrawn board, which has a block and a text that the blank board lacks.
fn redrawn() -> Screen<'static> {
    (blocks_picture(&[(1, 1)]), &[(3, 3)])
}

#[test]
fn a_difference_the_base_s_shot_has_against_the_redrawn_board_too_is_held() {
    let dir = tempfile::tempdir().unwrap();
    let report = base_report(dir.path(), blank(), blank());
    let pair = judged(dir.path(), &report, redrawn(), "redrawn", blank());
    assert!(!pair.findings.is_empty());
    assert_eq!(regions_of(&pair), 1);
    assert_eq!(pair.against, Some(Against::Held { old_board: false }));
}

#[test]
fn a_difference_only_the_branch_s_shot_has_against_the_redrawn_board_fails() {
    let dir = tempfile::tempdir().unwrap();
    let report = base_report(dir.path(), blank(), redrawn());
    let mut pair = judged(dir.path(), &report, redrawn(), "redrawn", blank());
    assert!(pair.findings_fail());
    let against = pair.against.clone().unwrap();
    assert!(a_region_is_new(&mut pair, against));
}

#[test]
fn a_redrawn_board_with_no_picture_of_the_base_s_shot_is_judged_by_the_base_s_findings() {
    let dir = tempfile::tempdir().unwrap();
    let report = base_report(dir.path(), blank(), blank());
    std::fs::remove_file(report.join(crate::report::shot_picture("mac.welcome.a"))).unwrap();
    let mut pair = judged(dir.path(), &report, redrawn(), "redrawn", blank());
    // The base found no area on the old board, so the area is new, though
    // its shot has it against the redrawn board too.
    let against = pair.against.clone().unwrap();
    assert!(a_region_is_new(&mut pair, against));
    assert_eq!(
        old_board_line(&pair).unwrap(),
        "mac.welcome.a: the branch changes its board and the base's run keeps no picture of its shot, so it is compared with what the base found on the old board"
    );
}

#[test]
fn pixels_that_stayed_in_place_are_held_when_the_frame_s_offset_changed() {
    // The base's texts sit one cell below the board's and the branch's do
    // not, while the block stays where it was.
    let board = || (blocks_picture(&[]), &[(0, 0), (0, 1)][..]);
    let block = || blocks_picture(&[(2, 1)]);
    let dir = tempfile::tempdir().unwrap();
    let report = base_report(dir.path(), board(), (block(), &[(0, 1), (0, 2)]));
    let mut pair = judged(
        dir.path(),
        &report,
        board(),
        "board",
        (block(), &[(0, 0), (0, 1)]),
    );
    assert_eq!(pair.offset, (0.0, 0.0));
    assert_eq!(regions_of(&pair), 1);
    let against = pair.against.clone().unwrap();
    assert!(!a_region_is_new(&mut pair, against));
}

/// Whether a moved element of the branch's pair is new: a board with three
/// texts, a base whose frame sits one cell low, and a branch whose first two
/// texts are where the board has them and whose third is at <third>. The base
/// draws a block at (2, 2), and the branch draws one at <block>.
fn a_move_is_new(third: (u32, u32), block: (u32, u32)) -> bool {
    let board = || (blocks_picture(&[]), &[(0, 0), (0, 1), (2, 1)][..]);
    let dir = tempfile::tempdir().unwrap();
    let report = base_report(
        dir.path(),
        board(),
        (blocks_picture(&[(2, 2)]), &[(0, 1), (0, 2), (2, 2)]),
    );
    let shot = [(0, 0), (0, 1), third];
    let pair = judged(
        dir.path(),
        &report,
        board(),
        "board",
        (blocks_picture(&[block]), &shot),
    );
    let moved = |w: &Warning| matches!(w, Warning::Moved { .. });
    assert!(pair.warnings.iter().any(moved));
    pair.new_warnings().any(moved)
}

#[test]
fn an_element_that_stayed_in_the_window_has_no_new_move_when_the_frame_s_offset_changed() {
    assert!(!a_move_is_new((2, 2), (2, 2)));
}

#[test]
fn an_element_that_moved_in_the_window_away_from_the_board_has_a_new_move() {
    assert!(a_move_is_new((2, 3), (2, 3)));
}

#[test]
fn an_element_that_moved_under_pixels_that_did_not_change_has_no_new_move() {
    // The element's box moves and the picture stays, as for one under a sheet.
    assert!(!a_move_is_new((2, 3), (2, 2)));
}

/// The warnings of a screen with three texts, whose shot draws white where
/// the board draws grey and has the third text a cell lower, with the system's
/// material in <materials>.
fn warnings_with_material(materials: Vec<crate::shots::Bounds>) -> Vec<Warning> {
    let every_cell: Vec<(u32, u32)> = (0..16).map(|at| (at % 4, at / 4)).collect();
    let mut list = cells_list(&[(0, 0), (0, 1), (2, 2)]);
    list.materials = materials;
    let shot = Shot {
        list,
        picture: blocks_picture(&every_cell),
    };
    compare_pair(
        &name("ios.welcome.a"),
        Drawn {
            list: cells_list(&[(0, 0), (0, 1), (2, 1)]),
            picture: blocks_picture(&[]),
            png: "board.png".into(),
            hash: "board".to_string(),
        },
        &shot,
        "shot.png".into(),
    )
    .warnings
}

#[test]
fn no_colour_or_area_inside_the_system_s_material_warns_and_a_moved_row_still_does() {
    let colours_or_areas = |warnings: &[Warning]| {
        warnings
            .iter()
            .filter(|w| !matches!(w, Warning::Moved { .. }))
            .count()
    };
    let without = warnings_with_material(Vec::new());
    assert!(colours_or_areas(&without) > 0);
    let within = warnings_with_material(vec![crate::shots::Bounds {
        x: 0.0,
        y: 0.0,
        width: 64.0,
        height: 64.0,
    }]);
    assert_eq!(colours_or_areas(&within), 0, "{within:?}");
    assert!(within.iter().any(|w| matches!(w, Warning::Moved { .. })));
}
