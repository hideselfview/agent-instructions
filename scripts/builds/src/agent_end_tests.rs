use super::*;
use crate::agent_record::{Agent, Place, Process, Work};
use crate::lists::fixtures::make_store;
use crate::testing::Scratch;

/// Records a running Claude Code session <session> whose process is <pid>.
fn running(tool: &Tool, session: &str, pid: u32) {
    let sessions = tool.places.claude_sessions();
    std::fs::create_dir_all(&sessions).unwrap();
    std::fs::write(
        sessions.join(format!("{pid}.json")),
        format!(
            r#"{{"pid":{pid},"sessionId":"{session}","startedAt":{}}}"#,
            crate::job_claim::now_nanos() / 1_000_000
        ),
    )
    .unwrap();
}

fn record(store: &Store, session: &str, worktree: &str) {
    let agent = Agent {
        session: session.into(),
        work: Work::Implementing {
            places: vec![Place {
                worktree: worktree.into(),
                branch: "work".into(),
            }],
            brief: "b".into(),
        },
        model: "claude-sonnet-5-5".into(),
        tier: crate::model_tier::Tier::Strongest,
        folder: worktree.into(),
        started_at: 1,
        started_by: "x".into(),
        items: Vec::new(),
        context: None,
    };
    let process = Process {
        pid: 1,
        pid_started: None,
        started_at: 1,
        message: "h".into(),
    };
    let conn = db::open(&store.database(), db::Make::Allowed).unwrap();
    agent_record::start(&conn, &agent, &process).unwrap();
}

/// A process that runs until signalled, reaped by a thread once it ends, so
/// no zombie keeps its pid alive.
fn sleeper() -> u32 {
    let mut child = std::process::Command::new("sleep")
        .arg("600")
        .spawn()
        .unwrap();
    let pid = child.id();
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    pid
}

#[test]
fn an_agent_that_works_in_a_worktree_ends_and_one_elsewhere_runs_on() {
    let scratch = Scratch::new("end-agents-in");
    let tool = scratch.tool(0);
    let store = make_store(&tool.places, &["demo"]);
    let here = sleeper();
    let elsewhere = sleeper();
    record(&store, "here", "/w/side-14");
    record(&store, "elsewhere", "/w/side-18");
    running(&tool, "here", here);
    running(&tool, "elsewhere", elsewhere);

    let ended = end_agents_in(&tool, &store, &["/w/side-14"]).unwrap();

    assert_eq!(ended, ["here"]);
    assert!(
        !procs::runs(here as i32),
        "the agent in the worktree runs on"
    );
    assert!(procs::runs(elsewhere as i32), "an agent elsewhere ended");
    unsafe { libc::kill(elsewhere as i32, libc::SIGKILL) };
}

#[test]
fn the_agent_that_runs_the_command_is_not_ended() {
    let scratch = Scratch::new("end-agents-self");
    let tool = scratch.tool(0);
    let store = make_store(&tool.places, &["demo"]);
    record(&store, "me", "/w/side-14");
    running(&tool, "me", std::process::id());

    assert!(
        end_agents_in(&tool, &store, &["/w/side-14"])
            .unwrap()
            .is_empty()
    );
}
