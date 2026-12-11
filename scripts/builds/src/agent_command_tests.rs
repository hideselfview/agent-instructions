use super::*;
use crate::lists::item_fixtures::{Demo, demo, refusal, words};
use crate::lists::item_words;

const TOOLS_JSON: &str =
    r#"["Bash","Edit","LSP","Monitor","Read","TaskStop","ToolSearch","Write"]"#;

fn add_item(demo: &Demo, title: &str) {
    let details = demo.brief("details.txt");
    item_words(
        &demo.tool,
        &words(&[
            "add",
            "--title",
            title,
            "--area",
            "Alpha",
            "--details-file",
            &details,
        ]),
    )
    .unwrap();
}

fn take(demo: &Demo, ids: &[&str], side: &std::path::Path, branch: &str, brief: &str) {
    take_with(demo, ids, side, branch, brief, &[]);
}

/// `take` with the further flags <extra>, such as `--tier`.
fn take_with(
    demo: &Demo,
    ids: &[&str],
    side: &std::path::Path,
    branch: &str,
    brief: &str,
    extra: &[&str],
) {
    let side = side.display().to_string();
    let mut args = vec!["take"];
    args.extend_from_slice(ids);
    args.extend(["--worktree", &side, "--branch", branch, "--brief", brief]);
    args.extend_from_slice(extra);
    item_words(&demo.tool, &words(&args)).unwrap();
}

/// A demo with the project file the run reads, two items and a brief.
fn project_demo(name: &str) -> Demo {
    let demo = demo(name);
    let root = &demo.tool.reviewer.rules_root;
    std::fs::write(
        root.join("projects/demo.md"),
        "# demo\n\nDemo is a tool.\n\n## Hard limits\n\n- Never edit the person's checkout.\n",
    )
    .unwrap();
    add_item(&demo, "Do the first thing now");
    add_item(&demo, "Do the second thing now");
    demo
}

/// A `claude` stand-in that keeps its prompt, arguments and folder in
/// <demo>'s scratch folder, prints <stream> and exits with <status>.
fn fake_claude(demo: &Demo, stream: &[&str], status: i32) -> std::path::PathBuf {
    let dir = demo.scratch.dir.display().to_string();
    let lines: String = stream
        .iter()
        .map(|line| format!("printf '%s\\n' '{line}'\n"))
        .collect();
    demo.scratch.stand_in(
        "claude",
        &format!(
            "cat > '{dir}/prompt.txt'\nprintf '%s\\n' \"$@\" > '{dir}/args.txt'\npwd > '{dir}/cwd.txt'\n{lines}exit {status}"
        ),
    );
    demo.scratch.dir.clone()
}

fn init_line(tools: &str, mcp: &str, skills: &str, model: &str) -> String {
    format!(
        r#"{{"type":"system","subtype":"init","session_id":"s","model":"{model}","tools":{tools},"mcp_servers":{mcp},"skills":{skills}}}"#
    )
}

fn turn(input: u64, created: u64, read: u64) -> String {
    format!(
        r#"{{"type":"assistant","message":{{"usage":{{"input_tokens":{input},"cache_creation_input_tokens":{created},"cache_read_input_tokens":{read}}}}}}}"#
    )
}

const RESULT: &str = r#"{"type":"result","is_error":false,"result":"Landed abc.\nChecks passed.","modelUsage":{"claude-sonnet-5-5":{"contextWindow":1000000}}}"#;

fn run_command(demo: &Demo, extra: &[&str]) -> (Result<()>, String) {
    let mut args = vec!["run"];
    args.extend_from_slice(extra);
    let mut out = Vec::new();
    let result = run(
        &demo.tool,
        &crate::args::Args::of(
            crate::command::Command::Agent(crate::command::agent::Run),
            &words(&args[1..]),
        )
        .unwrap(),
        &demo.scratch.dir,
        &mut out,
    );
    (result, String::from_utf8(out).unwrap())
}

