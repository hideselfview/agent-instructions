use super::*;
use crate::testing::{Scratch, design_system, git, repo, run_script};
use serde_json::{Value, json};
use std::path::PathBuf;

/// A repo whose origin/main holds four boards on two pages, a design system
/// with one color in one group with a scene, one text style and a component
/// `Row`, and nothing else at HEAD. Returns the repo and origin/main's commit.
fn designs_repo(scratch: &Scratch) -> (PathBuf, String) {
    let dir = scratch.dir.join("repo");
    repo(&dir, "");
    design_system(&dir, "1", ".bundle { color: red; }", "window.Demo = {};");
    let write = |rel: &str, text: &str| {
        let path = dir.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    write(
        "design/system/tokens.json",
        &json!({
            "name": "demo",
            "color": { "themes": [{ "id": "dark", "name": "Dark" }, { "id": "light", "name": "Light" }],
                "tokens": [{ "name": "bg", "value": { "dark": "#111111", "light": "#EEEEEE" } }] },
            "type": { "families": { "sans": "Inter, sans-serif" },
                "groups": [{ "family": "sans", "styles": [
                    { "name": "title", "fontSize": "20px", "fontWeight": 600, "sample": "Low Tide Hours" }] }] },
            "spacing": { "tokens": [{ "name": "tokens", "value": "1" }] },
        })
        .to_string(),
    );
    write(
        "design/system/colors.json",
        &json!({
            "ground": "bg",
            "groups": [{ "name": "Surfaces", "about": "Behind everything.",
                "clusters": [{ "colors": ["bg"] }], "scene": "surfaces" }],
        })
        .to_string(),
    );
    write(
        "design/system/colors/surfaces.html",
        "<div data-color=\"bg\" style=\"background: var(--bg)\">window</div>",
    );
    write(
        "design/system/components/Row/preview.html",
        "<!-- @dsCard section=\"macOS\" group=\"Rows\" height=120 -->\n<!doctype html>\n<html><head><title>Row</title></head><body><script>draw()</script></body></html>",
    );
    write(
        "design/system/groups.json",
        &json!([{ "name": "macOS", "about": "The Mac's own.", "groups": [
            { "name": "Rows", "about": "The rows.", "components": ["Row"] },
        ] }])
        .to_string(),
    );
    for name in ["A", "B", "C", "D"] {
        write(
            &format!("design/mocks/{name}.dc.html"),
            &format!("<x-dc><p>board {name}</p></x-dc>"),
        );
    }
    write(
        "design/mocks/canvas.json",
        &json!({
            "v": 3,
            "pages": [{ "id": "one", "name": "One" }, { "id": "two", "name": "Two" }],
            "boards": {
                "A.dc.html": { "page": "two", "title": "Right", "x": 500, "y": 0, "w": 400, "h": 300 },
                "B.dc.html": { "page": "two", "title": "Left", "x": 0, "y": 0, "w": 412, "h": 916 },
                "C.dc.html": { "x": 0, "y": 0, "w": 100, "h": 100 },
                "D.dc.html": { "page": "one", "title": "No size", "x": 0, "y": 900 },
                "E.dc.html": { "page": "one", "title": "No place", "w": 100, "h": 100 },
            },
            "notes": {
                "r1": { "page": "two", "x": 0, "y": 0, "kind": "title1", "w": 240, "text": "Rows: Android" },
                "r2": { "page": "two", "x": 0, "y": 400, "kind": "title1", "w": 240, "text": "Rows: macOS" },
                "r0": { "x": 0, "y": 900, "kind": "title1", "w": 240, "text": "Alone" },
                "words": { "page": "two", "x": 0, "y": 50, "size": 24, "w": 420, "text": "Not a heading" },
            },
        })
        .to_string(),
    );
    git(&dir, &["add", "design"]);
    git(&dir, &["commit", "-q", "-m", "designs"]);
    let commit = crate::lists::design_paths::full_sha(&dir, "HEAD").unwrap();
    git(&dir, &["update-ref", "refs/remotes/origin/main", &commit]);
    // What HEAD holds after origin/main is not drawn.
    git(&dir, &["rm", "-q", "-r", "design/mocks"]);
    git(&dir, &["commit", "-q", "-m", "gone"]);
    (dir, commit)
}

fn page_data(page: &str) -> Value {
    let start = page
        .find("<script type=\"application/json\" id=\"data\">")
        .expect("the data")
        + "<script type=\"application/json\" id=\"data\">".len();
    let end = start + page[start..].find("</script>").unwrap();
    serde_json::from_str(&page[start..end]).unwrap()
}

#[test]
fn the_page_has_each_page_of_the_index_with_its_boards_at_their_canvas_places_at_origin_main() {
    let scratch = Scratch::new("designs-page");
    let (dir, commit) = designs_repo(&scratch);
    let page = page(
        "demo",
        &dir,
        &scratch.dir.join("cache"),
        Ok(Standing::default()),
        None,
    )
    .unwrap();
    assert!(!page.contains("@@"), "every marker is filled");
    let data = page_data(&page);
    assert_eq!(data["commit"], json!(commit));
    assert_eq!(data["base"], json!(format!("/designs/demo/{commit}")));
    assert_eq!(
        data["pages"],
        json!([
            { "id": "one", "name": "One", "headings": [{ "name": "Alone", "y": 900.0, "boards": ["C"] }], "boards": [
                { "name": "C", "title": null, "x": 0.0, "y": 0.0, "w": 100, "h": 100 },
                { "name": "D", "title": "No size",
                  "error": "design/mocks/canvas.json gives no width and height for D.dc.html" },
                { "name": "E", "title": "No place",
                  "error": "design/mocks/canvas.json gives no x and y for E.dc.html" },
            ] },
            { "id": "two", "name": "Two", "headings": [{ "name": "Rows", "subs": [
                { "name": "Android", "y": 0.0, "boards": ["A", "B"] }, { "name": "macOS", "y": 400.0, "boards": [] }] }], "boards": [
                { "name": "A", "title": "Right", "x": 500.0, "y": 0.0, "w": 400, "h": 300 },
                { "name": "B", "title": "Left", "x": 0.0, "y": 0.0, "w": 412, "h": 916 },
            ] },
        ])
    );
    assert_eq!(
        data["system"],
        json!({
            "styles": [{ "name": "title", "css": "font-family: Inter, sans-serif; font-size: 20px; font-weight: 600",
                "words": "Low Tide Hours" }],
        })
    );
    assert_eq!(
        data["colors"],
        json!({
            "themes": [{ "id": "dark", "name": "Dark" }, { "id": "light", "name": "Light" }],
            "switches": [],
            "comparison": null,
            "groups": [{ "name": "Surfaces", "about": "Behind everything.", "colors": ["bg"] }],
        })
    );
    assert_eq!(
        data["components"],
        json!({
            "sections": [{ "name": "macOS", "about": "The Mac's own.", "groups": [
                { "name": "Rows", "about": "The rows.",
                  "cards": [{ "name": "Row", "height": 120 }], "subgroups": [] },
            ] }],
            "problems": [],
        })
    );
}

#[test]
fn a_design_system_that_cannot_be_read_shows_its_problem_and_a_bad_index_fails_the_page() {
    let scratch = Scratch::new("designs-page-problems");
    let (dir, commit) = designs_repo(&scratch);
    git(&dir, &["checkout", "-q", &commit]);
    std::fs::write(dir.join("design/system/tokens.json"), "{").unwrap();
    std::fs::write(dir.join("design/mocks/canvas.json"), "{\"boards\": {}}").unwrap();
    git(&dir, &["commit", "-q", "-am", "broken"]);
    let broken = crate::lists::design_paths::full_sha(&dir, "HEAD").unwrap();
    git(&dir, &["update-ref", "refs/remotes/origin/main", &broken]);
    let error = page(
        "demo",
        &dir,
        &scratch.dir.join("cache"),
        Ok(Standing::default()),
        None,
    )
    .unwrap_err()
    .text();
    assert!(error.contains("canvas.json lists no pages"), "{error}");
    git(
        &dir,
        &["checkout", "-q", &commit, "--", "design/mocks/canvas.json"],
    );
    git(&dir, &["commit", "-q", "-m", "index back"]);
    let fixed = crate::lists::design_paths::full_sha(&dir, "HEAD").unwrap();
    git(&dir, &["update-ref", "refs/remotes/origin/main", &fixed]);
    let data = page_data(
        &page(
            "demo",
            &dir,
            &scratch.dir.join("cache"),
            Ok(Standing::default()),
            None,
        )
        .unwrap(),
    );
    let error = data["system"]["error"].as_str().unwrap();
    assert!(error.contains("design/system/tokens.json"), "{error}");
    let error = data["colors"]["error"].as_str().unwrap();
    assert!(error.contains("design/system/colors.json"), "{error}");
    assert_eq!(
        data["components"]["sections"][0]["groups"][0]["cards"][0]["name"],
        json!("Row")
    );
}

#[test]
fn a_frame_draws_its_board_or_its_preview_at_the_commit_the_page_names() {
    let scratch = Scratch::new("designs-frames");
    let (dir, commit) = designs_repo(&scratch);
    let dirs = scratch.places().design_dirs();
    let drawn = board(&dir, &commit, "A", &dirs).unwrap();
    assert!(drawn.contains("<html data-theme=\"dark\">") && drawn.contains("board A"));
    let error = board(&dir, "HEAD", "A", &dirs).unwrap_err().text();
    assert!(error.contains("is not there"), "{error}");
    let card = preview(&dir, &commit, "Row", &dirs).unwrap();
    let order: Vec<usize> = [
        "<head>",
        "previewWidth",
        "--tokens: 1",
        ".bundle { color: red; }",
        "react.production.min.js",
        "window.Demo",
        "<title>Row</title>",
        "draw()",
    ]
    .iter()
    .map(|part| {
        card.find(part)
            .unwrap_or_else(|| panic!("{part} in {card}"))
    })
    .collect();
    assert!(order.windows(2).all(|w| w[0] < w[1]), "{order:?}");
    let error = preview(&dir, &commit, "../Row", &dirs).unwrap_err().text();
    assert!(error.contains("is no component"), "{error}");
}

/// A review page's frame of a component's preview is the Designs page's
/// frame, with the script that answers where a selector's elements are.
#[test]
fn a_review_frame_draws_the_preview_and_answers_the_pages_circles() {
    let scratch = Scratch::new("designs-review-preview");
    let (dir, commit) = designs_repo(&scratch);
    let dirs = scratch.places().design_dirs();
    let frame = preview_frame(
        Source::Commit {
            repo: &dir,
            rev: &commit,
        },
        "Row",
        &dirs,
        true,
    )
    .unwrap();
    for part in [
        "previewWidth",
        "previewLaidOut",
        "designCircles",
        "designBoxes",
        "window.Demo",
        "draw()",
    ] {
        assert!(frame.contains(part), "{part} in {frame}");
    }
    let plain = preview(&dir, &commit, "Row", &dirs).unwrap();
    assert!(!plain.contains("designCircles"));
}

/// A preview's frame reads a row's name with the selector that the
/// `shots-preview` line gives at the commit the frame draws, and with none
/// where that commit has no `.app-build`.
#[test]
fn a_preview_frame_reads_row_names_with_the_selector_of_its_commits_app_build() {
    let scratch = Scratch::new("designs-preview-names");
    let (dir, without) = designs_repo(&scratch);
    let dirs = scratch.places().design_dirs();
    let commit = |config: &str| {
        std::fs::write(dir.join(".app-build"), config).unwrap();
        git(&dir, &["add", ".app-build"]);
        git(&dir, &["commit", "-q", "-m", "app-build"]);
        crate::lists::design_paths::full_sha(&dir, "HEAD").unwrap()
    };
    let named = commit("shots-preview .row .row-title .row-cell\n");
    let unmarked = commit("shots-preview-calls N\n");
    let broken = commit("shots-preview .row\n");
    std::fs::write(
        dir.join(".app-build"),
        "shots-preview a .in-the-worktree b\n",
    )
    .unwrap();
    let selector = |commit: &str| {
        let frame = preview(&dir, commit, "Row", &dirs).unwrap();
        let (_, rest) = frame.split_once("const NAME_SELECTOR = ").unwrap();
        rest.split_once(';').unwrap().0.to_string()
    };
    assert_eq!(selector(&named), "\".row-title\"");
    assert_eq!(selector(&without), "null");
    assert_eq!(selector(&unmarked), "null");
    let error = preview(&dir, &broken, "Row", &dirs).unwrap_err().text();
    assert!(
        error.contains(&format!("{broken}:.app-build")) && error.contains("needs the selectors"),
        "{error}"
    );
}

#[test]
fn a_commit_is_forty_hex_digits() {
    assert!(is_commit(&"a1".repeat(20)));
    assert!(!is_commit("HEAD"));
    assert!(!is_commit(&"g1".repeat(20)));
    assert!(!is_commit(&"a1".repeat(19)));
}

#[test]
fn the_page_offers_publishing_only_where_canvases_toml_names_the_artifacts() {
    let scratch = Scratch::new("designs-publishing");
    let (dir, _) = designs_repo(&scratch);
    let cache = scratch.dir.join("cache");
    let data = page_data(&page("demo", &dir, &cache, Ok(Standing::default()), None).unwrap());
    assert_eq!(data["publish"], json!({ "canvas": false }));
    git(&dir, &["checkout", "-q", "origin/main"]);
    std::fs::write(
        dir.join(CANVASES),
        "[[canvas]]\ntitle = \"demo boards\"\nlaunch = \"one\"\npages = [\"one\", \"two\"]\n\n[design_system]\ntitle = \"demo design system\"\n",
    )
    .unwrap();
    git(&dir, &["add", CANVASES]);
    git(&dir, &["commit", "-q", "-m", "canvases"]);
    let commit = crate::lists::design_paths::full_sha(&dir, "HEAD").unwrap();
    git(&dir, &["update-ref", "refs/remotes/origin/main", &commit]);
    let data = page_data(&page("demo", &dir, &cache, Ok(Standing::default()), None).unwrap());
    assert_eq!(
        data["publish"],
        json!({
            "canvas": true,
            "standing": { "latest": null },
        })
    );
    let unreadable = page(
        "demo",
        &dir,
        &cache,
        Err(crate::fail::Fail::Message("the store is gone".into())),
        None,
    )
    .unwrap();
    assert_eq!(
        page_data(&unreadable)["publish"],
        json!({ "error": "the store is gone" })
    );
}

#[test]
fn the_system_tab_gets_the_sections_groups_and_subgroups_in_the_order_groups_json_lists_them() {
    let scratch = Scratch::new("designs-groups");
    let (dir, _) = designs_repo(&scratch);
    git(&dir, &["checkout", "-q", "origin/main"]);
    let preview = |name: &str, section: &str, group: &str, height: u64| {
        let path = dir.join(format!("design/system/components/{name}/preview.html"));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            path,
            format!("<!-- @dsCard section=\"{section}\" group=\"{group}\" height={height} -->\n<!doctype html>"),
        )
        .unwrap();
    };
    preview("Button", "macOS", "Alpha", 60);
    preview("Avatar", "macOS", "Alpha", 90);
    preview("AndroidButton", "Android", "Alpha", 40);
    preview("Orphan", "macOS", "Rows", 30);
    std::fs::write(
        dir.join("design/system/groups.json"),
        json!([
            { "name": "macOS", "about": "The Mac's own.", "groups": [
                { "name": "Rows", "about": "Listed first.", "components": ["Row"] },
                { "name": "Alpha", "about": "Listed second.", "subgroups": [
                    { "name": "Second", "about": "Listed first in Alpha.", "components": ["Button"] },
                    { "name": "First", "about": "Listed last in Alpha.", "components": ["Avatar"] },
                ] },
            ] },
            { "name": "Android", "about": "Android's own.", "groups": [
                { "name": "Alpha", "about": "Android's Alpha.", "components": ["AndroidButton"] },
            ] },
        ])
        .to_string(),
    )
    .unwrap();
    git(&dir, &["add", "design"]);
    git(&dir, &["commit", "-q", "-m", "groups"]);
    let commit = crate::lists::design_paths::full_sha(&dir, "HEAD").unwrap();
    git(&dir, &["update-ref", "refs/remotes/origin/main", &commit]);
    let data = page_data(
        &page(
            "demo",
            &dir,
            &scratch.dir.join("cache"),
            Ok(Standing::default()),
            None,
        )
        .unwrap(),
    );
    assert_eq!(
        data["components"],
        json!({
            "sections": [
                { "name": "macOS", "about": "The Mac's own.", "groups": [
                    { "name": "Rows", "about": "Listed first.",
                      "cards": [{ "name": "Row", "height": 120 }], "subgroups": [] },
                    { "name": "Alpha", "about": "Listed second.", "cards": [], "subgroups": [
                        { "name": "Second", "about": "Listed first in Alpha.",
                          "cards": [{ "name": "Button", "height": 60 }] },
                        { "name": "First", "about": "Listed last in Alpha.",
                          "cards": [{ "name": "Avatar", "height": 90 }] },
                    ] },
                ] },
                { "name": "Android", "about": "Android's own.", "groups": [
                    { "name": "Alpha", "about": "Android's Alpha.",
                      "cards": [{ "name": "AndroidButton", "height": 40 }], "subgroups": [] },
                ] },
            ],
            "problems": ["design/system/groups.json lists no group for Orphan."],
        })
    );
}

