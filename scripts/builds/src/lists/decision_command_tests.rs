use super::*;
use crate::fail::Fail;
use crate::lists::decision::NewDecision;
use crate::lists::fixtures::{NOON, db, draft, item, make_store, read, stamp, state_of};
use crate::lists::{Lists, PlanRef, Wait};
use crate::testing::Scratch;
use rusqlite::Connection;

fn refusal(result: Result<()>) -> String {
    match result.unwrap_err() {
        Fail::Exit(code) => panic!("exit {code}"),
        error => error.text(),
    }
}

fn run(tool: &Tool, command: &str) -> Result<()> {
    let words: Vec<String> = command.split_whitespace().map(str::to_string).collect();
    decision_words(tool, &words)
}

/// A tool whose clock is `NOON` and whose store `demo` holds what <build>
/// puts in it, written around the code check.
fn tool_with(scratch: &Scratch, build: impl FnOnce(&Connection)) -> Tool {
    let mut tool = scratch.tool(0);
    tool.now = NOON;
    let store = make_store(&tool.places, &["bae", "coven"]);
    let db = crate::db::open(&store.database(), crate::db::Make::Never).unwrap();
    build(&db);
    tool
}

fn state(tool: &Tool) -> Lists {
    Store::named(&tool.places, "demo").unwrap().load().unwrap()
}

fn bytes(tool: &Tool) -> String {
    state_of(&Store::named(&tool.places, "demo").unwrap())
}

fn request(scratch: &Scratch, name: &str, json: &str) -> String {
    let path = scratch.dir.join(name);
    std::fs::write(&path, json).unwrap();
    path.display().to_string()
}

const BASE: &str =
    r#""title": "Use one store", "by": "person", "body": "One store, because two drift.""#;

fn add(tool: &Tool, scratch: &Scratch, name: &str, json: &str) -> Result<()> {
    let file = request(scratch, name, json);
    run(
        tool,
        &format!("add --request {file} --project demo --by tester"),
    )
}