fn rows(demo: &Demo, sql: &str) -> Vec<String> {
    let conn = db::open(&demo.store.database(), db::Make::Never).unwrap();
    let mut statement = conn.prepare(sql).unwrap();
    let count = statement.column_count();
    statement
        .query_map([], |row| {
            (0..count)
                .map(|at| {
                    row.get::<_, rusqlite::types::Value>(at)
                        .map(|v| format!("{v:?}"))
                })
                .collect::<rusqlite::Result<Vec<_>>>()
                .map(|cells| cells.join("|"))
        })
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

#[test]
fn an_implementing_agent_starts_in_its_worktree_with_the_prompt_the_flags_and_records() {
    let demo = project_demo("agent-run-implementing");
    let side = demo.add_side(1, "agent A", "work");
    let brief = demo.brief("b.md");
    take(&demo, &["1", "2"], &side, "work", &brief);
    let init = init_line(TOOLS_JSON, "[]", "[]", "claude-sonnet-5-5");
    let dir = fake_claude(
        &demo,
        &[&init, &turn(2, 100, 1000), &turn(3, 200, 2000), RESULT],
        0,
    );
    let (result, out) = run_command(&demo, &["--role", "implementing", "1", "2"]);
    result.unwrap();
    let lines: Vec<&str> = out.lines().collect();
    assert!(lines[0].starts_with("agent "), "{out}");
    assert!(
        lines[0].contains("implementing of project demo, model claude-sonnet-5-5"),
        "{out}"
    );
    assert_eq!(lines[1..3], ["Landed abc.", "Checks passed."], "{out}");
    assert!(lines[3].ends_with("ended with exit status 0"), "{out}");
    let prompt = std::fs::read_to_string(dir.join("prompt.txt")).unwrap();
    for part in [
        "Demo is a tool.",
        "You are an implementing agent of project demo.",
        &format!(
            "builds land {} --done 1 --done 2 --project demo",
            side.display()
        ),
        "#1 Do the first thing now",
        "#2 Do the second thing now",
        "The brief, ",
        "- Never edit the person's checkout.",
        "Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>",
        "/agents/",
    ] {
        assert!(prompt.contains(part), "{part}\n{prompt}");
    }
    let args = std::fs::read_to_string(dir.join("args.txt")).unwrap();
    let args: Vec<&str> = args.lines().collect();
    assert_eq!(
        args[..4],
        [
            "-p",
            "--strict-mcp-config",
            "--disable-slash-commands",
            "--tools"
        ]
    );
    assert!(
        args.windows(2)
            .any(|pair| pair == ["--model", "claude-sonnet-5-5"])
    );
    assert!(
        args.windows(2)
            .any(|pair| pair == ["--name", "demo 1 2 implementing"])
    );
    let session = args[args.len() - 1];
    assert_eq!(args[args.len() - 2], "--session-id");
    assert_eq!(
        std::fs::canonicalize(std::fs::read_to_string(dir.join("cwd.txt")).unwrap().trim())
            .unwrap(),
        std::fs::canonicalize(&side).unwrap()
    );
    assert_eq!(
        rows(
            &demo,
            "SELECT session, role, model, tier, brief, context_tokens, context_window FROM agent"
        )
        .len(),
        1
    );
    assert_eq!(
        rows(&demo, "SELECT context_tokens, context_window FROM agent"),
        ["Integer(2203)|Integer(1000000)"]
    );
    assert_eq!(
        rows(&demo, "SELECT item FROM agent_item ORDER BY item"),
        ["Integer(1)", "Integer(2)"]
    );
    assert_eq!(
        rows(&demo, "SELECT number, exit_status FROM agent_process"),
        ["Integer(1)|Integer(0)"]
    );
    let log =
        std::fs::read_to_string(demo.tool.places.agents().join(session).join("log.jsonl")).unwrap();
    assert!(log.contains("Landed abc."), "{log}");
}

/// The ids of the items <demo>'s store lists as running.
fn running_ids(demo: &Demo) -> Vec<u32> {
    let lists = demo.store.load().unwrap();
    lists
        .items
        .iter()
        .filter(|item| !item.running.is_empty())
        .map(|item| item.id.0)
        .collect()
}

#[test]
fn an_agent_that_ends_with_running_items_stops_them_and_keeps_its_worktree_without_a_claim() {
    let demo = project_demo("agent-end-stops");
    let side = demo.add_side(1, "agent A", "work");
    let checkout = crate::checkout::Checkout::find(&side.display().to_string()).unwrap();
    demo.commit(&side, "unlanded");
    let brief = demo.brief("b.md");
    take(&demo, &["1", "2"], &side, "work", &brief);
    let init = init_line(TOOLS_JSON, "[]", "[]", "claude-sonnet-5-5");
    fake_claude(&demo, &[&init, RESULT], 0);
    let (result, _) = run_command(&demo, &["--role", "implementing", "1", "2"]);
    result.unwrap();
    assert!(running_ids(&demo).is_empty());
    let lists = demo.store.load().unwrap();
    // The two items shared the worktree, so the last one to stop keeps it,
    // as with two `item stop`s in turn.
    let kept = |id: u32| -> Vec<(String, String)> {
        let item = lists.item(Id(id)).unwrap();
        item.kept
            .iter()
            .map(|place| (place.worktree.clone(), place.branch.clone()))
            .collect()
    };
    assert!(kept(1).is_empty());
    assert_eq!(kept(2), [(side.display().to_string(), "work".to_string())]);
    for item in &lists.items {
        assert_eq!(item.notes.last().unwrap().text, "stopped: its agent ended");
    }
    assert!(
        crate::claim::Claim::read(&checkout.claim_file())
            .unwrap()
            .is_none(),
        "the kept worktree kept its agent's claim"
    );
    assert_eq!(
        rows(
            &demo,
            "SELECT number FROM agent_process WHERE ended_at IS NOT NULL"
        ),
        ["Integer(1)"]
    );
}

/// A scratch board is work no commit holds: an agent that ends with one in
/// its worktree leaves the worktree to its item, and the stop note names the
/// board.
#[test]
fn an_agent_that_ends_with_a_scratch_board_keeps_its_worktree_and_names_the_board() {
    let demo = project_demo("agent-end-scratch");
    let side = demo.add_side(1, "agent A", "work");
    let board = crate::testing::scratch_board(&side, "pick");
    let brief = demo.brief("b.md");
    take(&demo, &["1"], &side, "work", &brief);
    let init = init_line(TOOLS_JSON, "[]", "[]", "claude-sonnet-5-5");
    fake_claude(&demo, &[&init, RESULT], 0);
    let (result, _) = run_command(&demo, &["--role", "implementing", "1"]);
    result.unwrap();
    assert!(running_ids(&demo).is_empty());
    let lists = demo.store.load().unwrap();
    let item = lists.item(Id(1)).unwrap();
    let top = side.display().to_string();
    assert_eq!(
        item.kept
            .iter()
            .map(|place| (place.worktree.as_str(), place.branch.as_str()))
            .collect::<Vec<_>>(),
        [(top.as_str(), "work")]
    );
    assert_eq!(
        item.notes.last().unwrap().text,
        format!(
            "stopped: its agent ended; {top} has 1 scratch board, which no commit holds: {board}"
        )
    );
    assert!(side.join(&board).is_file());
}

#[test]
fn an_agent_that_ends_with_running_items_tells_the_coordinator_with_its_last_message() {
    let demo = project_demo("agent-end-tells");
    let side = demo.add_side(1, "agent A", "work");
    let brief = demo.brief("b.md");
    take(&demo, &["1"], &side, "work", &brief);
    let socket = demo.scratch.dir.join("c.sock");
    let inbox = crate::inbox::Messaging::new(socket.to_str().unwrap(), None).unwrap();
    let stamp = crate::lists::Stamp {
        at: 1,
        by: "coordinator".to_string(),
    };
    let coordinator = crate::ack::agent::Caller {
        session: "coordinator-session".to_string(),
        id: "coordinator-session".to_string(),
    };
    demo.store
        .write(&stamp, "coordinator listen", |db| {
            crate::listener::listen(
                db,
                crate::listener::Role::Coordinator,
                &inbox,
                &coordinator,
                &stamp,
            )
        })
        .unwrap();
    record_running(&demo, "coordinator-session", &socket);
    let received = crate::testing::FakeInbox::listen(&socket);
    let init = init_line(TOOLS_JSON, "[]", "[]", "claude-sonnet-5-5");
    fake_claude(&demo, &[&init, RESULT], 0);
    let (result, out) = run_command(&demo, &["--role", "implementing", "1"]);
    result.unwrap();
    let session = out.split(':').next().unwrap().trim_start_matches("agent ");
    let lines = received.received();
    assert_eq!(lines.len(), 1, "{lines:?}");
    let line: serde_json::Value = serde_json::from_str(&lines[0]).unwrap();
    assert_eq!(
        line["message"]["content"].as_str().unwrap(),
        format!(
            "You coordinate project demo: agent {session} ended, and its items did not land, so builds stopped #1 \"Do the first thing now\". It worked in {} on branch work. Take the items again and resume the agent or start another, as `builds help workflow` DISPATCH says. Its last message:\n\nLanded abc.\nChecks passed.",
            side.display()
        )
    );
}

#[test]
fn the_end_of_an_agent_stops_no_item_that_landed() {
    let (demo, session) = ended_agent("agent-end-landed");
    item_words(&demo.tool, &words(&["finished", "2", "--made", "the work"])).unwrap();
    let stamp = ending_stamp(&session, 1);
    let stops = plan_stops(&demo.tool.places, &demo.store, &session, &stamp).unwrap();
    assert_eq!(
        stops.items.iter().map(|stop| stop.id.0).collect::<Vec<_>>(),
        [1]
    );
}

#[test]
fn the_end_of_an_agent_stops_no_item_another_running_agent_has() {
    let (demo, session) = ended_agent("agent-end-theirs");
    // A second agent, which runs now, was given item 2 in the same worktree.
    let conn = db::open(&demo.store.database(), db::Make::Never).unwrap();
    let other = "other-session";
    let mut agent = crate::agent_record::read(&conn, &session)
        .unwrap()
        .expect("the ended agent is recorded");
    agent.session = other.to_string();
    agent.items = vec![2];
    let process = crate::agent_record::Process {
        pid: std::process::id() as i32,
        pid_started: None,
        started_at: agent.started_at,
        message: "h".into(),
    };
    crate::agent_record::start(&conn, &agent, &process).unwrap();
    record_running(&demo, other, &demo.scratch.dir.join("other.sock"));
    let stamp = ending_stamp(&session, 1);
    let stops = plan_stops(&demo.tool.places, &demo.store, &session, &stamp).unwrap();
    assert_eq!(
        stops.items.iter().map(|stop| stop.id.0).collect::<Vec<_>>(),
        [1]
    );
}

#[test]
fn an_ending_that_meets_a_store_an_install_moved_goes_to_the_installed_program() {
    let (demo, session) = ended_agent("agent-run-install-moved");
    let database = demo.store.database();
    let stamp = {
        let conn = db::open(&database, db::Make::Never).unwrap();
        crate::agent_record::forget_run(&conn, &session).unwrap();
        db::stamp_of(&conn, &database).unwrap()
    };
    // An install moved the store to another schema.
    rusqlite::Connection::open(&database)
        .unwrap()
        .pragma_update(None, "user_version", stamp + 1)
        .unwrap();
    let ending = Ending {
        number: 1,
        at: crate::clock::now(),
        status: 0,
        turn: Some(Turn {
            context: 2203,
            window: Some(1_000_000),
        }),
    };
    let mut handed = false;
    record_ending(
        &demo.tool.places,
        &demo.store,
        &session,
        &ending,
        || Ok(true),
        |ending| {
            handed = true;
            // The installed program reads the new schema.
            rusqlite::Connection::open(&database)
                .unwrap()
                .pragma_update(None, "user_version", stamp)
                .unwrap();
            write_ending(&demo.tool.places, &demo.store, &session, ending).map(|_| ())
        },
    )
    .unwrap();
    assert!(handed);
    assert_eq!(
        rows(&demo, "SELECT context_tokens, context_window FROM agent"),
        ["Integer(2203)|Integer(1000000)"]
    );
    assert_eq!(
        rows(
            &demo,
            "SELECT ended_at IS NOT NULL, exit_status FROM agent_process"
        ),
        ["Integer(1)|Integer(0)"]
    );
}

#[test]
fn an_ending_that_meets_another_schema_with_no_install_fails() {
    let (demo, session) = ended_agent("agent-run-other-schema");
    let database = demo.store.database();
    let stamp = db::stamp_of(&db::open(&database, db::Make::Never).unwrap(), &database).unwrap();
    rusqlite::Connection::open(&database)
        .unwrap()
        .pragma_update(None, "user_version", stamp + 1)
        .unwrap();
    let ending = Ending {
        number: 1,
        at: 1,
        status: 0,
        turn: None,
    };
    let result = record_ending(
        &demo.tool.places,
        &demo.store,
        &session,
        &ending,
        || Ok(false),
        |_| Ok(()),
    );
    assert!(result.is_err());
}

/// Puts a store of the schema after <stamp>, as an install leaves it.
fn move_store_past(database: &Path, stamp: i64) {
    rusqlite::Connection::open(database)
        .unwrap()
        .pragma_update(None, "user_version", stamp + 1)
        .unwrap();
}

/// A store with one agent row, the only thing a context write needs.
fn store_with_agent(name: &str) -> (Demo, String, i64) {
    let demo = demo(name);
    let database = demo.store.database();
    let conn = db::open(&database, db::Make::Allowed).unwrap();
    let agent = crate::agent_record::Agent {
        session: "s1".into(),
        work: crate::agent_record::Work::Judge,
        model: "claude-sonnet-5-5".into(),
        tier: crate::model_tier::Tier::Strongest,
        folder: "/f".into(),
        started_at: 1,
        started_by: "x".into(),
        items: Vec::new(),
        context: None,
    };
    let process = crate::agent_record::Process {
        pid: 1,
        pid_started: None,
        started_at: 1,
        message: "h".into(),
    };
    crate::agent_record::start(&conn, &agent, &process).unwrap();
    let stamp = db::stamp_of(&conn, &database).unwrap();
    (demo, "s1".to_string(), stamp)
}

fn tokens_raw(database: &Path) -> i64 {
    rusqlite::Connection::open(database)
        .unwrap()
        .query_row("SELECT context_tokens FROM agent", [], |row| row.get(0))
        .unwrap()
}

#[test]
fn a_turn_after_an_install_goes_to_the_installed_program_and_lands_under_the_new_schema() {
    let (demo, session, stamp) = store_with_agent("agent-run-turn-install-moved");
    let database = demo.store.database();
    move_store_past(&database, stamp);
    // The installed builds, a stand-in that writes the new schema's store.
    let bin = crate::links::bin(&demo.tool.places.home);
    std::fs::create_dir_all(&bin).unwrap();
    let log = demo.scratch.dir.join("installed-arguments.txt");
    let program = demo.scratch.script(
        "installed-builds",
        &format!(
            "echo \"$@\" > '{}'\n{}",
            log.display(),
            crate::agent_record::tests::installed_context_write(&database)
        ),
    );
    std::fs::rename(&program, bin.join("builds")).unwrap();
    record_context(
        &demo.store,
        &session,
        4321,
        || Ok(true),
        || {
            hand_to_installed(
                &demo.tool.places,
                &demo.store.project,
                &session,
                &Handed::Context(4321),
            )
        },
    )
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(&log).unwrap().trim(),
        format!(
            "agent record {session} --project {} --context 4321",
            demo.store.project
        )
    );
    // This program cannot open the store of the new schema, so read it raw.
    assert_eq!(tokens_raw(&database), 4321);
    assert_eq!(
        db::stamp_at(&database).unwrap(),
        stamp + 1,
        "the store keeps the new schema"
    );
}

