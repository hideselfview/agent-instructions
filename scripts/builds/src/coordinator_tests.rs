use super::*;
use crate::lists::fixtures::{NOON, make_store};
use crate::testing::{FakeInbox, Scratch, running_session};

const TOKEN: &str = "coordinator-token-4e2a";

/// A store of project demo, in a scratch folder with a short path for
/// sockets.
struct Held {
    scratch: Scratch,
    tool: Tool,
    store: Store,
}

fn held(name: &str) -> Held {
    let scratch = Scratch::new(name);
    let mut tool = scratch.tool(0);
    tool.now = NOON;
    let store = make_store(&tool.places, &["bae"]);
    Held {
        scratch,
        tool,
        store,
    }
}

fn caller(session: &str, id: &str) -> Caller {
    Caller {
        session: session.to_string(),
        id: id.to_string(),
    }
}

impl Held {
    fn socket(&self) -> std::path::PathBuf {
        self.scratch.dir.join("c.sock")
    }

    fn inbox(&self) -> Messaging {
        Messaging::new(self.socket().to_str().unwrap(), Some(TOKEN)).unwrap()
    }

    /// Runs `builds coordinator listen --project demo --by coordinator` as
    /// <caller>.
    fn listen(&self, caller: Option<&Caller>, inbox: Option<&Messaging>) -> Result<String> {
        let args: Vec<String> = ["--project", "demo", "--by", "coordinator"]
            .map(String::from)
            .to_vec();
        listen_command(
            &self.tool,
            &crate::args::Args::of(
                crate::command::Command::Coordinator(crate::command::coordinator::Listen),
                &args,
            )
            .unwrap(),
            &self.scratch.dir,
            caller,
            inbox,
        )
    }

    fn running(&self) -> Vec<Running> {
        crate::testing::running_claude(&self.tool.places)
    }

    fn listening(&self) -> Option<Coordinator> {
        listening(
            &self.store.open_existing().unwrap(),
            &self.tool.sessions(),
            &self.running(),
        )
        .unwrap()
    }
}

#[test]
fn the_session_that_listens_coordinates_while_it_runs_and_a_later_one_replaces_it() {
    let h = held("coordinator-listen");
    assert_eq!(h.listening(), None, "no session has listened");
    let said = h
        .listen(Some(&caller("s-old", "s-old")), Some(&h.inbox()))
        .unwrap();
    assert!(said.contains("coordinates project demo"), "{said}");
    assert_eq!(
        h.listening(),
        None,
        "the coordinator's session does not run"
    );
    running_session(&h.tool.places, "s-old");
    let coordinator = h.listening().expect("the coordinator's session runs");
    assert_eq!(
        (coordinator.session.as_str(), coordinator.by.as_str()),
        ("s-old", "coordinator")
    );
    assert_eq!(coordinator.inbox, h.inbox());
    assert!(!format!("{coordinator:?}").contains(TOKEN));
    h.listen(Some(&caller("s-new", "s-new")), Some(&h.inbox()))
        .unwrap();
    assert_eq!(h.listening(), None, "the old coordinator no longer listens");
    let registration = registration(&h.store.open_existing().unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(
        registration,
        Registration {
            session: "s-new".to_string(),
            runtime: Runtime::Claude,
            by: "coordinator".to_string(),
            at: NOON,
        }
    );
    assert!(!registration.listens(&h.running()));
}

#[test]
fn only_a_sessions_main_agent_with_an_inbox_listens() {
    let h = held("coordinator-refused");
    let dispatched = h
        .listen(Some(&caller("s1", "a1")), Some(&h.inbox()))
        .unwrap_err()
        .text();
    assert!(
        dispatched.contains("shares that session's inbox"),
        "{dispatched}"
    );
    let outside = h.listen(None, Some(&h.inbox())).unwrap_err().text();
    assert!(outside.contains("Codex or Claude Code"), "{outside}");
    let no_inbox = h
        .listen(Some(&caller("s1", "s1")), None)
        .unwrap_err()
        .text();
    assert!(
        no_inbox.contains("cannot receive notifications"),
        "{no_inbox}"
    );
    assert_eq!(
        registration(&h.store.open_existing().unwrap()).unwrap(),
        None,
        "no refused listen was kept"
    );
}

/// The store keeps the coordinator's token, and its write log leaves it out.
#[test]
fn the_coordinators_token_is_kept_and_not_logged() {
    let h = held("coordinator-secret");
    h.listen(Some(&caller("s-c", "s-c")), Some(&h.inbox()))
        .unwrap();
    let db = h.store.open_existing().unwrap();
    let kept: Option<String> = db
        .query_row("SELECT token FROM coordinator", [], |row| row.get(0))
        .unwrap();
    assert_eq!(kept.as_deref(), Some(TOKEN));
    let log = crate::lists::store::read_log(&db).unwrap();
    assert!(!format!("{log:?}").contains(TOKEN));
}

#[test]
fn a_message_reaches_the_coordinator_that_listens_and_nobody_otherwise() {
    let h = held("coordinator-tell");
    let db = h.store.open_existing().unwrap();
    let sessions = h.tool.sessions();
    assert_eq!(
        tell(&db, "demo", &sessions, &h.running(), "agent ended").unwrap(),
        Told::Nobody
    );
    h.listen(Some(&caller("s-c", "s-c")), Some(&h.inbox()))
        .unwrap();
    running_session(&h.tool.places, "s-c");
    let inbox = FakeInbox::listen(&h.socket());
    assert_eq!(
        tell(&db, "demo", &sessions, &h.running(), "agent ended").unwrap(),
        Told::Sent(Sent::Delivered)
    );
    let lines = inbox.received();
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(lines[0].contains(TOKEN), "{lines:?}");
    assert!(
        lines[1].contains("You coordinate project demo: agent ended"),
        "{lines:?}"
    );
}

/// One Codex thread that coordinates two projects gets one report naming
/// both, and builds starts the Codex program once to check the thread.
#[test]
fn a_thread_that_coordinates_two_projects_is_checked_once() {
    const THREAD: &str = "00000000-0000-4000-8000-000000000007";
    let h = held("coordinator-two");
    let other = crate::lists::fixtures::make_store_named(&h.tool.places, "other", &["bae"]);
    let inbox = Messaging::restore("codex", THREAD, None).unwrap();
    let stamp = crate::lists::Stamp {
        at: NOON,
        by: "coordinator".to_string(),
    };
    for store in [&h.store, &other] {
        store
            .write(&stamp, "coordinator listen", |db| {
                crate::listener::listen(
                    db,
                    crate::listener::Role::Coordinator,
                    &inbox,
                    &caller(THREAD, THREAD),
                    &stamp,
                )
            })
            .unwrap();
    }
    let checks = h.scratch.dir.join("checks");
    h.scratch.stand_in(
        "codex",
        &format!(
            r#"echo check >> {checks}
read request
printf '%s\n' '{{"id":1,"result":{{}}}}'
read request
printf '%s\n' '{{"id":2,"result":{{"thread":{{"id":"{THREAD}","status":{{"type":"notLoaded"}}}}}}}}'
"#,
            checks = checks.display()
        ),
    );
    let found = every_listening(&[h.store.clone(), other], &h.scratch.sessions(), &[]).unwrap();
    assert_eq!(
        found
            .iter()
            .map(|one| (one.coordinator.session.as_str(), one.projects.clone()))
            .collect::<Vec<_>>(),
        [(THREAD, vec!["demo".to_string(), "other".to_string()])]
    );
    assert_eq!(std::fs::read_to_string(&checks).unwrap(), "check\n");
}