/// The nodes of a page's design system tab as the filter's script reads
/// them: each has classes, an optional `data-name`, and children.
const FAKE_DOM: &str = r#"
class Node {
  constructor(classes, name, children = []) {
    this.classes = classes; this.dataset = name === undefined ? {} : {name};
    this.hidden = false; this.children = children; this.attrs = {};
  }
  all() { return this.children.flatMap(c => [c, ...c.all()]); }
  querySelectorAll(selector) {
    if (selector === "[data-none]") return this.all().filter(n => "none" in n.attrs);
    if (selector === "[data-name]") return this.all().filter(n => "name" in n.dataset);
    const wanted = selector.split(",").map(s => s.trim().slice(1));
    return this.all().filter(n => n.classes.some(c => wanted.includes(c)));
  }
  remove() { for (const n of [this, ...this.all()]) n.removed = true; }
  append(node) { this.children.push(node); }
}
const item = name => new Node(["ds-comp"], name);
const rows = [item("Row"), item("Button"), item("Avatar")];
const sub = new Node(["ds-sub"], undefined, [new Node(["ds-cards"], undefined, [rows[1]])]);
const first = new Node(["ds-group"], undefined, [new Node(["ds-cards"], undefined, [rows[0]])]);
const second = new Node(["ds-group"], undefined, [sub, new Node(["ds-cards"], undefined, [rows[2]])]);
const shared = new Node(["ds-part"], undefined, [first]);
const mac = new Node(["ds-part"], undefined, [second]);
const main = new Node(["ds-sec"], undefined, [shared, mac]);
const none = () => { const n = new Node(["dz-sub"]); n.attrs.none = ""; return n; };
const shownNames = () => rows.filter(r => !r.hidden).map(r => r.dataset.name);
const groupsShown = () => [shared, first, mac, second, sub].map(p => !p.hidden);
"#;