#[test]
fn a_turn_that_meets_another_schema_with_no_install_fails() {
    let (demo, session, stamp) = store_with_agent("agent-run-turn-other-schema");
    move_store_past(&demo.store.database(), stamp);
    let result = record_context(
        &demo.store,
        &session,
        1,
        || Ok(false),
        || panic!("no install ran, so nothing is handed off"),
    );
    assert!(result.unwrap_err().text().contains("another builds schema"));
}

#[test]
fn a_turn_of_this_programs_schema_is_written_here() {
    let (demo, session, _) = store_with_agent("agent-run-turn-same-schema");
    record_context(
        &demo.store,
        &session,
        777,
        || panic!("the store has this program's schema, so no install check is needed"),
        || panic!("nothing is handed off"),
    )
    .unwrap();
    assert_eq!(tokens_raw(&demo.store.database()), 777);
}

#[test]
fn agent_record_writes_a_turn_alone_and_fails_loudly_on_what_it_cannot_record() {
    let (demo, session, _) = store_with_agent("agent-record-turn");
    let run = |session: &str, words: &[&str]| {
        let mut all = vec![session];
        all.extend(words);
        let args = crate::args::Args::of(
            crate::command::Command::Agent(crate::command::agent::Record),
            &all.iter().map(|word| word.to_string()).collect::<Vec<_>>(),
        )
        .unwrap();
        record(&demo.tool, &args, &demo.scratch.dir)
    };
    run(&session, &["--project", "demo", "--context", "555"]).unwrap();
    assert_eq!(tokens_raw(&demo.store.database()), 555);
    let missing = run("nobody", &["--project", "demo", "--context", "5"]);
    assert!(
        missing
            .unwrap_err()
            .text()
            .contains("no record of agent nobody")
    );
    let partial = run(&session, &["--project", "demo", "--number", "1"]);
    assert!(partial.unwrap_err().text().contains("go together"));
}

