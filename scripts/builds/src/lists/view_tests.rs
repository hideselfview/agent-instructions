use super::*;
use crate::lists::decision::{NewDecision, add_decision};
use crate::lists::fixtures::{NOON, db, draft, item, question, read, stamp};
use crate::lists::record::close;
use crate::lists::{How, Running, Wait};
use serde_json::{Value, json};

fn view_json(lists: &Lists) -> Value {
    serde_json::to_value(View::build(lists).unwrap()).unwrap()
}

#[test]
fn the_json_has_the_pages_shape() {
    let db = db();
    let q = question(&db);
    let waiting = item(
        &db,
        vec![
            Wait::Question(q),
            Wait::condition("a quiet machine", crate::lists::Ender::Coordinator),
        ],
    );
    let running = item(&db, vec![]);
    crate::lists::running::start(
        &db,
        &[running],
        &[Running {
            worktree: "/d/bae-worktrees/side-2".into(),
            branch: "import-tags".into(),
            brief: "plans/briefs/x.md".into(),
            since: stamp(NOON),
            tier: crate::model_tier::Tier::Implementation,
        }],
    )
    .unwrap();
    let new = NewDecision {
        title: "Chose".into(),
        by: "person".into(),
        body: "why".into(),
        question: None,
        replaces: None,
        plan: None,
    };
    let first = add_decision(&db, &new, &[draft("One two three four five")], &stamp(NOON)).unwrap();
    let second = add_decision(
        &db,
        &NewDecision {
            replaces: Some(first.decision),
            ..new
        },
        &[],
        &stamp(NOON),
    )
    .unwrap();

    let lists = read(&db);
    let json = view_json(&lists);
    assert_eq!(
        (&json["project"], &json["version"], &json["error"]),
        (&json!("demo"), &json!(1), &Value::Null)
    );
    let stack = &json["stack"][0];
    assert_eq!(
        (
            &stack["id"],
            &stack["kind"],
            &stack["effect"],
            &stack["blocked_count"]
        ),
        (
            &json!(q.0),
            &json!("question"),
            &json!("cleanup"),
            &json!(1)
        )
    );
    assert_eq!(
        stack["blocks"],
        json!([{
            "id": waiting.0,
            "title": lists.item(waiting).unwrap().title,
            "priority": null,
            "behind": 0,
            "opened": {"at": NOON + i64::from(waiting.0), "by": "coordinator"},
        }])
    );
    assert_eq!(stack["blocks_nothing"], Value::Null);
    let item_json = json["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == json!(waiting.0))
        .unwrap();
    assert_eq!(
        (&item_json["state"], &item_json["for"]),
        (&json!("waiting"), &json!("coordinator"))
    );
    assert_eq!(
        item_json["waits"][0],
        json!({"kind": "question", "id": q.0, "title": lists.question(q).unwrap().title, "met": false, "closing": null, "on_person": true})
    );
    assert_eq!(
        item_json["waits"][1],
        json!({"kind": "condition", "text": "a quiet machine", "until": "coordinator"})
    );
    let running_json = json["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == json!(running.0))
        .unwrap();
    assert_eq!(running_json["state"], json!("running"));
    let r = &running_json["running"][0];
    assert_eq!(
        (&r["repo"], &r["checkout"], &r["branch"]),
        (&json!("bae"), &json!("side-2"), &json!("import-tags"))
    );
    // Decisions: newest first (same day: higher id first), linked both ways.
    assert_eq!(json["decisions"][0]["id"], json!(second.decision.0));
    assert_eq!(json["decisions"][0]["replaces"], json!(first.decision.0));
    assert_eq!(
        json["decisions"][1]["replaced_by"],
        json!(second.decision.0)
    );
    assert_eq!(json["decisions"][1]["work"][0]["open"], json!(true));
}

#[test]
fn a_failed_store_shows_its_error_and_nothing_else() {
    let json = serde_json::to_value(View::failed("demo", 7, "it is broken".into())).unwrap();
    assert_eq!(
        (&json["error"], &json["version"], &json["stack"]),
        (&json!("it is broken"), &json!(7), &json!([]))
    );
}

#[test]
fn each_question_and_item_carries_its_trail() {
    let db = db();
    let first = crate::lists::fixtures::question(&db);
    crate::lists::tag::add_tags(&db, first, &["screen-reads audit".into()]).unwrap();
    let work = item(&db, vec![]);
    crate::lists::trail::set_origin(&db, crate::lists::trail::Entry::Item, work, first).unwrap();
    let asked = crate::lists::fixtures::question(&db);
    crate::lists::trail::set_origin(&db, crate::lists::trail::Entry::Question, asked, work)
        .unwrap();
    let lists = read(&db);
    let json = view_json(&lists);
    let question = |id: Id| {
        json["stack"]
            .as_array()
            .unwrap()
            .iter()
            .find(|q| q["id"] == json!(id.0))
            .unwrap()
            .clone()
    };
    assert_eq!(
        question(asked)["trail"],
        json!({
            "tags": ["screen-reads audit"],
            "earlier": [
                {"id": first.0, "title": lists.question(first).unwrap().title},
                {"id": work.0, "title": lists.item(work).unwrap().title},
            ],
        })
    );
    assert_eq!(
        json["items"][0]["trail"],
        json!({
            "tags": ["screen-reads audit"],
            "earlier": [{"id": first.0, "title": lists.question(first).unwrap().title}],
        })
    );
    assert_eq!(
        question(first)["trail"],
        json!({"tags": ["screen-reads audit"], "earlier": []})
    );
}

#[test]
fn each_item_counts_the_open_items_that_wait_behind_it() {
    let db = db();
    let first = item(&db, vec![]);
    let second = item(&db, vec![Wait::Item(first)]);
    item(&db, vec![Wait::Item(second)]);
    let json = view_json(&read(&db));
    let behind: Vec<&Value> = json["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| &i["behind"])
        .collect();
    assert_eq!(behind, [&json!(2), &json!(1), &json!(0)]);
}

#[test]
fn a_wait_on_a_closed_question_says_why_the_question_closed() {
    let db = db();
    let q = question(&db);
    let waiting = item(&db, vec![Wait::Question(q)]);
    close(&db, q, How::Settled("rules/x.md".into()), &stamp(NOON)).unwrap();
    let json = view_json(&read(&db));
    let item_json = json["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == json!(waiting.0))
        .unwrap();
    assert_eq!(
        item_json["waits"][0]["closing"],
        json!("settled by rules/x.md")
    );
}

#[test]
fn a_wait_on_a_question_that_is_no_record_fails_instead_of_reading_as_open() {
    let db = db();
    let lists = read(&db);
    let error = crate::lists::show::question_closing_words(&lists, &Wait::Question(Id(99)))
        .unwrap_err()
        .text();
    assert!(error.contains("no record"), "{error}");
}