fn filter_run(steps: &str) -> Value {
    let script = format!(
        "{}\n{FAKE_DOM}\nconst out = [];\n{steps}",
        include_str!("designs_filter.js")
    );
    run_script(&script, "out")
}

#[test]
fn the_filter_keeps_the_components_whose_names_hold_the_text_and_hides_empty_groups_and_sections() {
    let steps = r#"
      filterParts(main, "", none);
      out.push([shownNames(), groupsShown()]);
      filterParts(main, "butt", none);
      out.push([shownNames(), groupsShown()]);
      filterParts(main, "row", none);
      out.push([shownNames(), groupsShown()]);
      filterParts(main, "", none);
      out.push([shownNames(), groupsShown()]);
    "#;
    assert_eq!(
        filter_run(steps),
        json!([
            [["Row", "Button", "Avatar"], [true, true, true, true, true]],
            [["Button"], [false, false, true, true, true]],
            [["Row"], [true, true, false, false, false]],
            [["Row", "Button", "Avatar"], [true, true, true, true, true]],
        ])
    );
}

#[test]
fn the_filter_says_so_when_no_component_matches_and_stops_saying_it_when_one_does() {
    let steps = r#"
      filterParts(main, "zzz", none);
      out.push([shownNames(), main.children.filter(c => "none" in c.attrs).length]);
      filterParts(main, "zzz", none);
      out.push(main.children.filter(c => "none" in c.attrs && !c.removed).length);
      filterParts(main, "avatar", none);
      out.push([shownNames(), main.children.filter(c => "none" in c.attrs && !c.removed).length]);
    "#;
    assert_eq!(filter_run(steps), json!([[[], 1], 1, [["Avatar"], 0]]));
}