#[test]
fn claudes_exit_status_is_buildss_and_the_report_still_prints() {
    let demo = project_demo("agent-run-exit");
    let side = demo.add_side(1, "agent A", "work");
    let brief = demo.brief("b.md");
    take(&demo, &["1"], &side, "work", &brief);
    let init = init_line(TOOLS_JSON, "[]", "[]", "claude-sonnet-5-5");
    fake_claude(&demo, &[&init, RESULT], 3);
    let (result, out) = run_command(&demo, &["--role", "implementing", "1"]);
    assert!(matches!(result, Err(Fail::Exit(3))));
    assert!(out.contains("Landed abc."), "{out}");
    assert_eq!(
        rows(&demo, "SELECT exit_status FROM agent_process"),
        ["Integer(3)"]
    );
}

#[test]
fn an_agent_started_with_a_skill_a_server_or_a_ninth_tool_is_stopped_and_the_run_fails() {
    let demo = project_demo("agent-run-check");
    let side = demo.add_side(1, "agent A", "work");
    let brief = demo.brief("b.md");
    take(&demo, &["1"], &side, "work", &brief);
    let init = init_line(
        TOOLS_JSON,
        "[]",
        r#"["publish-designs"]"#,
        "claude-sonnet-5-5",
    );
    let dir = demo.scratch.dir.display().to_string();
    demo.scratch.stand_in(
        "claude",
        &format!("cat > '{dir}/prompt.txt'\nprintf '%s\\n' '{init}'\nexec sleep 60"),
    );
    let (result, _) = run_command(&demo, &["--role", "implementing", "1"]);
    let error = result.unwrap_err().text();
    assert!(
        error.contains("publish-designs") && error.contains("builds stopped the agent"),
        "{error}"
    );
    let ended = rows(&demo, "SELECT ended_at IS NOT NULL FROM agent_process");
    assert_eq!(ended, ["Integer(1)"]);
}

#[test]
fn a_planner_runs_the_strongest_model_in_the_worktrees_folder_of_the_briefs_repo() {
    let demo = project_demo("agent-run-planner");
    let worktrees = demo.main.parent().unwrap().join("demo-worktrees");
    std::fs::create_dir_all(&worktrees).unwrap();
    std::fs::create_dir_all(demo.main.join("plans/briefs")).unwrap();
    std::fs::write(demo.main.join("plans/briefs/p.md"), "Plan the thing.\n").unwrap();
    let init = init_line(TOOLS_JSON, "[]", "[]", "claude-opus-5-5");
    let dir = fake_claude(&demo, &[&init, RESULT], 0);
    let (result, _) = run_command(
        &demo,
        &["--role", "planner", "1", "--brief", "plans/briefs/p.md"],
    );
    result.unwrap();
    let prompt = std::fs::read_to_string(dir.join("prompt.txt")).unwrap();
    assert!(
        prompt.contains("You are a planner of project demo."),
        "{prompt}"
    );
    assert!(prompt.contains("Plan the thing."), "{prompt}");
    assert!(
        prompt.contains("Co-Authored-By: Claude Opus 5.5"),
        "{prompt}"
    );
    assert!(!prompt.contains("Your worktree"), "{prompt}");
    let args = std::fs::read_to_string(dir.join("args.txt")).unwrap();
    assert!(args.contains("claude-opus-5-5"), "{args}");
    assert_eq!(
        std::fs::canonicalize(std::fs::read_to_string(dir.join("cwd.txt")).unwrap().trim())
            .unwrap(),
        std::fs::canonicalize(&worktrees).unwrap()
    );
}

#[test]
fn a_project_whose_file_lacks_hard_limits_starts_no_agent() {
    let demo = project_demo("agent-run-no-limits");
    let side = demo.add_side(1, "agent A", "work");
    let brief = demo.brief("b.md");
    take(&demo, &["1"], &side, "work", &brief);
    std::fs::write(
        demo.tool.reviewer.rules_root.join("projects/demo.md"),
        "# demo\n\nDemo is a tool.\n",
    )
    .unwrap();
    fake_claude(&demo, &[], 0);
    let (result, _) = run_command(&demo, &["--role", "implementing", "1"]);
    let error = result.unwrap_err().text();
    assert!(
        error.contains("projects/demo.md") && error.contains("## Hard limits"),
        "{error}"
    );
    assert!(rows(&demo, "SELECT session FROM agent").is_empty());
}

#[test]
fn plan_refuses_items_that_do_not_run_together_and_flags_that_do_not_fit_the_role() {
    let demo = project_demo("agent-run-plan");
    let one = demo.add_side(1, "agent A", "work");
    let two = demo.add_side(2, "agent B", "other");
    let brief = demo.brief("b.md");
    take(&demo, &["1"], &one, "work", &brief);
    let lists = demo.store.load().unwrap();
    let ids = [Id(1), Id(2)];
    let not_running = refusal(plan(&lists, AgentRole::Implementing, &ids, None));
    assert!(not_running.contains("#2 is not running"), "{not_running}");
    take(&demo, &["2"], &two, "other", &brief);
    let lists = demo.store.load().unwrap();
    let apart = refusal(plan(&lists, AgentRole::Implementing, &ids, None));
    assert!(apart.contains("run in different worktrees"), "{apart}");
    let with_brief = refusal(plan(
        &lists,
        AgentRole::Implementing,
        &[Id(1)],
        Some("x.md"),
    ));
    assert!(with_brief.contains("--brief"), "{with_brief}");
    let running_planned = refusal(plan(&lists, AgentRole::Planner, &[Id(1)], Some("x.md")));
    assert!(
        running_planned.contains("no agent runs"),
        "{running_planned}"
    );
    let no_brief = refusal(plan(&lists, AgentRole::Planner, &[Id(1)], None));
    assert!(no_brief.contains("--brief"), "{no_brief}");
    let single = plan(&lists, AgentRole::Implementing, &[Id(1)], None).unwrap();
    assert_eq!(single.tier, Tier::Implementation);
    assert_eq!(single.work.places().len(), 1);
    assert_eq!(single.work.brief(), Some(brief.as_str()));
}