#[test]
fn add_records_the_decision_dated_today_with_no_work() {
    let scratch = Scratch::new("decision-add");
    let tool = tool_with(&scratch, |_| ());
    add(
        &tool,
        &scratch,
        "r.json",
        &format!(r#"{{{BASE}, "no_work": "nothing to build"}}"#),
    )
    .unwrap();
    let after = state(&tool);
    let decision = &after.decisions[0];
    assert_eq!(
        (decision.title.as_str(), decision.by.as_str()),
        ("Use one store", "person")
    );
    assert_eq!(decision.date, crate::text::local_day(NOON));
    assert_eq!(
        (decision.question, decision.replaces, decision.work.len()),
        (None, None, 0)
    );
    assert_eq!(
        (decision.recorded.by.as_str(), after.version),
        ("tester", 4)
    );
    let log = crate::lists::store::read_log(
        &crate::db::open_reader(&Store::named(&tool.places, "demo").unwrap().database())
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    assert!(log.last().unwrap().3.starts_with("decision add"));
}

#[test]
fn add_makes_its_work_from_the_decision() {
    let scratch = Scratch::new("decision-work");
    let tool = tool_with(&scratch, |_| ());
    let work = r#"[{"title": "Build the one store now", "area": "Alpha", "details": "d", "for": "coordinator",
                    "waits": [{"condition": {"text": "a quiet machine", "until": "coordinator"}}], "brief": null, "priority": null}]"#;
    add(
        &tool,
        &scratch,
        "r.json",
        &format!(r#"{{{BASE}, "work": {work}}}"#),
    )
    .unwrap();
    let after = state(&tool);
    let decision = &after.decisions[0];
    assert_eq!(decision.work, [after.items[0].id]);
    assert_eq!(after.items[0].origin, Some(decision.id));
    assert_eq!(
        after.items[0].waits,
        [Wait::condition(
            "a quiet machine",
            crate::lists::Ender::Coordinator
        )]
    );
}

#[test]
fn add_refuses_work_and_no_work_together_or_neither() {
    let scratch = Scratch::new("decision-workwhy");
    let tool = tool_with(&scratch, |_| ());
    let before = bytes(&tool);
    let both = refusal(add(
        &tool,
        &scratch,
        "a.json",
        &format!(r#"{{{BASE}, "work": [], "no_work": "none"}}"#),
    ));
    assert!(both.contains("not both"), "{both}");
    let neither = refusal(add(&tool, &scratch, "b.json", &format!("{{{BASE}}}")));
    assert!(
        neither.contains("`work`") && neither.contains("`no_work`"),
        "{neither}"
    );
    let empty = refusal(add(
        &tool,
        &scratch,
        "c.json",
        &format!(r#"{{{BASE}, "no_work": " "}}"#),
    ));
    assert!(empty.contains("needs its reason"), "{empty}");
    assert_eq!(bytes(&tool), before);
}

#[test]
fn add_refuses_an_empty_body_title_or_decider() {
    let scratch = Scratch::new("decision-empty");
    let tool = tool_with(&scratch, |_| ());
    let before = bytes(&tool);
    let no_body = refusal(add(
        &tool,
        &scratch,
        "a.json",
        r#"{"title": "T", "by": "person", "body": " ", "no_work": "x"}"#,
    ));
    assert!(no_body.contains("body is empty"), "{no_body}");
    let no_title = refusal(add(
        &tool,
        &scratch,
        "b.json",
        r#"{"title": "", "by": "person", "body": "b", "no_work": "x"}"#,
    ));
    assert!(no_title.contains("title is empty"), "{no_title}");
    let no_by = refusal(add(
        &tool,
        &scratch,
        "c.json",
        r#"{"title": "T", "by": " ", "body": "b", "no_work": "x"}"#,
    ));
    assert!(no_by.contains("names who decided"), "{no_by}");
    assert_eq!(bytes(&tool), before);
}

#[test]
fn add_refuses_a_request_with_a_question_or_an_unknown_field() {
    let scratch = Scratch::new("decision-fields");
    let tool = tool_with(&scratch, |_| ());
    let before = bytes(&tool);
    let message = refusal(add(
        &tool,
        &scratch,
        "a.json",
        &format!(r#"{{{BASE}, "no_work": "x", "question": 2}}"#),
    ));
    assert!(message.contains("unknown field `question`"), "{message}");
    let message = refusal(add(
        &tool,
        &scratch,
        "b.json",
        &format!(r#"{{{BASE}, "no_work": "x", "replaced_by": 2}}"#),
    ));
    assert!(message.contains("unknown field `replaced_by`"), "{message}");
    assert_eq!(bytes(&tool), before);
}

#[test]
fn add_refuses_a_replaces_that_is_no_decision() {
    let scratch = Scratch::new("decision-replaces");
    let mut some_item = Id(0);
    let tool = tool_with(&scratch, |db| some_item = item(db, vec![]));
    let before = bytes(&tool);
    for target in [some_item.0, 99] {
        let message = refusal(add(
            &tool,
            &scratch,
            "a.json",
            &format!(r#"{{{BASE}, "no_work": "x", "replaces": {target}}}"#),
        ));
        assert!(message.contains("is not a decision"), "{message}");
    }
    assert_eq!(bytes(&tool), before);
}

#[test]
fn replaced_by_is_derived_and_never_stored() {
    let scratch = Scratch::new("decision-replaced-by");
    let tool = tool_with(&scratch, |_| ());
    add(
        &tool,
        &scratch,
        "a.json",
        &format!(r#"{{{BASE}, "no_work": "x"}}"#),
    )
    .unwrap();
    let first = state(&tool).decisions[0].id;
    add(&tool, &scratch, "b.json", &format!(r#"{{"title": "Use two stores", "by": "person", "body": "Revised.", "no_work": "x", "replaces": {}}}"#, first.0)).unwrap();
    let after = state(&tool);
    let second = after.decisions[1].id;
    assert_eq!(after.decisions[1].replaces, Some(first));
    assert_eq!(derive::replaced_by(&after, first), Some(second));
    assert_eq!(derive::replaced_by(&after, second), None);
    assert!(!bytes(&tool).contains("replaced_by"));
    assert!(
        render(&after, &after.decisions[0])
            .contains(&format!("replaced by {second} \"Use two stores\""))
    );
    assert!(
        render(&after, &after.decisions[1])
            .contains(&format!("replaces {first} \"Use one store\""))
    );
}

#[test]
fn add_refuses_a_brief_that_is_no_file_and_a_draft_the_item_rules_refuse() {
    let scratch = Scratch::new("decision-brief");
    let tool = tool_with(&scratch, |_| ());
    let before = bytes(&tool);
    let draft = |title: &str, brief: &str| {
        format!(
            r#"{{{BASE}, "work": [{{"title": "{title}", "area": "Alpha", "details": "d", "for": "coordinator", "waits": [], "brief": {brief}, "priority": null}}]}}"#
        )
    };
    let message = refusal(add(
        &tool,
        &scratch,
        "a.json",
        &draft("Build the one store now", r#""no/such/brief.md""#),
    ));
    assert!(message.contains("does not exist"), "{message}");
    let message = refusal(add(&tool, &scratch, "b.json", &draft("Too short", "null")));
    assert!(message.contains("2 words"), "{message}");
    assert_eq!(bytes(&tool), before);
}

#[test]
fn add_with_a_plan_keeps_the_link() {
    let scratch = Scratch::new("decision-plan");
    let tool = tool_with(&scratch, |_| ());
    add(
        &tool,
        &scratch,
        "a.json",
        &format!(r#"{{{BASE}, "no_work": "x", "plan": {{"path": "plans/p.md", "number": "Q2"}}}}"#),
    )
    .unwrap();
    assert_eq!(
        state(&tool).decisions[0].plan,
        Some(PlanRef {
            path: "plans/p.md".into(),
            number: "Q2".into()
        })
    );
}

#[test]
fn edit_changes_title_or_body_and_refuses_the_rest() {
    let scratch = Scratch::new("decision-edit");
    let tool = tool_with(&scratch, |_| ());
    add(
        &tool,
        &scratch,
        "a.json",
        &format!(r#"{{{BASE}, "no_work": "x"}}"#),
    )
    .unwrap();
    let id = state(&tool).decisions[0].id.0;
    let body = request(&scratch, "body.md", "A better body.\n");
    run(
        &tool,
        &format!("edit {id} --title Renamed --body-file {body} --project demo --by tester"),
    )
    .unwrap();
    let after = state(&tool);
    assert_eq!(
        (
            after.decisions[0].title.as_str(),
            after.decisions[0].body.as_str()
        ),
        ("Renamed", "A better body.\n")
    );
    let log = crate::lists::store::read_log(
        &crate::db::open_reader(&Store::named(&tool.places, "demo").unwrap().database())
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    assert!(log.last().unwrap().3.starts_with("decision edit"));

    let before = bytes(&tool);
    let empty = request(&scratch, "empty.md", " \n");
    let cases = [
        (
            format!("edit {id} --project demo --by tester"),
            "changes nothing",
        ),
        (
            format!("edit {id} --body-file {empty} --project demo --by tester"),
            "body is empty",
        ),
        (
            "edit 99 --title X --project demo --by tester".to_string(),
            "is not a decision",
        ),
        (
            format!("edit #{id} --title X --project demo --by tester"),
            "bare numbers",
        ),
    ];
    for (command, expected) in cases {
        let message = refusal(run(&tool, &command));
        assert!(message.contains(expected), "{command}: {message}");
    }
    let empty_title: Vec<String> = [
        "edit",
        &id.to_string(),
        "--title",
        "",
        "--project",
        "demo",
        "--by",
        "tester",
    ]
    .map(str::to_string)
    .to_vec();
    assert!(refusal(decision_words(&tool, &empty_title)).contains("title is empty"));
    assert_eq!(bytes(&tool), before);
}

fn decide(db: &Connection, date: &str, title: &str, body: &str, plan: Option<&str>) -> Id {
    decide_making(db, date, title, body, plan, &[]).decision
}

fn decide_making(
    db: &Connection,
    date: &str,
    title: &str,
    body: &str,
    plan: Option<&str>,
    work: &[crate::lists::item::ItemDraft],
) -> crate::lists::decision::Added {
    let number = format!("Q{}", crate::lists::fixtures::next_id(db).0);
    let new = NewDecision {
        title: title.into(),
        by: "person".into(),
        body: body.into(),
        question: None,
        replaces: None,
        plan: plan.map(|path| PlanRef {
            path: path.into(),
            number,
        }),
    };
    let noon_that_day = crate::testing::local_start_of(date).expect("a real day") + 12 * 3600;
    add_decision(db, &new, work, &stamp(noon_that_day)).unwrap()
}

fn words(text: &str) -> Vec<String> {
    text.split_whitespace().map(str::to_string).collect()
}

#[test]
fn find_matches_every_word_in_title_or_body_ignoring_case_newest_first() {
    let db = db();
    let old = decide(
        &db,
        "2026-11-01",
        "Queue order",
        "Oldest first, because it is fair.",
        None,
    );
    let newer = decide(
        &db,
        "2026-11-10",
        "Fairness of the QUEUE",
        "Nothing here.",
        None,
    );
    let newest_same_day = decide(&db, "2026-11-10", "Other", "the queue is fair", None);
    let _unrelated = decide(&db, "2026-11-12", "Colours", "queue-free", None);
    let lists = read(&db);
    let ids = |found: Vec<&Decision>| found.iter().map(|d| d.id).collect::<Vec<_>>();
    assert_eq!(
        ids(matching(&lists, &words("queue fair"))),
        [newest_same_day, newer, old]
    );
    assert_eq!(
        ids(matching(&lists, &words("FAIR"))),
        [newest_same_day, newer, old]
    );
    assert_eq!(ids(matching(&lists, &words("oldest queue"))), [old]);
    assert!(matching(&lists, &words("queue purple")).is_empty());
}

#[test]
fn find_needs_a_word() {
    let scratch = Scratch::new("decision-find");
    let tool = tool_with(&scratch, |_| ());
    assert!(refusal(run(&tool, "find --project demo")).starts_with("usage: builds decision find"));
    run(&tool, "find anything --project demo").unwrap();
}

#[test]
fn list_filters_by_plan_and_since_newest_first() {
    let db = db();
    let a = decide(&db, "2026-11-01", "A", "b", Some("plans/p.md"));
    let b = decide(&db, "2026-11-05", "B", "b", Some("plans/q.md"));
    let c = decide(&db, "2026-11-09", "C", "b", Some("plans/p.md"));
    let d = decide(&db, "2026-11-09", "D", "b", None);
    let lists = read(&db);
    let ids = |found: Vec<&Decision>| found.iter().map(|d| d.id).collect::<Vec<_>>();
    assert_eq!(ids(listed(&lists, None, None)), [d, c, b, a]);
    assert_eq!(ids(listed(&lists, Some("plans/p.md"), None)), [c, a]);
    assert_eq!(ids(listed(&lists, None, Some("2026-11-05"))), [d, c, b]);
    assert_eq!(
        ids(listed(&lists, Some("plans/p.md"), Some("2026-11-05"))),
        [c]
    );
}

#[test]
fn list_refuses_a_date_that_is_not_one_and_show_reads_one_decision() {
    let scratch = Scratch::new("decision-list");
    let (mut id, mut made) = (Id(0), Id(0));
    let tool = tool_with(&scratch, |db| {
        let added = decide_making(
            db,
            "2026-11-05",
            "Pick one",
            "The body.",
            None,
            &[draft("Do the work numbered 1")],
        );
        (id, made) = (added.decision, added.items[0]);
    });
    assert!(refusal(run(&tool, "list --since 2026-13-01 --project demo")).contains("not a date"));
    assert!(refusal(run(&tool, "list --since yesterday --project demo")).contains("YYYY-MM-DD"));
    run(&tool, "list --since 2026-11-01 --project demo").unwrap();
    run(&tool, &format!("show {} --project demo", id.0)).unwrap();
    assert!(
        refusal(run(&tool, &format!("show {} --project demo", made.0)))
            .contains("is not a decision")
    );
    let after = state(&tool);
    let text = render(&after, &after.decisions[0]);
    assert!(
        text.contains("made item #2 \"Do the work numbered 1\" [open]"),
        "{text}"
    );
    assert!(text.ends_with("The body.\n"), "{text}");
}

#[test]
fn an_unknown_command_or_flag_is_refused() {
    let scratch = Scratch::new("decision-unknown");
    let tool = tool_with(&scratch, |_| ());
    assert!(
        refusal(run(&tool, "frobnicate")).contains("builds decision has no command frobnicate")
    );
    assert!(refusal(decision_words(&tool, &[])).contains("builds decision needs a command"));
    assert!(refusal(run(&tool, "list --nope 1 --project demo")).contains("--nope"));
    assert!(refusal(run(&tool, "add --project demo --by me")).contains("--request is required"));
}