#[test]
fn the_page_carries_the_filter_script_the_tests_run() {
    let scratch = Scratch::new("designs-filter-page");
    let (dir, _) = designs_repo(&scratch);
    let page = page(
        "demo",
        &dir,
        &scratch.dir.join("cache"),
        Ok(Standing::default()),
        None,
    )
    .unwrap();
    assert!(page.contains(include_str!("designs_filter.js")));
}

fn contents_run(steps: &str) -> Value {
    let script = format!(
        "{}\nconst out = [];\n{steps}",
        include_str!("designs_contents.js")
    );
    run_script(&script, "out")
}

/// A canvas page's headings and boards for the contents column: "Rows" drawn
/// for Android (y 0) and macOS (y 400), then "Alone" (y 900). Boards a and b
/// stand in the Android row, c in the macOS row, d under "Alone".
const CANVAS_PAGE: &str = r#"
const headings = [
  {name: "Rows", subs: [{name: "Android", y: 0, boards: ["a", "b"]}, {name: "macOS", y: 400, boards: ["c"]}]},
  {name: "Alone", y: 900, boards: ["d"]},
];
const board = (name, x, y, w) => ({name, x, y, w, h: 100});
const boards = [board("a", 20, 10, 100), board("b", 200, 30, 100), board("c", 50, 410, 300), board("d", 0, 950, 50)];
const names = entries => entries.map(e => [e.name, e.subs.map(s => s.name)]);
"#;