/// Runs an agent on item 1 in a demo whose item 2 also runs in its worktree,
/// and returns the demo with the agent's session id.
fn ended_agent(name: &str) -> (Demo, String) {
    let demo = project_demo(name);
    let side = demo.add_side(1, "agent A", "work");
    let brief = demo.brief("b.md");
    take(&demo, &["1", "2"], &side, "work", &brief);
    let init = init_line(TOOLS_JSON, "[]", "[]", "claude-sonnet-5-5");
    fake_claude(&demo, &[&init, &turn(2, 100, 1000), RESULT], 0);
    let (result, out) = run_command(&demo, &["--role", "implementing", "1"]);
    result.unwrap();
    // The agent's end stopped its item; the coordinator takes it again
    // before it resumes the agent.
    take(&demo, &["1"], &side, "work", &brief);
    let session = out
        .split(':')
        .next()
        .unwrap()
        .trim_start_matches("agent ")
        .to_string();
    (demo, session)
}

fn resume_command(demo: &Demo, args: &[&str]) -> (Result<()>, String) {
    let mut out = Vec::new();
    let result = resume(
        &demo.tool,
        &crate::args::Args::of(
            crate::command::Command::Agent(crate::command::agent::Resume),
            &words(&args[1..]),
        )
        .unwrap(),
        &demo.scratch.dir,
        &mut out,
    );
    (result, String::from_utf8(out).unwrap())
}

fn record_running(demo: &Demo, session: &str, socket: &std::path::Path) {
    let sessions = demo.tool.places.claude_sessions();
    std::fs::create_dir_all(&sessions).unwrap();
    let me = std::process::id();
    std::fs::write(
        sessions.join(format!("{me}.json")),
        format!(
            r#"{{"pid":{me},"sessionId":"{session}","startedAt":{},"messagingSocketPath":"{}"}}"#,
            crate::job_claim::now_nanos() / 1_000_000,
            socket.display()
        ),
    )
    .unwrap();
}

fn message_file(demo: &Demo, text: &str) -> String {
    let path = demo.scratch.dir.join("message.txt");
    std::fs::write(&path, text).unwrap();
    path.display().to_string()
}

#[test]
fn resume_sends_the_message_and_the_new_items_to_the_inbox_of_a_running_session() {
    let (demo, session) = ended_agent("ar-inbox");
    let socket = demo.scratch.dir.join("s.sock");
    let inbox = crate::testing::FakeInbox::listen(&socket);
    record_running(&demo, &session, &socket);
    let message = message_file(&demo, "Take item 2 next.\n");
    let (result, out) = resume_command(
        &demo,
        &[
            "resume",
            &session,
            "--item",
            "2",
            "--message-file",
            &message,
        ],
    );
    result.unwrap();
    assert!(out.contains("reached its inbox"), "{out}");
    let lines = inbox.received();
    assert_eq!(lines.len(), 1, "{lines:?}");
    for part in [
        "Take item 2 next.",
        "#2 Do the second thing now",
        "--done 1 --done 2",
        "Co-Authored-By: Claude Sonnet 5.5",
    ] {
        assert!(lines[0].contains(part), "{part}: {}", lines[0]);
    }
    assert_eq!(
        rows(&demo, "SELECT item FROM agent_item ORDER BY item"),
        ["Integer(1)", "Integer(2)"]
    );
    assert_eq!(
        rows(&demo, "SELECT number FROM agent_process"),
        ["Integer(1)"]
    );
}

#[test]
fn resume_runs_claude_with_resume_when_no_session_runs_or_the_inbox_is_gone() {
    for gone in [false, true] {
        let (demo, session) = ended_agent(if gone { "ar-gone" } else { "ar-ended" });
        if gone {
            let socket = demo.scratch.dir.join("s.sock");
            crate::testing::stale_socket(&socket);
            record_running(&demo, &session, &socket);
        }
        let init = init_line(TOOLS_JSON, "[]", "[]", "claude-sonnet-5-5");
        let dir = fake_claude(&demo, &[&init, RESULT], 0);
        let message = message_file(&demo, "Go on.\n");
        let (result, out) =
            resume_command(&demo, &["resume", &session, "--message-file", &message]);
        result.unwrap();
        assert!(out.contains("Landed abc."), "{out}");
        let args = std::fs::read_to_string(dir.join("args.txt")).unwrap();
        let args: Vec<&str> = args.lines().collect();
        assert_eq!(args[args.len() - 2..], ["--resume", session.as_str()]);
        assert!(!args.contains(&"--session-id"));
        assert!(
            std::fs::read_to_string(dir.join("prompt.txt"))
                .unwrap()
                .contains("Go on.")
        );
        assert_eq!(
            rows(
                &demo,
                "SELECT number, exit_status FROM agent_process ORDER BY number"
            ),
            ["Integer(1)|Integer(0)", "Integer(2)|Integer(0)"]
        );
    }
}

/// The finished agent's items close, and item 3 is taken in its worktree on a
/// new branch, as every take after a landing is.
#[test]
fn resume_takes_an_item_on_a_new_branch_of_the_agents_worktree_and_records_it() {
    for inbox in [false, true] {
        let (demo, session) = ended_agent(if inbox { "ar-new-in" } else { "ar-new" });
        for id in ["1", "2"] {
            item_words(&demo.tool, &words(&["finished", id, "--made", "the work"])).unwrap();
        }
        add_item(&demo, "Do the third thing now");
        let side = demo.main.parent().unwrap().join("demo-worktrees/side-1");
        crate::git::text(&side, &["switch", "-q", "-c", "next"]).unwrap();
        let brief = demo.brief("next.md");
        take(&demo, &["3"], &side, "next", &brief);
        let socket = demo.scratch.dir.join("s.sock");
        let listener = inbox.then(|| crate::testing::FakeInbox::listen(&socket));
        if inbox {
            record_running(&demo, &session, &socket);
        }
        let init = init_line(TOOLS_JSON, "[]", "[]", "claude-sonnet-5-5");
        let dir = fake_claude(&demo, &[&init, RESULT], 0);
        let (result, _) = resume_command(&demo, &["resume", &session, "--item", "3"]);
        result.unwrap();
        let message = match listener {
            Some(listener) => listener.received().remove(0),
            None => std::fs::read_to_string(dir.join("prompt.txt")).unwrap(),
        };
        assert!(message.contains("on branch next"), "{message}");
        assert!(message.contains("--done 3 --project demo"), "{message}");
        assert!(!message.contains("--done 1"), "{message}");
        let conn = db::open(&demo.store.database(), db::Make::Never).unwrap();
        let agent = agent_record::read(&conn, &session).unwrap().unwrap();
        let branches: Vec<&str> = agent
            .work
            .places()
            .iter()
            .map(|place| place.branch.as_str())
            .collect();
        assert_eq!(branches, ["next"]);
        assert_eq!(agent.items, [1, 3]);
    }
}

