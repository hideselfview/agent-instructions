use std::path::Path;

use super::*;
use crate::inbox::Messaging;
use crate::review::exchange_time;
use crate::review::fakes::{BAD, fake};
use crate::review::judge::tests::{Reviewed, TOKEN, caller, confirmed, message, reviewed, stamp};
use crate::testing::{FakeInbox, running_session};

fn args(words: &[&str]) -> Vec<String> {
    words.iter().map(|word| word.to_string()).collect()
}

/// The sessions builds recorded as told of finding <finding>'s <matter>.
fn told_sessions(r: &Reviewed, finding: i64, matter: &str) -> Vec<String> {
    r.demo
        .store
        .open_existing()
        .unwrap()
        .prepare("SELECT told_session FROM review_judge_told WHERE finding_id = ?1 AND matter = ?2 AND told_session IS NOT NULL")
        .unwrap()
        .query_map(params![finding, matter], |row| row.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

/// Runs `builds judge listen --project demo --by judge` as the session
/// <session>'s main agent, on the inbox <inbox>.
fn listen(r: &Reviewed, session: &str, inbox: &Messaging) -> String {
    crate::review::judge::listen_command(
        &r.demo.tool,
        &crate::args::Args::of(
            crate::command::Command::Judge(crate::command::judge::Listen),
            &args(&["--project", "demo", "--by", "judge"]),
        )
        .unwrap(),
        &r.demo.scratch.dir,
        Some(&caller(session, session)),
        Some(inbox),
    )
    .unwrap()
}

#[test]
fn a_finding_raised_before_the_judge_listens_reaches_it_when_it_starts_listening() {
    let r = reviewed("told-listen", Some(&caller("s1", "a1")));
    end_writers(&r.demo.store);
    running_session(&r.demo.tool.places, "s-judge");
    let inbox = r.inbox("j.sock");
    let received = FakeInbox::listen(Path::new(inbox.stored().1));
    let said = listen(&r, "s-judge", &inbox);
    let lines = received.received();
    assert!(lines[0].contains(TOKEN), "the auth line carries the token");
    let told = message(&lines);
    assert!(told.starts_with("You judge project demo"), "{told}");
    assert!(
        told.contains(&format!(
            "findings {} of review landing #{} of project demo (branch:work)",
            r.finding, r.landing
        )),
        "{told}"
    );
    assert!(said.contains("judges project demo"), "{said}");
    assert!(
        said.contains(&format!("of findings {} of review landing", r.finding)),
        "{said}"
    );
    assert_eq!(told_sessions(&r, r.finding, "settle"), ["s-judge"]);
    // The same session that listens again is told of nothing twice: the
    // inbox is gone, so a second send would say so.
    let again = listen(&r, "s-judge", &inbox);
    assert!(!again.contains("gone"), "{again}");
    assert!(!again.contains("builds told the judge"), "{again}");
}

#[test]
fn a_judge_in_another_session_is_told_again_of_what_the_earlier_one_was_told() {
    let r = reviewed("told-replaced", Some(&caller("s1", "a1")));
    end_writers(&r.demo.store);
    running_session(&r.demo.tool.places, "s-old");
    let old = r.inbox("old.sock");
    let received = FakeInbox::listen(Path::new(old.stored().1));
    listen(&r, "s-old", &old);
    received.received();
    assert_eq!(told_sessions(&r, r.finding, "settle"), ["s-old"]);
    running_session(&r.demo.tool.places, "s-new");
    let new = r.inbox("new.sock");
    let received = FakeInbox::listen(Path::new(new.stored().1));
    listen(&r, "s-new", &new);
    let told = message(&received.received());
    assert!(
        told.contains(&format!("findings {} of review landing", r.finding)),
        "{told}"
    );
    assert_eq!(told_sessions(&r, r.finding, "settle"), ["s-new"]);
}

#[test]
fn telling_the_judge_of_findings_records_each_one() {
    let agent = caller("s1", "a1");
    let r = reviewed("told-record", Some(&agent));
    let judge = r.inbox("j.sock");
    r.listen_as_judge(&judge);
    running_session(&r.demo.tool.places, "s-judge");
    let received = FakeInbox::listen(Path::new(judge.stored().1));
    let notice = ToSettle {
        project: "demo".to_string(),
        landing: r.landing,
        key: "branch:work".to_string(),
        worktree: Some(r.side.clone()),
        findings: vec![r.finding],
    }
    .notice()
    .unwrap();
    let said = judge::tell(
        &r.demo.store,
        &stamp("tester"),
        (&r.demo.tool.sessions(), &r.demo.tool.judge_starter()),
        &crate::testing::running_claude(&r.demo.tool.places),
        &notice,
    )
    .unwrap();
    received.received();
    assert!(said.contains("told the judge of project demo"), "{said}");
    assert_eq!(told_sessions(&r, r.finding, "settle"), ["s-judge"]);
}

/// A second review in demo, of branch <branch> in side worktree <n>, whose
/// one finding nobody has settled: its finding.
fn another_review(r: &Reviewed, n: usize, branch: &str) -> i64 {
    let fake = fake(&r.demo.scratch.dir);
    let side = r.demo.add_side(n, "agent", branch);
    r.demo.commit(&side, "a.rs");
    fake.answer("alpha", &[("rule-a", Some(BAD))]);
    let reported = crate::review::review(&fake.inputs(
        &r.demo,
        &side,
        &format!("branch:{branch}"),
        &stamp("tester"),
    ))
    .unwrap();
    let conn = r.demo.store.open_existing().unwrap();
    record::findings_of_landing(&conn, reported.landing.unwrap())
        .unwrap()
        .remove(0)
        .id
}

/// `another_review` of branch work2, whose run builds records at <at>: a
/// settle of its finding soon after leaves the usual turnaround short.
fn another_review_at(r: &Reviewed, at: i64) -> i64 {
    let finding = another_review(r, 2, "work2");
    end_writers(&r.demo.store);
    crate::review::record::set_run_at_for_finding(&writable(r), finding, at).unwrap();
    finding
}

/// Settles finding <finding> as dropped, as the judge session s-judge's main
/// agent, with the command `builds review settle`.
fn settle_as_judge(r: &Reviewed, finding: i64) {
    settle_as(r, finding, "judge", Some(&caller("s-judge", "s-judge")));
}

/// Settles finding <finding> as dropped with the command `builds review
/// settle`, run by <caller> (None for the person) with `--by` <by>.
fn settle_as(r: &Reviewed, finding: i64, by: &str, caller: Option<&crate::ack::agent::Caller>) {
    crate::review::settle(
        &r.demo.tool,
        &crate::args::Args::of(
            crate::command::Command::Review(crate::command::review::Settle),
            &args(&[
                &finding.to_string(),
                "dropped",
                "--why",
                "the rule allows it here",
                "--project",
                "demo",
                "--by",
                by,
            ]),
        )
        .unwrap(),
        caller,
    )
    .unwrap();
}

#[test]
fn a_settle_sends_the_judge_a_finding_that_waits_and_reached_it_in_no_message() {
    let r = reviewed("told-settle", Some(&caller("s1", "a1")));
    let other = another_review(&r, 2, "work2");
    end_writers(&r.demo.store);
    // The judge listens as a session that started before this review ran:
    // nothing told it of either finding.
    let judge = r.inbox("j.sock");
    r.listen_as_judge(&judge);
    running_session(&r.demo.tool.places, "s-judge");
    let received = FakeInbox::listen(Path::new(judge.stored().1));
    settle_as_judge(&r, other);
    let told = message(&received.received());
    assert!(
        told.contains(&format!(
            "findings {} of review landing #{}",
            r.finding, r.landing
        )),
        "{told}"
    );
    assert!(!told.contains(&format!("findings {other} ")), "{told}");
    assert_eq!(told_sessions(&r, r.finding, "settle"), ["s-judge"]);
    assert!(told_sessions(&r, other, "settle").is_empty());
}

#[test]
fn a_dispute_that_reached_no_judge_is_sent_when_the_judge_settles_another_finding() {
    let (r, agent) = confirmed("told-dispute");
    // The judge's inbox is gone: the dispute is recorded and reaches nobody.
    r.answer_as("dispute", Some(&agent), "the rule allows it here", "agent")
        .unwrap();
    assert!(told_sessions(&r, r.finding, "answer").is_empty());
    let other = another_review(&r, 2, "work2");
    end_writers(&r.demo.store);
    let received = FakeInbox::listen(Path::new(r.inbox("j.sock").stored().1));
    settle_as_judge(&r, other);
    let told = message(&received.received());
    assert!(
        told.contains(&format!(
            "agent thinks confirmed finding {} of review landing #{}",
            r.finding, r.landing
        )),
        "{told}"
    );
    assert_eq!(told_sessions(&r, r.finding, "answer"), ["s-judge"]);
}

/// Runs `builds health`'s fix for the judges, in the scratch folder of <r>,
/// and returns its lines about findings: the tests here give the judge no
/// acknowledgement, which judge_ack_tests.rs covers.
fn health(r: &Reviewed) -> Vec<String> {
    let mut lines = crate::health_fix::tell_judges(
        &r.demo.scratch.tool(0),
        std::slice::from_ref(&r.demo.store),
        &crate::claude_sessions::running_now(&r.demo.scratch.tool(0).places.claude_sessions()),
    );
    lines.retain(|line| !line.contains(crate::review::judge_ack::ACKNOWLEDGE));
    lines
}

#[test]
fn health_sends_nothing_while_the_process_that_made_the_finding_wait_runs() {
    let r = reviewed("told-alive", Some(&caller("s1", "a1")));
    r.listen_as_judge(&r.inbox("j.sock"));
    running_session(&r.demo.tool.places, "s-judge");
    // This test process wrote the rows and runs: it is telling the judge.
    // Nothing listens on the judge's inbox, so a send would say it is gone.
    assert!(health(&r).is_empty());
    let said = listen(&r, "s-judge", &r.inbox("j.sock"));
    assert!(!said.contains("gone"), "{said}");
    assert!(!said.contains("builds told the judge"), "{said}");
    assert!(told_sessions(&r, r.finding, "settle").is_empty());
}

#[test]
fn a_process_with_the_pid_of_the_writer_and_another_start_time_is_another_process() {
    let r = reviewed("told-reused-pid", Some(&caller("s1", "a1")));
    r.listen_as_judge(&r.inbox("j.sock"));
    running_session(&r.demo.tool.places, "s-judge");
    let me = std::process::id();
    reuse_writers_pids(&r.demo.store);
    let received = FakeInbox::listen(Path::new(r.inbox("j.sock").stored().1));
    let lines = health(&r);
    assert_eq!(lines.len(), 1, "pid {me} is another process now: {lines:?}");
    received.received();
}

#[test]
fn health_sends_the_judge_again_what_no_running_process_is_telling_it_of() {
    let r = reviewed("told-health", Some(&caller("s1", "a1")));
    end_writers(&r.demo.store);
    let judge = r.inbox("j.sock");
    r.listen_as_judge(&judge);
    running_session(&r.demo.tool.places, "s-judge");
    let received = FakeInbox::listen(Path::new(judge.stored().1));
    let lines = health(&r);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(
        lines[0].contains("builds told the judge judge"),
        "{lines:?}"
    );
    let told = message(&received.received());
    assert!(
        told.contains(&format!(
            "findings {} of review landing #{}",
            r.finding, r.landing
        )),
        "{told}"
    );
    assert_eq!(told_sessions(&r, r.finding, "settle"), ["s-judge"]);
}

#[test]
fn health_sends_nothing_for_a_finding_it_already_told_the_judges_session_of() {
    let r = reviewed("told-told", Some(&caller("s1", "a1")));
    end_writers(&r.demo.store);
    let judge = r.inbox("j.sock");
    r.listen_as_judge(&judge);
    running_session(&r.demo.tool.places, "s-judge");
    let received = FakeInbox::listen(Path::new(judge.stored().1));
    assert_eq!(health(&r).len(), 1);
    received.received();
    // The inbox is gone now, so a second send would say so.
    assert!(health(&r).is_empty());
}

#[test]
fn health_sends_the_judge_again_a_dispute_whose_writer_ended() {
    let (r, agent) = confirmed("told-health-dispute");
    r.answer_as("dispute", Some(&agent), "the rule allows it here", "agent")
        .unwrap();
    end_writers(&r.demo.store);
    let received = FakeInbox::listen(Path::new(r.inbox("j.sock").stored().1));
    let lines = health(&r);
    // Checked before reading the inbox: a send that never happened would
    // leave the read waiting for a connection.
    assert!(lines[0].contains("the dispute of finding"), "{lines:?}");
    let told = message(&received.received());
    assert!(told.contains("is wrong: the rule allows it here"), "{told}");
}

#[test]
fn health_forgets_a_judge_a_session_registered_when_the_session_ends_and_starts_another() {
    let r = reviewed("told-health-ended", Some(&caller("s1", "a1")));
    r.listen_as_judge(&r.inbox("j.sock"));
    let lines = health(&r);
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(lines[0].contains("can judge no more"), "{lines:?}");
    assert!(
        lines[0].contains(&format!("findings {} wait", r.finding)),
        "{lines:?}"
    );
    assert!(lines[1].contains("so builds started one"), "{lines:?}");
    assert_eq!(
        r.demo.tool.judge_starter().started(),
        ["agent run --role judge --project demo --by builds"]
    );
    let kept: i64 = r
        .demo
        .store
        .open_existing()
        .unwrap()
        .query_row("SELECT count(*) FROM review_judge", [], |row| row.get(0))
        .unwrap();
    assert_eq!(kept, 0);
}

fn health_report(r: &Reviewed) -> crate::health::Health {
    let tool = &r.demo.tool;
    let health = crate::health::health(tool).unwrap();
    let scanned = crate::health::Scanned::judge(
        &tool.places,
        Vec::new(),
        &crate::job_claim::Holders::read().unwrap(),
        tool.now,
    );
    let projects = Ok(vec![r.demo.store.clone()]);
    let mut loaded = crate::lists::store::load_all(&tool.places);
    let prepared = crate::health::Prepared::read(
        tool,
        &loaded,
        &projects,
        &crate::claude_sessions::running_now(&tool.places.claude_sessions()),
    );
    crate::health::finish_health(
        tool,
        &crate::testing::no_ssh(),
        health,
        &mut loaded,
        &scanned,
        &projects,
        prepared,
    )
    .unwrap()
    .0
}

#[test]
fn health_lists_a_project_whose_findings_wait_for_a_missing_judge() {
    let mut r = reviewed("health-missing-judge", Some(&caller("s1", "a1")));
    let oldest = another_review(&r, 2, "other");
    let recorded_at = crate::lists::fixtures::NOON + 60;
    r.demo
        .store
        .write(&stamp("tester"), "set reviewer timing", |db| {
            exchange_time::set_call_finish_for_finding(db, r.finding, recorded_at + 60)?;
            exchange_time::set_call_finish_for_finding(db, oldest, recorded_at)
        })
        .unwrap();
    r.demo.tool.now = recorded_at + 12 * 60;
    let lines = crate::health::lines(&health_report(&r));
    let expected = "    No judge answers for project demo. The oldest finding has waited 12m for a settle. builds health starts a judge session for the project (`builds agent run --role judge`), which settles it: when this line stays, read the judge's log with `builds agent list --project demo`";
    assert_eq!(
        lines
            .iter()
            .skip_while(|line| *line != "needs action:")
            .filter(|line| line.contains("No judge answers for project demo"))
            .collect::<Vec<_>>(),
        [expected],
        "{lines:#?}"
    );
}

#[test]
fn health_flags_a_missing_judge_only_while_a_finding_needs_a_settle() {
    let r = reviewed("health-judge-availability", Some(&caller("s1", "a1")));
    let needs_judge = || {
        health_report(&r)
            .findings
            .iter()
            .any(|finding| finding.kind == crate::health::FindingKind::Judge)
    };
    r.listen_as_judge(&r.inbox("j.sock"));
    assert!(needs_judge(), "the judge's session has ended");

    running_session(&r.demo.tool.places, "s-judge");
    assert!(!needs_judge(), "the judge listens");

    settle_as_judge(&r, r.finding);
    running_session(&r.demo.tool.places, "other-session");
    assert!(!needs_judge(), "the finding has a settle");
}

#[test]
fn health_reports_when_a_findings_wait_time_is_missing() {
    let r = reviewed("health-judge-wait-time", Some(&caller("s1", "a1")));
    r.demo
        .store
        .write(
            &stamp("tester"),
            "remove reviewer timing",
            exchange_time::clear,
        )
        .unwrap();
    let health = health_report(&r);
    let judge = health
        .findings
        .iter()
        .find(|finding| finding.kind == crate::health::FindingKind::Judge)
        .unwrap();
    assert!(
        judge.advice.text.contains("no recorded finish time"),
        "{}",
        judge.advice.text
    );
}

#[test]
fn health_names_a_dispute_that_waits_for_a_missing_judge_as_one_to_answer() {
    let r = reviewed("health-missing-judge-dispute", Some(&caller("s1", "a1")));
    let disputed_at = crate::lists::fixtures::NOON + 600;
    r.demo
        .store
        .write(&stamp("tester"), "confirm and dispute", |db| {
            crate::review::record::settle(
                db,
                r.finding,
                "confirmed",
                "bad",
                disputed_at - 60,
                "coordinator",
            )?;
            crate::review::judge::dispute(db, r.finding, "wrong", &stamp_at("agent", disputed_at))?;
            Ok(())
        })
        .unwrap();
    let mut r = r;
    r.demo.tool.now = disputed_at + 3 * 60;
    let lines = crate::health::lines(&health_report(&r));
    let expected = "    No judge answers for project demo. The oldest dispute has waited 3m for an answer. builds health starts a judge session for the project (`builds agent run --role judge`), which settles it: when this line stays, read the judge's log with `builds agent list --project demo`";
    assert_eq!(
        lines
            .iter()
            .skip_while(|line| *line != "needs action:")
            .filter(|line| line.contains("No judge answers for project demo"))
            .collect::<Vec<_>>(),
        [expected],
        "{lines:#?}"
    );
}

fn stamp_at(by: &str, at: i64) -> crate::lists::record::Stamp {
    crate::lists::record::Stamp {
        at,
        by: by.to_string(),
    }
}

fn writable(r: &Reviewed) -> crate::db::Held {
    crate::db::open(&r.demo.store.database(), crate::db::Make::Never).unwrap()
}

/// Records a judge that `builds agent run --role judge` started, with
/// <tokens> of context, as the project's judge, whose session
/// <session> does not run unless the test says so.
fn recorded_judge(r: &Reviewed, session: &str, tokens: u64) {
    let agent = crate::agent_record::Agent {
        session: session.to_string(),
        work: crate::agent_record::Work::Judge,
        model: "m".to_string(),
        tier: crate::model_tier::Tier::Strongest,
        folder: "/r".to_string(),
        started_at: 5,
        started_by: "builds".to_string(),
        items: Vec::new(),
        context: None,
    };
    let process = crate::agent_record::Process {
        pid: 1,
        pid_started: None,
        started_at: 5,
        message: "h".to_string(),
    };
    let conn = writable(r);
    crate::agent_record::start(&conn, &agent, &process).unwrap();
    crate::agent_record::set_tokens(&conn, session, tokens).unwrap();
    drop(conn);
    let stamp = stamp("judge");
    r.demo
        .store
        .write(&stamp, "judge listen", |db| {
            crate::listener::listen(
                db,
                crate::listener::Role::Judge,
                &r.inbox("j.sock"),
                &caller(session, session),
                &stamp,
            )
        })
        .unwrap();
}

#[test]
fn health_keeps_an_idle_recorded_judge_and_forgets_one_past_the_handoff_size() {
    let r = reviewed("told-health-idle", Some(&caller("s1", "a1")));
    end_writers(&r.demo.store);
    recorded_judge(&r, "j-idle", 1000);
    let lines = health(&r);
    assert!(
        lines.iter().all(|line| !line.contains("can judge no more")),
        "{lines:?}"
    );
    let kept = |db: &rusqlite::Connection| -> i64 {
        db.query_row("SELECT count(*) FROM review_judge", [], |row| row.get(0))
            .unwrap()
    };
    assert_eq!(kept(&r.demo.store.open_existing().unwrap()), 1);
    let conn = writable(&r);
    crate::agent_record::set_tokens(&conn, "j-idle", crate::agent_record::HANDOFF_TOKENS).unwrap();
    drop(conn);
    let lines = health(&r);
    assert!(
        lines.iter().any(|line| line.contains("can judge no more")),
        "{lines:?}"
    );
    assert_eq!(kept(&r.demo.store.open_existing().unwrap()), 0);
}

#[test]
fn an_idle_recorded_judge_is_resumed_with_the_notice_and_a_second_notice_waits_for_the_lock() {
    let r = reviewed("told-resume", Some(&caller("s1", "a1")));
    recorded_judge(&r, "j-idle", 1000);
    let said = r.tell();
    assert!(
        said.contains("resumed the idle judge of project demo"),
        "{said}"
    );
    let starts = r.demo.tool.judge_starter().started();
    assert_eq!(starts.len(), 1, "{starts:?}");
    assert!(
        starts[0].starts_with("agent resume j-idle --message-file "),
        "{starts:?}"
    );
    let message_file = starts[0]
        .split(' ')
        .skip_while(|word| *word != "--message-file")
        .nth(1)
        .unwrap();
    let message = std::fs::read_to_string(message_file).unwrap();
    assert!(message.starts_with("You judge project demo"), "{message}");
    // The resumed process marks the matters told once it has the notice, so
    // the resume that fails leaves them untold.
    assert!(told_sessions(&r, r.finding, "settle").is_empty());
    assert_eq!(
        crate::review::judge_start::matters_of(Path::new(message_file)).unwrap(),
        Some(vec![(r.finding, Matter::Settle)])
    );

    // Another resume holds the judge lock: the notice stays untold.
    let other = another_review(&r, 2, "work2");
    end_writers(&r.demo.store);
    let held =
        crate::flock::lock_creating(&judge::judge_lock(&r.demo.store.dir), libc::LOCK_EX).unwrap();
    let lines = health(&r);
    assert!(
        lines
            .iter()
            .any(|line| line.contains("untold until the judge runs")),
        "{lines:?}"
    );
    assert!(told_sessions(&r, other, "settle").is_empty());
    assert_eq!(r.demo.tool.judge_starter().started().len(), 1);
    drop(held);
    // Once the lock is free, the next send resumes the judge again.
    let lines = health(&r);
    assert!(
        lines
            .iter()
            .any(|line| line.contains("resumed the idle judge")),
        "{lines:?}"
    );
    // A test's starter holds no lock after it starts, so each of the two
    // untold notices, the first review's and the second's, resumes the judge.
    assert_eq!(r.demo.tool.judge_starter().started().len(), 3);
}

#[test]
fn a_recorded_judge_past_the_handoff_size_is_replaced_by_a_new_one() {
    let r = reviewed("told-past-handoff", Some(&caller("s1", "a1")));
    recorded_judge(&r, "j-old", crate::agent_record::HANDOFF_TOKENS);
    let said = r.tell();
    assert!(said.contains("so builds started one"), "{said}");
    assert_eq!(
        r.demo.tool.judge_starter().started(),
        ["agent run --role judge --project demo --by builds"]
    );
}

/// <r> with the judge session s-judge, which runs and took the message of
/// the review's finding at NOON, as a judge that stops at a prompt does.
fn told_judge(name: &str) -> Reviewed {
    let r = reviewed(name, Some(&caller("s1", "a1")));
    end_writers(&r.demo.store);
    let judge = r.inbox("j.sock");
    r.listen_as_judge(&judge);
    running_session(&r.demo.tool.places, "s-judge");
    let received = FakeInbox::listen(Path::new(judge.stored().1));
    r.tell();
    received.received();
    r
}

/// `health`, at <now>.
fn health_at(r: &mut Reviewed, now: i64) -> Vec<String> {
    r.demo.tool.now = now;
    let mut lines = crate::health_fix::tell_judges(
        &r.demo.tool,
        std::slice::from_ref(&r.demo.store),
        &crate::claude_sessions::running_now(&r.demo.tool.places.claude_sessions()),
    );
    lines.retain(|line| !line.contains(crate::review::judge_ack::ACKNOWLEDGE));
    lines
}

fn starts(r: &Reviewed) -> Vec<String> {
    r.demo.tool.judge_starter().started()
}

const NEW_JUDGE: &str = "agent run --role judge --project demo --by builds";
const NOON: i64 = crate::lists::fixtures::NOON;

#[test]
fn health_replaces_a_judge_that_took_a_message_and_settled_nothing_since() {
    let mut r = told_judge("told-stuck");
    // A later message of the same finding does not start the wait again.
    crate::review::judge_told::record(
        &r.demo.store,
        &stamp_at("tester", NOON + 20 * 60),
        &[(r.finding, Matter::Settle)],
        "s-judge",
    )
    .unwrap();
    let lines = health_at(&mut r, NOON + 29 * 60);
    assert!(lines.is_empty(), "{lines:?}");
    assert!(starts(&r).is_empty());

    r.demo.tool.now = NOON + 6 * 3600;
    let report = crate::health::lines(&health_report(&r)).join("\n");
    assert!(
        report.contains(
            "The judge judge of project demo cannot work: builds told it of findings that still wait, and it has settled and answered nothing for 6h00m (usual review turnaround: none recorded yet)"
        ),
        "{report}"
    );
    let lines = health_at(&mut r, NOON + 6 * 3600);
    assert!(
        lines
            .iter()
            .any(|line| line.contains("cannot work") && line.contains("so builds started another")),
        "{lines:?}"
    );
    assert_eq!(starts(&r), [NEW_JUDGE]);
    // `builds agent run --role judge` refuses only while builds reaches a
    // judge, and the new judge's `judge listen` gets the finding.
    let running = crate::testing::running_claude(&r.demo.tool.places);
    assert!(matches!(
        judge::reach(
            &r.demo.store.open_existing().unwrap(),
            &r.demo.tool.sessions(),
            &running,
            r.demo.tool.now,
        )
        .unwrap(),
        judge::Reached::CannotWork(_)
    ));
    running_session(&r.demo.tool.places, "s-new");
    let new = r.inbox("new.sock");
    let received = FakeInbox::listen(Path::new(new.stored().1));
    crate::review::judge_told::end_writers(&r.demo.store);
    listen(&r, "s-new", &new);
    let told = message(&received.received());
    assert!(
        told.contains(&format!("findings {} of review landing", r.finding)),
        "{told}"
    );
}

#[test]
fn a_review_that_finds_the_judge_cannot_work_starts_another() {
    let mut r = told_judge("told-stuck-review");
    r.demo.tool.now = NOON + 3600;
    let said = judge::tell(
        &r.demo.store,
        &stamp_at("tester", NOON + 3600),
        (&r.demo.tool.sessions(), &r.demo.tool.judge_starter()),
        &crate::testing::running_claude(&r.demo.tool.places),
        &r.to_settle().notice().unwrap(),
    )
    .unwrap();
    assert!(said.contains("cannot work"), "{said}");
    assert_eq!(starts(&r), [NEW_JUDGE]);
}

#[test]
fn a_judge_that_goes_on_settling_or_listens_again_is_not_replaced() {
    let mut r = told_judge("told-working");
    let other = another_review_at(&r, NOON + 5 * 3600 - 60);
    r.demo.tool.now = NOON + 5 * 3600;
    settle_as_judge(&r, other);
    health_at(&mut r, NOON + 5 * 3600 + 29 * 60);
    assert!(starts(&r).is_empty(), "{:?}", starts(&r));
    // A session that runs `judge listen` again is at work from then.
    crate::review::judge_told::end_writers(&r.demo.store);
    r.demo.tool.now = NOON + 8 * 3600;
    listen(&r, "s-judge", &r.inbox("j.sock"));
    health_at(&mut r, NOON + 8 * 3600 + 60);
    assert!(starts(&r).is_empty(), "{:?}", starts(&r));
}

#[test]
fn a_judge_has_ten_times_the_usual_turnaround_to_settle() {
    let mut r = told_judge("told-slow-usual");
    let other = another_review(&r, 2, "work2");
    end_writers(&r.demo.store);
    // The one review whose findings are all settled took 10 minutes, long
    // before the message.
    let conn = writable(&r);
    crate::review::record::set_run_at_for_finding(&conn, other, NOON - 3600).unwrap();
    crate::review::record::settle(&conn, other, "dropped", "why", NOON - 3000, "judge").unwrap();
    drop(conn);
    health_at(&mut r, NOON + 99 * 60);
    assert!(starts(&r).is_empty(), "{:?}", starts(&r));
    health_at(&mut r, NOON + 100 * 60);
    assert_eq!(starts(&r), [NEW_JUDGE]);
}

#[test]
fn a_verdict_counts_by_the_judges_session_whatever_by_names() {
    let mut r = told_judge("told-verdict-session");
    let other = another_review_at(&r, NOON + 3600 - 60);
    r.demo.tool.now = NOON + 3600;
    settle_as(&r, other, "reviewer", Some(&caller("s-judge", "s-judge")));
    health_at(&mut r, NOON + 3600 + 60);
    assert!(starts(&r).is_empty(), "{:?}", starts(&r));
}

#[test]
fn the_persons_verdict_under_the_judges_name_is_not_the_judges() {
    let mut r = told_judge("told-verdict-person");
    let other = another_review_at(&r, NOON + 3600 - 60);
    r.demo.tool.now = NOON + 3600;
    settle_as(&r, other, "judge", None);
    health_at(&mut r, NOON + 3600 + 60);
    assert_eq!(starts(&r), [NEW_JUDGE]);
}