#[test]
fn the_contents_column_of_a_canvas_page_lists_its_headings_and_a_platform_pair_as_one_entry() {
    let steps = format!(
        "{CANVAS_PAGE}{}",
        r#"
      out.push(names(boardEntries(headings, boards)));
      out.push(names(boardEntries(headings, boards.filter(b => b.name === "c" || b.name === "d"))));
      out.push(names(boardEntries(headings, boards.filter(b => b.name === "d"))));
      out.push(names(boardEntries(headings, [])));
    "#
    );
    assert_eq!(
        contents_run(&steps),
        json!([
            [["Rows", ["Android", "macOS"]], ["Alone", []]],
            [["Rows", ["macOS"]], ["Alone", []]],
            [["Alone", []]],
            [],
        ])
    );
}

#[test]
fn the_current_entry_is_the_row_that_holds_the_views_centre() {
    let steps = format!(
        "{CANVAS_PAGE}{}",
        r#"
      const entries = boardEntries(headings, boards);
      for (const y of [-500, 0, 399, 400, 899, 900, 5000]) out.push(rowAt(entries, y).name);
      out.push(rowAt([], 0));
    "#
    );
    assert_eq!(
        contents_run(&steps),
        json!([
            "Android", "Android", "Android", "macOS", "macOS", "Alone", "Alone", null
        ])
    );
}

#[test]
fn a_click_on_an_entry_goes_to_the_box_of_the_boards_in_its_row() {
    let steps = format!(
        "{CANVAS_PAGE}{}",
        r#"
      const [rows, alone] = boardEntries(headings, boards);
      out.push(rowBox(rows.subs[0].row), rowBox(rows.subs[1].row), rowBox(alone.row), rows.row === rows.subs[0].row);
    "#
    );
    assert_eq!(
        contents_run(&steps),
        json!([
            { "left": 20, "top": 10, "width": 280 },
            { "left": 50, "top": 410, "width": 300 },
            { "left": 0, "top": 950, "width": 50 },
            true,
        ])
    );
}

#[test]
fn the_page_carries_the_contents_script_the_tests_run() {
    let scratch = Scratch::new("designs-contents-page");
    let (dir, _) = designs_repo(&scratch);
    let page = page(
        "demo",
        &dir,
        &scratch.dir.join("cache"),
        Ok(Standing::default()),
        None,
    )
    .unwrap();
    assert!(page.contains(include_str!("designs_contents.js")));
}