/// Finishes items 1 and 2, then takes a new item 3 in a second worktree.
fn take_third_in_another_worktree(demo: &Demo) -> std::path::PathBuf {
    for id in ["1", "2"] {
        item_words(&demo.tool, &words(&["finished", id, "--made", "the work"])).unwrap();
    }
    add_item(demo, "Do the third thing now");
    let side = demo.add_side(2, "agent B", "elsewhere");
    let brief = demo.brief("elsewhere.md");
    take(demo, &["3"], &side, "elsewhere", &brief);
    side
}

fn recorded_agent(demo: &Demo, session: &str) -> Agent {
    let conn = db::open(&demo.store.database(), db::Make::Never).unwrap();
    agent_record::read(&conn, session).unwrap().unwrap()
}

#[test]
fn resume_starts_the_agent_in_the_other_worktree_its_new_item_runs_in() {
    let (demo, session) = ended_agent("ar-moved");
    let side = take_third_in_another_worktree(&demo);
    let init = init_line(TOOLS_JSON, "[]", "[]", "claude-sonnet-5-5");
    let dir = fake_claude(&demo, &[&init, RESULT], 0);
    let (result, out) = resume_command(&demo, &["resume", &session, "--item", "3"]);
    result.unwrap();
    let folder = side.display().to_string();
    assert!(out.contains(&format!("resumed in {folder}")), "{out}");
    assert_eq!(
        std::fs::canonicalize(std::fs::read_to_string(dir.join("cwd.txt")).unwrap().trim())
            .unwrap(),
        std::fs::canonicalize(&side).unwrap()
    );
    let message = std::fs::read_to_string(dir.join("prompt.txt")).unwrap();
    let place = format!("Your worktree is {folder}, on branch elsewhere.");
    assert!(message.contains(&place), "{message}");
    assert!(message.contains("--done 3 --project demo"), "{message}");
    let agent = recorded_agent(&demo, &session);
    assert_eq!(
        agent.work.places(),
        [Place {
            worktree: folder.clone(),
            branch: "elsewhere".to_string()
        }]
    );
    assert_eq!(agent.folder, folder);
}

/// A running session keeps its process, so the folder its record names stays
/// until builds starts a process in the new worktree.
#[test]
fn a_running_agent_is_refused_a_message_for_an_item_in_another_worktree() {
    let (demo, session) = ended_agent("ar-moved-in");
    let first = recorded_agent(&demo, &session).folder;
    let side = take_third_in_another_worktree(&demo);
    let socket = demo.scratch.dir.join("s.sock");
    let _inbox = crate::testing::FakeInbox::listen(&socket);
    record_running(&demo, &session, &socket);
    let (result, _) = resume_command(&demo, &["resume", &session, "--item", "3"]);
    let said = result.unwrap_err().text();
    assert!(
        said.contains(&format!(
            "agent {session} runs in {first}, and its item runs in {}",
            side.display()
        )),
        "{said}"
    );
    let agent = recorded_agent(&demo, &session);
    assert_eq!(agent.items, [1]);
    assert_eq!(agent.folder, first);
}

/// A message with no item starts the agent where its item runs now, not in
/// the folder it ran in before.
#[test]
fn resume_with_no_item_starts_the_agent_where_its_running_item_runs() {
    let (demo, session) = ended_agent("ar-no-item");
    item_words(&demo.tool, &words(&["stop", "1", "--why", "moved"])).unwrap();
    let side = demo.add_side(2, "agent B", "elsewhere");
    take(
        &demo,
        &["1"],
        &side,
        "elsewhere",
        &demo.brief("elsewhere.md"),
    );
    let init = init_line(TOOLS_JSON, "[]", "[]", "claude-sonnet-5-5");
    let dir = fake_claude(&demo, &[&init, RESULT], 0);
    let message = message_file(&demo, "Go on.\n");

    let (result, out) = resume_command(&demo, &["resume", &session, "--message-file", &message]);
    result.unwrap();

    let folder = side.display().to_string();
    assert!(out.contains(&format!("resumed in {folder}")), "{out}");
    assert_eq!(
        std::fs::canonicalize(std::fs::read_to_string(dir.join("cwd.txt")).unwrap().trim())
            .unwrap(),
        std::fs::canonicalize(&side).unwrap()
    );
    assert_eq!(recorded_agent(&demo, &session).folder, folder);
}

/// builds removes a worktree once its items land, so a message with no item
/// for a finished agent names a folder that is gone: builds refuses it by
/// name, and the agent resumes with an item that runs in a worktree.
#[test]
fn resume_refuses_a_folder_that_is_gone_and_resumes_with_an_item_elsewhere() {
    let (demo, session) = ended_agent("ar-folder-gone");
    let first = recorded_agent(&demo, &session).folder;
    let side = take_third_in_another_worktree(&demo);
    std::fs::remove_dir_all(&first).unwrap();
    let init = init_line(TOOLS_JSON, "[]", "[]", "claude-sonnet-5-5");
    let dir = fake_claude(&demo, &[&init, RESULT], 0);
    let message = message_file(&demo, "Go on.\n");

    let (refused, _) = resume_command(&demo, &["resume", &session, "--message-file", &message]);
    let error = refused.unwrap_err().text();
    assert!(
        error.contains(&format!(
            "agent {session} would resume in {first}, which no longer exists"
        )),
        "{error}"
    );
    assert!(error.contains("--item N"), "{error}");
    assert!(!error.contains("No such file"), "{error}");
    assert_eq!(
        rows(&demo, "SELECT number FROM agent_process"),
        ["Integer(1)"]
    );

    let (result, out) = resume_command(&demo, &["resume", &session, "--item", "3"]);
    result.unwrap();
    assert!(
        out.contains(&format!("resumed in {}", side.display())),
        "{out}"
    );
    assert_eq!(
        std::fs::canonicalize(std::fs::read_to_string(dir.join("cwd.txt")).unwrap().trim())
            .unwrap(),
        std::fs::canonicalize(&side).unwrap()
    );
}

#[test]
fn resume_refuses_an_item_another_running_agent_runs() {
    let (demo, session) = ended_agent("ar-theirs");
    let side = take_third_in_another_worktree(&demo);
    let init = init_line(TOOLS_JSON, "[]", "[]", "claude-sonnet-5-5");
    fake_claude(&demo, &[&init, RESULT], 0);
    let (result, out) = run_command(&demo, &["--role", "implementing", "3"]);
    result.unwrap();
    take(
        &demo,
        &["3"],
        &side,
        "elsewhere",
        &demo.brief("elsewhere.md"),
    );
    let other = out
        .split(':')
        .next()
        .unwrap()
        .trim_start_matches("agent ")
        .to_string();
    record_running(&demo, &other, &demo.scratch.dir.join("other.sock"));
    let (refused, _) = resume_command(&demo, &["resume", &session, "--item", "3"]);
    let error = refused.unwrap_err().text();
    assert!(
        error.contains(&format!(
            "agent {other} runs now and has #3 in {}",
            side.display()
        )),
        "{error}"
    );
    assert_eq!(recorded_agent(&demo, &session).items, [1]);
    // Once the other agent has ended, its item can go to this one.
    std::fs::remove_dir_all(demo.tool.places.claude_sessions()).unwrap();
    let (result, _) = resume_command(&demo, &["resume", &session, "--item", "3"]);
    result.unwrap();
    assert_eq!(recorded_agent(&demo, &session).items, [1, 3]);
}

/// An agent of the implementation tier's model is refused an item taken at
/// the strongest tier, and resumes on its own item of the implementation tier.
#[test]
fn resume_refuses_an_item_of_another_tiers_model_and_takes_one_of_its_own() {
    let (demo, session) = ended_agent("ar-tier");
    add_item(&demo, "Do the third thing now");
    let side = demo.add_side(2, "agent B", "strong");
    take_with(
        &demo,
        &["3"],
        &side,
        "strong",
        &demo.brief("strong.md"),
        &["--tier", "strongest"],
    );
    let init = init_line(TOOLS_JSON, "[]", "[]", "claude-sonnet-5-5");
    fake_claude(&demo, &[&init, RESULT], 0);
    let (refused, _) = resume_command(&demo, &["resume", &session, "--item", "3"]);
    let error = refused.unwrap_err().text();
    assert!(
        error.contains(&format!(
            "#3 runs at the strongest tier, whose model is claude-opus-5-5, and agent {session} runs claude-sonnet-5-5"
        )),
        "{error}"
    );
    assert!(error.contains("`builds agent run`"), "{error}");
    assert_eq!(recorded_agent(&demo, &session).items, [1]);
    let (result, _) = resume_command(&demo, &["resume", &session, "--item", "1"]);
    result.unwrap();
}

/// An agent whose folder another agent now works in is not resumed there.
#[test]
fn resume_refuses_a_folder_another_running_agent_works_in() {
    let (demo, session) = ended_agent("ar-folder");
    let mine = recorded_agent(&demo, &session);
    let squatter = Agent {
        session: "squatter".into(),
        items: Vec::new(),
        ..mine.clone()
    };
    let conn = db::open(&demo.store.database(), db::Make::Never).unwrap();
    let process = agent_record::Process {
        pid: 1,
        pid_started: None,
        started_at: 1,
        message: "h".into(),
    };
    agent_record::start(&conn, &squatter, &process).unwrap();
    drop(conn);
    record_running(&demo, "squatter", &demo.scratch.dir.join("none.sock"));
    let message = message_file(&demo, "Go on.\n");
    let (refused, _) = resume_command(&demo, &["resume", &session, "--message-file", &message]);
    let error = refused.unwrap_err().text();
    assert!(
        error.contains(&format!("agent squatter runs now in {}", mine.folder)),
        "{error}"
    );
}

#[test]
fn resume_refuses_nothing_to_say_an_unknown_agent_and_an_item_that_does_not_run() {
    let (demo, session) = ended_agent("ar-refuse");
    let (nothing, _) = resume_command(&demo, &["resume", &session]);
    assert!(
        nothing
            .unwrap_err()
            .text()
            .contains("--item N or --message-file F")
    );
    let message = message_file(&demo, "x");
    let (unknown, _) = resume_command(&demo, &["resume", "nope", "--message-file", &message]);
    assert!(
        unknown
            .unwrap_err()
            .text()
            .contains("records no agent nope")
    );
    add_item(&demo, "Do the third thing now");
    let (waiting, _) = resume_command(&demo, &["resume", &session, "--item", "3"]);
    let error = waiting.unwrap_err().text();
    assert!(error.contains("#3 is not running"), "{error}");
}

/// An ended agent whose items are all closed has lost its folder, and a
/// resume runs it anyway: it makes the folder, and the end of the resumed
/// process deletes it again.
#[test]
fn resume_runs_a_finished_agent_whose_folder_is_gone() {
    let (demo, session) = ended_agent("ar-pruned");
    for id in ["1", "2"] {
        item_words(&demo.tool, &words(&["finished", id, "--made", "the work"])).unwrap();
    }
    let folder = demo.tool.places.agents().join(&session);
    assert!(!folder.exists(), "the last item's close deleted it");
    let init = init_line(TOOLS_JSON, "[]", "[]", "claude-sonnet-5-5");
    fake_claude(&demo, &[&init, RESULT], 0);
    let message = message_file(&demo, "Go on.\n");
    let (result, _) = resume_command(&demo, &["resume", &session, "--message-file", &message]);
    result.unwrap();
    assert!(!folder.exists(), "its end deleted the folder again");
    assert_eq!(
        rows(&demo, "SELECT number FROM agent_process"),
        ["Integer(1)", "Integer(2)"]
    );
}

/// An agent past the handoff size hands off to a fresh agent, so resume gives
/// it nothing: no message, whether or not its session runs, and no item.
#[test]
fn resume_refuses_an_agent_past_the_handoff_size() {
    for running in [false, true] {
        let (demo, session) = ended_agent(if running { "ar-past-run" } else { "ar-past" });
        let conn = db::open(&demo.store.database(), db::Make::Never).unwrap();
        agent_record::set_tokens(&conn, &session, agent_record::HANDOFF_TOKENS).unwrap();
        let socket = demo.scratch.dir.join("s.sock");
        let _inbox = running.then(|| crate::testing::FakeInbox::listen(&socket));
        if running {
            record_running(&demo, &session, &socket);
        }
        let message = message_file(&demo, "Go on.\n");
        for extra in [["--message-file", message.as_str()], ["--item", "2"]] {
            let (result, _) = resume_command(&demo, &["resume", &session, extra[0], extra[1]]);
            let error = result.unwrap_err().text();
            assert!(
                error.contains("past the handoff size of 550k")
                    && error.contains("builds agent run"),
                "{error}"
            );
        }
        assert_eq!(
            rows(&demo, "SELECT item FROM agent_item ORDER BY item"),
            ["Integer(1)"]
        );
        assert_eq!(
            rows(&demo, "SELECT number FROM agent_process"),
            ["Integer(1)"]
        );
    }
}

#[test]
fn a_judge_starts_in_the_rules_folder_at_the_strongest_tier_with_no_item_and_no_brief() {
    let demo = project_demo("agent-run-judge");
    let init = init_line(TOOLS_JSON, "[]", "[]", "claude-opus-5-5");
    let dir = fake_claude(&demo, &[&init, RESULT], 0);
    let (result, out) = run_command(&demo, &["--role", "judge"]);
    result.unwrap();
    assert!(
        out.contains("judge of project demo, model claude-opus-5-5"),
        "{out}"
    );
    let prompt = std::fs::read_to_string(dir.join("prompt.txt")).unwrap();
    for part in [
        "Demo is a tool.",
        "You are the judge of project demo.",
        "builds ack --project demo --role judge",
        "builds judge listen --project demo --by judge",
        "JUDGING",
        "/agents/",
    ] {
        assert!(prompt.contains(part), "{part}\n{prompt}");
    }
    assert!(!prompt.contains("The brief, "), "{prompt}");
    assert!(!prompt.contains("Co-Authored-By"), "{prompt}");
    let args = std::fs::read_to_string(dir.join("args.txt")).unwrap();
    let args: Vec<&str> = args.lines().collect();
    assert!(args.windows(2).any(|pair| pair == ["--name", "demo judge"]));
    assert_eq!(
        std::fs::canonicalize(std::fs::read_to_string(dir.join("cwd.txt")).unwrap().trim())
            .unwrap(),
        std::fs::canonicalize(&demo.tool.reviewer.rules_root).unwrap()
    );
    assert_eq!(
        rows(&demo, "SELECT role, tier, brief FROM agent"),
        ["Text(\"judge\")|Text(\"strongest\")|Null"]
    );
    assert_eq!(
        rows(&demo, "SELECT item FROM agent_item"),
        Vec::<String>::new()
    );
}

#[test]
fn a_judge_takes_no_item_and_no_brief_and_does_not_start_while_another_start_holds_the_lock() {
    let demo = project_demo("agent-run-judge-refused");
    let (result, _) = run_command(&demo, &["--role", "judge", "1"]);
    assert!(result.unwrap_err().text().contains("takes no item"));
    let brief = demo.brief("b.md");
    let refused = crate::args::Args::of(
        crate::command::Command::Agent(crate::command::agent::Run),
        &words(&["--role", "judge", "--brief", &brief]),
    )
    .unwrap_err()
    .text();
    assert!(refused.contains("usage: builds agent run"), "{refused}");
    let held =
        crate::flock::lock_creating(&judge::judge_lock(&demo.store.dir), libc::LOCK_EX).unwrap();
    let (result, _) = run_command(&demo, &["--role", "judge"]);
    let error = result.unwrap_err().text();
    assert!(error.contains("starting or resuming the judge"), "{error}");
    drop(held);
    assert_eq!(
        rows(&demo, "SELECT session FROM agent"),
        Vec::<String>::new()
    );
}

/// The judge a review starts in place of a session whose inbox is gone, which
/// still runs.
#[test]
fn a_judge_starts_while_the_inbox_of_a_hand_registered_judge_is_gone() {
    let demo = project_demo("agent-run-judge-gone-inbox");
    let socket = demo.scratch.dir.join("gone.sock");
    let inbox = crate::inbox::Messaging::new(socket.to_str().unwrap(), None).unwrap();
    let stamp = crate::lists::Stamp {
        at: demo.tool.now,
        by: "judge".to_string(),
    };
    let caller = crate::ack::agent::Caller {
        session: "s-hand".to_string(),
        id: "s-hand".to_string(),
    };
    demo.store
        .write(&stamp, "judge listen", |db| {
            let role = crate::listener::Role::Judge;
            crate::listener::listen(db, role, &inbox, &caller, &stamp)
        })
        .unwrap();
    crate::testing::running_session(&demo.tool.places, "s-hand");
    let init = init_line(TOOLS_JSON, "[]", "[]", "claude-opus-5-5");
    fake_claude(&demo, &[&init, RESULT], 0);
    let (result, out) = run_command(&demo, &["--role", "judge"]);
    result.unwrap();
    assert!(out.contains("judge of project demo"), "{out}");
}

/// The session of a judge that ran once and ended.
fn ended_judge(name: &str) -> (Demo, String) {
    let demo = project_demo(name);
    let init = init_line(TOOLS_JSON, "[]", "[]", "claude-opus-5-5");
    fake_claude(&demo, &[&init, RESULT], 0);
    let (result, out) = run_command(&demo, &["--role", "judge"]);
    result.unwrap();
    let session = out
        .lines()
        .next()
        .unwrap()
        .split(':')
        .next()
        .unwrap()
        .trim_start_matches("agent ")
        .to_string();
    (demo, session)
}

#[test]
fn a_message_resumes_an_idle_judge_under_the_lock_and_reaches_a_running_one_through_its_inbox() {
    let (demo, session) = ended_judge("ar-judge-resume");
    let message = message_file(&demo, "Findings wait.\n");
    // Another resume holds the lock: this one fails and sends nothing.
    let held =
        crate::flock::lock_creating(&judge::judge_lock(&demo.store.dir), libc::LOCK_EX).unwrap();
    let (result, _) = resume_command(&demo, &["resume", &session, "--message-file", &message]);
    let error = result.unwrap_err().text();
    assert!(error.contains("starting or resuming the judge"), "{error}");
    drop(held);
    let init = init_line(TOOLS_JSON, "[]", "[]", "claude-opus-5-5");
    let dir = fake_claude(&demo, &[&init, RESULT], 0);
    let (result, out) = resume_command(&demo, &["resume", &session, "--message-file", &message]);
    result.unwrap();
    assert!(out.contains("resumed in"), "{out}");
    let args = std::fs::read_to_string(dir.join("args.txt")).unwrap();
    let args: Vec<&str> = args.lines().collect();
    assert_eq!(args[args.len() - 2..], ["--resume", session.as_str()]);
    assert!(args.windows(2).any(|pair| pair == ["--name", "demo judge"]));
    assert_eq!(
        rows(&demo, "SELECT number FROM agent_process ORDER BY number"),
        ["Integer(1)", "Integer(2)"]
    );
    // The lock is free again once the process is recorded.
    drop(
        crate::flock::try_lock_creating(&judge::judge_lock(&demo.store.dir), libc::LOCK_EX)
            .unwrap()
            .expect("the resume released the lock"),
    );
    // A running judge takes the message in its inbox.
    let socket = demo.scratch.dir.join("s.sock");
    let inbox = crate::testing::FakeInbox::listen(&socket);
    record_running(&demo, &session, &socket);
    let (result, out) = resume_command(&demo, &["resume", &session, "--message-file", &message]);
    result.unwrap();
    assert!(out.contains("reached its inbox"), "{out}");
    assert!(inbox.received()[0].contains("Findings wait."));
    let (result, _) = resume_command(&demo, &["resume", &session, "--item", "1"]);
    assert!(result.unwrap_err().text().contains("takes no item"));
}

#[test]
fn a_resume_that_inherits_the_judge_lock_releases_it_once_it_is_recorded() {
    use std::os::fd::AsRawFd;
    let (mut demo, session) = ended_judge("ar-judge-inherit");
    let message = message_file(&demo, "Findings wait.\n");
    let lock =
        crate::flock::lock_creating(&judge::judge_lock(&demo.store.dir), libc::LOCK_EX).unwrap();
    // The process that starts the resume passes on a descriptor of its lock.
    demo.tool.held_judge_lock = Some(unsafe { libc::dup(lock.as_raw_fd()) });
    let init = init_line(TOOLS_JSON, "[]", "[]", "claude-opus-5-5");
    fake_claude(&demo, &[&init, RESULT], 0);
    let (result, _) = resume_command(&demo, &["resume", &session, "--message-file", &message]);
    result.unwrap();
    // The lock of the descriptor this test still holds is released too.
    let free = crate::flock::try_lock_creating(&judge::judge_lock(&demo.store.dir), libc::LOCK_EX)
        .unwrap();
    assert!(free.is_some(), "the resume left the lock held");
    drop(lock);
}
