//! `builds agent run`: starts an agent on items the coordinator took, or on
//! items a planner plans, and runs until the agent's process ends. builds
//! writes the agent's opening prompt from the items, the brief, the
//! project's hard limits and the workflow's sections, starts `claude` with
//! the flags of the role, records the session, and reads the agent's context
//! from the stream as it passes (`agent_stream`). The sibling commands
//! (`resume`, `list`, `show`) share this file's records and log.

use std::io::Write;
use std::path::{Path, PathBuf};

use rusqlite::TransactionBehavior;

use crate::agent_launch::{self, Log, Session};
use crate::agent_prompt::{Brief, Item, Opening, Task};
use crate::agent_record::{self, Agent, AgentRole, Place, Process, Work};
use crate::agent_stream::{Line, Report};
use crate::args::Args;
use crate::claude_sessions::Running;
use crate::db::{self, Sql};
use crate::fail;
use crate::fail::{Context, Fail, Result};
use crate::lists::draft::find_brief;
use crate::lists::item::open_item;
use crate::lists::item_show::render_item;
use crate::lists::project_file;
use crate::lists::spec_check::Brief as BriefFile;
use crate::lists::store::{Store, resolve_by};
use crate::lists::{Id, Lists};
use crate::model_tier::Tier;
use crate::output::note;
use crate::places::Places;
use crate::review::judge;
use crate::review::provider::Provider;
use crate::tool::Tool;

/// What `run` starts an agent on, from the items' records.
#[derive(Debug, PartialEq, Eq)]
pub struct Plan {
    /// What the agent is to do, with the brief's name: the items' brief, or
    /// the planner's `--brief`.
    pub work: Work,
    pub tier: Tier,
    pub ids: Vec<Id>,
}

/// The worktree and branch of each repo <item> runs in, by worktree; none
/// when it does not run.
fn run_places(item: &crate::lists::Item) -> Vec<Place> {
    let mut places: Vec<Place> = item
        .running
        .iter()
        .map(|run| Place {
            worktree: run.worktree.clone(),
            branch: run.branch.clone(),
        })
        .collect();
    places.sort_by(|a, b| a.worktree.cmp(&b.worktree));
    places
}

/// Checks <ids> for an agent of <role> and says what it runs on. An
/// implementing agent takes items that run, all in the same worktrees with
/// the same brief and tier, and no `--brief`. A planner takes open items that
/// no agent runs, with `--brief`.
pub fn plan(lists: &Lists, role: AgentRole, ids: &[Id], brief: Option<&str>) -> Result<Plan> {
    if ids.is_empty() {
        fail!(
            "{}",
            crate::command::Command::Agent(crate::command::agent::Run).usage_text()
        );
    }
    let items = ids
        .iter()
        .map(|id| open_item(lists, *id))
        .collect::<Result<Vec<_>>>()?;
    match role {
        AgentRole::Judge => fail!("a judge takes no item: start it with `--role judge` alone"),
        AgentRole::Planner => {
            let Some(brief) = brief else {
                fail!("a planner needs the brief that says what to plan: pass --brief P");
            };
            for item in &items {
                if let Some(running) = item.running.first() {
                    fail!(
                        "{} runs in {}, and a planner starts only on items no agent runs",
                        item.id,
                        running.worktree
                    );
                }
            }
            Ok(Plan {
                work: Work::Planner {
                    brief: brief.to_string(),
                },
                tier: Tier::Strongest,
                ids: ids.to_vec(),
            })
        }
        AgentRole::Implementing => {
            if brief.is_some() {
                fail!(
                    "an implementing agent takes the brief its items run with, so --brief names none: it applies to a planner"
                );
            }
            let key = |item: &crate::lists::Item| {
                let run = item.running.first()?;
                Some((run_places(item), run.brief.clone(), run.tier))
            };
            let mut first = None;
            for item in &items {
                let Some(held) = key(item) else {
                    fail!(
                        "{} is not running: take it with `builds item take` before an agent starts on it",
                        item.id
                    );
                };
                match &first {
                    None => first = Some((item.id, held)),
                    Some((first_id, first_held)) if *first_held != held => fail!(
                        "{first_id} and {} run in different worktrees, with different briefs or at different tiers; start one agent for items that run together",
                        item.id
                    ),
                    Some(_) => {}
                }
            }
            let (_, (places, brief, tier)) = first.expect("the items are not empty");
            Ok(Plan {
                work: Work::Implementing { places, brief },
                tier,
                ids: ids.to_vec(),
            })
        }
    }
}

/// A new Claude Code session id: a random version 4 UUID.
fn new_session_id() -> Result<String> {
    let mut bytes = [0u8; 16];
    bytes[..8].copy_from_slice(&(crate::ack::text::random()? as u64).to_le_bytes());
    bytes[8..].copy_from_slice(&(crate::ack::text::random()? as u64).to_le_bytes());
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex = crate::text::hex(&bytes);
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    ))
}

/// The folder of the agents' worktrees for the repo whose main checkout
/// holds <brief>: where a planner runs.
fn planner_folder(tool: &Tool, repos: &[String], brief: &Path) -> Result<PathBuf> {
    for repo in repos {
        let main = tool.places.home.join(crate::host::clone_path(repo));
        if brief.starts_with(&main) {
            let folder = main.with_file_name(format!("{repo}-worktrees"));
            if !folder.is_dir() {
                fail!(
                    "the brief {} is in repo {repo}, whose worktrees folder {} does not exist",
                    brief.display(),
                    folder.display()
                );
            }
            return Ok(folder);
        }
    }
    fail!(
        "the brief {} is in the main checkout of none of the project's repos ({}), so builds finds no worktrees folder for the planner",
        brief.display(),
        repos.join(", ")
    )
}

/// What the folder of an agent holds on the build volume.
struct Folder {
    log: PathBuf,
    scratch: PathBuf,
}

fn make_folder(tool: &Tool, session: &str) -> Result<Folder> {
    tool.places.require_volume()?;
    let dir = tool.places.agents().join(session);
    let scratch = dir.join("scratch");
    std::fs::create_dir_all(&scratch).context(|| format!("creating {}", scratch.display()))?;
    Ok(Folder {
        log: dir.join(agent_launch::LOG_FILE),
        scratch,
    })
}

/// The name an agent shows in Claude Code's resume list.
fn agent_name(project: &str, role: AgentRole, items: &[u32]) -> String {
    let mut words = vec![project.to_string()];
    words.extend(items.iter().map(u32::to_string));
    words.push(role.word().to_string());
    words.join(" ")
}

/// Each of <ids> as `builds item show` prints it.
fn item_texts(lists: &Lists, ids: &[Id], now: i64) -> Result<Vec<String>> {
    ids.iter().map(|id| render_item(lists, *id, now)).collect()
}

/// <ids> with their <texts>, for the prompt and the resume message.
fn item_refs<'a>(ids: &[Id], texts: &'a [String]) -> Vec<Item<'a>> {
    ids.iter()
        .zip(texts)
        .map(|(id, text)| Item { id: id.0, text })
        .collect()
}

/// When the kernel says process <pid> started, None when the process list
/// does not show it, since it had ended already. Fails when builds cannot read
/// the process list.
fn kernel_start(pid: i32) -> Result<Option<i64>> {
    Ok(crate::procs::Processes::read()?
        .get(pid)
        .map(|process| process.started))
}

/// Records process <started> with <write>, in one transaction that also
/// holds what <write> records of the agent: the process starts at <now> and
/// is sent <message>. When recording fails, stops the process and fails.
fn record_process<T>(
    store: &Store,
    started: agent_launch::Started,
    message: &str,
    now: i64,
    write: impl FnOnce(&rusqlite::Connection, &Process) -> Result<T>,
) -> Result<(agent_launch::Started, T)> {
    let attempt = (|| -> Result<T> {
        let process = Process {
            pid: started.pid(),
            pid_started: kernel_start(started.pid())?,
            started_at: now,
            message: crate::review::texts::hash(message),
        };
        let mut conn = db::open(&store.database(), db::Make::Never)?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .sql()?;
        let written = write(&tx, &process)?;
        tx.commit().sql()?;
        Ok(written)
    })();
    match attempt {
        Ok(written) => Ok((started, written)),
        Err(error) => {
            started.stop();
            Err(error)
        }
    }
}

/// The judge lock of <store>, held by this process: the one the process that
/// started it passed on (`Tool::held_judge_lock`), or a new one, which fails while another
/// start or resume of the project's judge holds it.
fn hold_judge_lock(tool: &Tool, store: &Store) -> Result<std::fs::File> {
    if let Some(fd) = tool.held_judge_lock {
        return crate::flock::adopt(fd);
    }
    match crate::flock::try_lock_creating(&judge::judge_lock(&store.dir), libc::LOCK_EX)? {
        Some(lock) => Ok(lock),
        None => fail!(
            "builds is starting or resuming the judge of project {} in another process: run this command again once that process has recorded itself",
            store.project
        ),
    }
}

/// Releases <lock>, the judge lock, now that the process it kept others out
/// for is recorded.
fn release_judge_lock(lock: &std::fs::File) -> Result<()> {
    crate::flock::unlock(lock).context(|| "releasing the judge lock".to_string())
}

/// `builds agent run --role judge`: starts the project's judge session, in the
/// folder of the rules checkout, and runs until its process ends. Refuses when
/// the project has a judge that builds reaches or one starts (review/judge.rs).
/// builds reaches no judge that cannot work (review/judge_stall.rs), nor one
/// that a session registered by hand whose inbox is gone.
fn run_judge(
    tool: &Tool,
    args: &Args,
    cwd: &Path,
    out: &mut dyn Write,
    store: &Store,
) -> Result<()> {
    if !args.positional().is_empty() {
        fail!("a judge takes no item: start it with `--role judge --project P`");
    }
    let lists = store.load()?;
    let started_by = resolve_by(args, cwd)?;
    let file = project_file::load(&tool.reviewer.rules_root, &lists.project)?;
    let lock = hold_judge_lock(tool, store)?;
    let sessions = tool.sessions();
    let running = judge::running_claude(&sessions)?;
    {
        let db = store.open_existing()?;
        let reached = judge::reach(&db, &sessions, &running, tool.now)?;
        let reaches = match &reached {
            judge::Reached::Judge(judge::Reach::Inbox(judge)) => !sessions.gone(&judge.inbox)?,
            judge::Reached::Judge(_) => true,
            judge::Reached::CannotWork(_) | judge::Reached::Nobody => false,
        };
        if reaches || judge::is_starting(&db, &running)? {
            fail!(
                "project {} has a judge already: send it a message with `builds agent resume`, or wait for it",
                lists.project
            );
        }
    }
    let folder = tool.reviewer.rules_root.clone();
    let session = new_session_id()?;
    let tier = Tier::Strongest;
    let model = tier.model(Provider::Claude);
    let name = agent_name(&lists.project, AgentRole::Judge, &[]);
    let arguments = agent_launch::arguments(
        model,
        &name,
        Session::New(&session),
        &tool.reviewer.rules_root,
    )?;
    let made = make_folder(tool, &session)?;
    let prompt = Opening {
        project: &lists.project,
        description: &file.description,
        work: &Work::Judge,
        task: Task::Judge,
        message: None,
        hard_limits_file: &file.path,
        hard_limits: &file.hard_limits,
        trailer: tier.trailer(),
        scratch: &made.scratch.display().to_string(),
    }
    .text();
    let command = agent_launch::command(&tool.system, &arguments, &folder)?;
    let started = agent_launch::start(command, &prompt, Log::append(&made.log)?)?;
    let agent = Agent {
        session: session.clone(),
        work: Work::Judge,
        model: model.to_string(),
        tier,
        folder: folder.display().to_string(),
        started_at: tool.now,
        started_by,
        items: Vec::new(),
        context: None,
    };
    let (started, ()) = record_process(store, started, &prompt, tool.now, |db, process| {
        agent_record::start(db, &agent, process)
    })?;
    release_judge_lock(&lock)?;
    let _ = writeln!(
        out,
        "agent {session}: {} of project {}, model {model}, folder {}, log {}",
        AgentRole::Judge.word(),
        lists.project,
        folder.display(),
        made.log.display()
    );
    let _ = out.flush();
    drive(tool, store, &session, 1, model, started, out)
}

/// `builds agent run`, printing to <out>.
/// `builds agent run`.
pub fn run(tool: &Tool, args: &Args, cwd: &Path, out: &mut dyn Write) -> Result<()> {
    crate::pause::refuse_while_paused(&tool.places, "builds agent run")?;
    let word = args.require("role")?;
    let Some(role) = AgentRole::from_word(word) else {
        fail!("--role takes implementing, planner or judge, not {word:?}");
    };
    if role == AgentRole::Judge {
        let store = Store::resolve(&tool.places, args, cwd)?;
        return run_judge(tool, args, cwd, out, &store);
    }
    let ids = args
        .positional()
        .iter()
        .map(|text| Id::parse(text))
        .collect::<Result<Vec<_>>>()?;
    let store = Store::resolve(&tool.places, args, cwd)?;
    let lists = store.load()?;
    let plan = plan(&lists, role, &ids, args.value("brief")?)?;
    let started_by = resolve_by(args, cwd)?;
    let file = project_file::load(&tool.reviewer.rules_root, &lists.project)?;
    let repos = store.repos()?;
    let brief_name = plan
        .work
        .brief()
        .expect("a plan of items has a brief")
        .to_string();
    let brief_path = find_brief(&tool.places, &repos, &brief_name)?;
    let brief = BriefFile::read(&brief_name, &brief_path)?;
    let message = match args.value("message-file")? {
        Some(path) => Some(
            std::fs::read_to_string(path).context(|| format!("reading the message file {path}"))?,
        ),
        None => None,
    };
    let texts = item_texts(&lists, &ids, tool.now)?;
    let items = item_refs(&ids, &texts);
    let folder = match &plan.work {
        Work::Implementing { places, .. } => PathBuf::from(&places[0].worktree),
        Work::Planner { .. } => planner_folder(tool, &repos, &brief_path)?,
        Work::Judge => unreachable!("run starts a judge before it plans items"),
    };
    let session = new_session_id()?;
    let model = plan.tier.model(Provider::Claude);
    let item_numbers: Vec<u32> = ids.iter().map(|id| id.0).collect();
    let name = agent_name(&lists.project, role, &item_numbers);
    let arguments = agent_launch::arguments(
        model,
        &name,
        Session::New(&session),
        &tool.reviewer.rules_root,
    )?;
    let made = make_folder(tool, &session)?;
    let prompt = Opening {
        project: &lists.project,
        description: &file.description,
        work: &plan.work,
        task: Task::Items {
            items: &items,
            brief: &Brief {
                name: &brief.name,
                text: &brief.text,
            },
        },
        message: message.as_deref(),
        hard_limits_file: &file.path,
        hard_limits: &file.hard_limits,
        trailer: plan.tier.trailer(),
        scratch: &made.scratch.display().to_string(),
    }
    .text();
    let command = agent_launch::command(&tool.system, &arguments, &folder)?;
    let started = agent_launch::start(command, &prompt, Log::append(&made.log)?)?;
    let agent = Agent {
        session: session.clone(),
        work: plan.work,
        model: model.to_string(),
        tier: plan.tier,
        folder: folder.display().to_string(),
        started_at: tool.now,
        started_by,
        items: item_numbers,
        context: None,
    };
    let (started, ()) = record_process(&store, started, &prompt, tool.now, |db, process| {
        agent_record::start(db, &agent, process)
    })?;
    let _ = writeln!(
        out,
        "agent {session}: {} of project {}, model {model}, folder {}, log {}",
        role.word(),
        lists.project,
        folder.display(),
        made.log.display()
    );
    let _ = out.flush();
    drive(tool, &store, &session, 1, model, started, out)
}

/// Reads the agent's stream until its process ends: checks what Claude Code
/// started against <model>, records the context of each turn, then records
/// the end of process <number>, prints the agent's last result whole and
/// the exit status, tells the coordinator when the end stopped items that
/// did not land (`tell_ended`), and fails with the status when it is not 0.
fn drive(
    tool: &Tool,
    store: &Store,
    session: &str,
    number: u32,
    model: &str,
    mut started: agent_launch::Started,
    out: &mut dyn Write,
) -> Result<()> {
    let places = &tool.places;
    let mut report: Option<Report> = None;
    let mut context: Option<u64> = None;
    let mut context_failed = false;
    let read = started.read(|line| {
        match line {
            Line::Init(init) => agent_launch::check_init(model, &init)?,
            Line::Turn { context: tokens } => {
                context = Some(tokens);
                let recorded = record_context(
                    store,
                    session,
                    tokens,
                    crate::install_gate::install_ran,
                    || hand_to_installed(places, &store.project, session, &Handed::Context(tokens)),
                );
                if let Err(error) = recorded
                    && !context_failed
                {
                    context_failed = true;
                    note(format!(
                        "builds could not record the agent's context, which the log still holds: {}",
                        error.text()
                    ));
                }
            }
            Line::Result(result) => report = Some(result),
            Line::Other => {}
        }
        Ok(())
    });
    let status = started.finish()?;
    let ending = Ending {
        number,
        at: crate::clock::now(),
        status,
        turn: context.map(|context| Turn {
            context,
            window: report.as_ref().and_then(|r| r.window),
        }),
    };
    let ended = record_ending(
        places,
        store,
        session,
        &ending,
        crate::install_gate::install_ran,
        |ending| hand_to_installed(places, &store.project, session, &Handed::End(ending)),
    );
    read?;
    match &report {
        Some(report) => {
            let _ = writeln!(out, "{}", report.text);
        }
        None => {
            let _ = writeln!(out, "the agent printed no result");
        }
    }
    let _ = writeln!(out, "agent {session} ended with exit status {status}");
    if let Some(ended) = ended? {
        tell_ended(places, &tool.sessions(), store, &ended)?;
    }
    if status != 0 {
        return Err(Fail::Exit(status));
    }
    Ok(())
}

/// The last turn of an agent: its context, and the context window its
/// result reported.
struct Turn {
    context: u64,
    window: Option<u64>,
}

/// What an agent's process leaves in the store when it ends.
struct Ending {
    number: u32,
    at: i64,
    status: i32,
    /// The agent's last turn, if it had one.
    turn: Option<Turn>,
}

/// An item that the end of an agent stops, with the worktrees it keeps
/// (`item_command::work_to_keep`).
struct ItemStop {
    id: Id,
    /// The item's number and title, as the coordinator reads them.
    named: String,
    kept: Vec<crate::lists::item_command::Keeping>,
}

/// What the end of an agent stops: its items that still run, and the
/// worktrees the agent worked in.
struct Stops {
    items: Vec<ItemStop>,
    places: Vec<Place>,
}

/// An agent that ended with items that did not land, which builds stopped.
struct Ended {
    session: String,
    /// The stopped items' numbers and titles.
    items: Vec<String>,
    /// The worktrees the agent worked in.
    places: Vec<Place>,
}

/// Who writes what the end of <session> changes in the lists.
fn ending_stamp(session: &str, at: i64) -> crate::lists::Stamp {
    crate::lists::Stamp {
        at,
        by: format!("agent {session}"),
    }
}

/// The items that the end of <session> stops, with what each keeps: each
/// item the agent has that still runs, in the agent's own worktrees, unless
/// another agent that runs now has it there. An item that landed or finished
/// no longer runs. Only an implementing agent has items that run. Reads the
/// worktrees' git state, so it runs before the store's write.
fn plan_stops(
    places: &Places,
    store: &Store,
    session: &str,
    stamp: &crate::lists::Stamp,
) -> Result<Stops> {
    let none = Stops {
        items: Vec::new(),
        places: Vec::new(),
    };
    let lists = store.load()?;
    let agents = {
        let conn = db::open(&store.database(), db::Make::Never)?;
        agent_record::read_all(&conn)?
    };
    let Some(agent) = agents.iter().find(|agent| agent.session == session) else {
        return Ok(none);
    };
    if !matches!(agent.work, Work::Implementing { .. }) {
        return Ok(none);
    }
    let running = crate::claude_sessions::running_sessions(places)?;
    let own = agent.work.places();
    let mut stopping = Vec::new();
    for number in &agent.items {
        let Some(item) = lists.item(Id(*number)) else {
            continue;
        };
        let in_own_places = item
            .running
            .iter()
            .all(|run| own.iter().any(|place| place.worktree == run.worktree));
        if !item.running.is_empty()
            && in_own_places
            && running_holder(item, session, &agents, &running).is_none()
        {
            stopping.push(item);
        }
    }
    let ids: Vec<Id> = stopping.iter().map(|item| item.id).collect();
    let mut stops = Vec::new();
    if !stopping.is_empty() {
        let every = crate::lists::store::every_lists(places)?;
        // As stops in turn: each item sees the ones after it still running,
        // so the last of the items that share a worktree keeps it.
        for (at, item) in stopping.into_iter().enumerate() {
            let kept = crate::lists::item_command::work_to_keep(
                &every,
                &store.project,
                item,
                &ids[..=at],
                stamp,
            )?;
            stops.push(ItemStop {
                id: item.id,
                named: item.named(None),
                kept,
            });
        }
    }
    Ok(Stops {
        items: stops,
        places: own.to_vec(),
    })
}

/// Records <turn> of <session> in the write <conn> is in: the context, and
/// the window when the turn has one.
fn apply_turn(conn: &rusqlite::Connection, session: &str, turn: &Turn) -> Result<()> {
    agent_record::set_tokens(conn, session, turn.context)?;
    if let Some(window) = turn.window {
        agent_record::set_window(conn, session, window)?;
    }
    Ok(())
}

/// Records <ending> of <session> and stops <stops> in the write <conn> is in:
/// the context, the window, the end of process and the stop of each item
/// that still runs commit together or not at all.
fn apply_ending(
    conn: &rusqlite::Connection,
    session: &str,
    ending: &Ending,
    stops: &[ItemStop],
) -> Result<Vec<Id>> {
    if let Some(turn) = &ending.turn {
        apply_turn(conn, session, turn)?;
    }
    agent_record::end_process(conn, session, ending.number, ending.at, ending.status)?;
    let stamp = ending_stamp(session, ending.at);
    let lists = crate::lists::store::read(conn)?;
    let mut stopped = Vec::new();
    for stop in stops {
        // An item that stopped, landed or finished since the plan has nothing
        // left to stop.
        if lists
            .item(stop.id)
            .is_none_or(|item| item.running.is_empty())
        {
            continue;
        }
        crate::lists::item_command::stop_in(conn, stop.id, &stamp, "its agent ended", &stop.kept)?;
        stopped.push(stop.id);
    }
    Ok(stopped)
}

/// Records <ending> of <session> in <store>, stops the agent's items that
/// still run, then removes the claim of each worktree they keep, as `item
/// stop` does. Gives the agent when it stopped items, for `tell_ended`.
fn write_ending(
    places: &Places,
    store: &Store,
    session: &str,
    ending: &Ending,
) -> Result<Option<Ended>> {
    let stamp = ending_stamp(session, ending.at);
    let stops = plan_stops(places, store, session, &stamp)?;
    let stopped = store.write(&stamp, &format!("agent {session} ended"), |conn| {
        apply_ending(conn, session, ending, &stops.items)
    })?;
    let mut items = Vec::new();
    for stop in stops.items.iter().filter(|stop| stopped.contains(&stop.id)) {
        note(format!(
            "stopped {}: its agent ended{}",
            stop.id,
            crate::lists::item_command::scratch_words(&stop.kept)
        ));
        crate::lists::item_command::remove_claims(
            stop.id,
            &crate::lists::item_command::kept_of(&stop.kept),
            false,
        )?;
        items.push(stop.named.clone());
    }
    Ok((!items.is_empty()).then(|| Ended {
        session: session.to_string(),
        items,
        places: stops.places,
    }))
}

/// What builds tells the coordinator when agent <session> ended with
/// <items> that did not land: the agent's worktrees <places>, and its last
/// message <last>, which its log holds.
fn ended_text(session: &str, items: &[String], places: &[Place], last: Option<&str>) -> String {
    let worked: Vec<String> = places
        .iter()
        .map(|place| format!("{} on branch {}", place.worktree, place.branch))
        .collect();
    let last = match last {
        Some(text) => format!("Its last message:\n\n{text}"),
        None => "Its log has no last message.".to_string(),
    };
    format!(
        "agent {session} ended, and its items did not land, so builds stopped {}. It worked in {}. Take the items again and resume the agent or start another, as `builds help workflow` DISPATCH says. {last}",
        items.join(", "),
        worked.join(" and ")
    )
}

/// Tells the coordinator of <store>'s project that agent <ended> ended
/// with items that did not land, which builds stopped, with the agent's
/// last message. builds recorded the end before, so a failure here says
/// that the end stands.
fn tell_ended(
    places: &Places,
    sessions: &crate::inbox::Sessions,
    store: &Store,
    ended: &Ended,
) -> Result<()> {
    let session = &ended.session;
    let told = (|| {
        let log = places.agents().join(session).join(agent_launch::LOG_FILE);
        let last = crate::agent_stream::last_result(&log)?;
        let text = ended_text(session, &ended.items, &ended.places, last.as_deref());
        let running = crate::claude_sessions::running_sessions(places)?;
        crate::coordinator::tell(
            &*store.open_existing()?,
            &store.project,
            sessions,
            &running,
            &text,
        )
    })()
    .context(|| {
        format!(
            "builds recorded the end of agent {session} and stopped {}, but could not tell the coordinator of project {}",
            ended.items.join(", "),
            store.project
        )
    })?;
    note(match told {
        crate::coordinator::Told::Sent(
            crate::inbox::Sent::Delivered | crate::inbox::Sent::Queued,
        ) => format!(
            "builds told the coordinator of project {} that agent {session} ended without landing",
            store.project
        ),
        crate::coordinator::Told::Sent(crate::inbox::Sent::Gone) => format!(
            "the coordinator of project {} closed its inbox, so builds told nobody that agent {session} ended without landing",
            store.project
        ),
        crate::coordinator::Told::Nobody => format!(
            "no coordinator listens for project {}, so builds told nobody that agent {session} ended without landing",
            store.project
        ),
    });
    Ok(())
}

/// Records <ending> in <store>. A store that an install moved to another
/// schema while this command ran (<install_ran>) is one this program cannot
/// write, so <hand_off> gives the ending to the installed program, which
/// writes it and tells the coordinator. A store of another schema that no
/// install moved fails when opened. Gives the agent when this program
/// stopped its items, for `tell_ended`.
fn record_ending(
    places: &Places,
    store: &Store,
    session: &str,
    ending: &Ending,
    install_ran: impl FnOnce() -> Result<bool>,
    hand_off: impl FnOnce(&Ending) -> Result<()>,
) -> Result<Option<Ended>> {
    let mut ended = None;
    crate::install_gate::write_after_start(
        &store.database(),
        install_ran,
        || {
            ended = write_ending(places, store, session, ending)?;
            Ok(())
        },
        || hand_off(ending),
    )?;
    Ok(ended)
}

/// Records <tokens> as the context of <session>'s agent in <store>. The
/// write takes the path of every write after the command started
/// (`install_gate::write_after_start`).
fn record_context(
    store: &Store,
    session: &str,
    tokens: u64,
    install_ran: impl FnOnce() -> Result<bool>,
    hand_off: impl FnOnce() -> Result<()>,
) -> Result<()> {
    crate::install_gate::write_after_start(
        &store.database(),
        install_ran,
        || write_context(store, session, tokens),
        hand_off,
    )
}

/// Records <tokens> as the context of <session>'s agent in <store>.
fn write_context(store: &Store, session: &str, tokens: u64) -> Result<()> {
    let conn = db::open(&store.database(), db::Make::Never)?;
    agent_record::set_tokens(&conn, session, tokens)
}

/// A write of a running `agent run` or `agent resume` that it hands to the
/// installed builds.
enum Handed<'a> {
    /// The end of a process, with the agent's last turn.
    End(&'a Ending),
    /// The context of a turn.
    Context(u64),
}

/// Runs the installed builds as `builds agent record`, which records
/// <handed> of <session> in the store of <project> under the schema the
/// install moved it to.
fn hand_to_installed(places: &Places, project: &str, session: &str, handed: &Handed) -> Result<()> {
    let mut arguments: Vec<std::ffi::OsString> =
        vec![session.into(), "--project".into(), project.into()];
    let what = match handed {
        Handed::End(end) => {
            arguments.extend([
                "--number".into(),
                end.number.to_string().into(),
                "--at".into(),
                end.at.to_string().into(),
                "--status".into(),
                end.status.to_string().into(),
            ]);
            if let Some(turn) = &end.turn {
                arguments.extend(["--context".into(), turn.context.to_string().into()]);
                if let Some(window) = turn.window {
                    arguments.extend(["--window".into(), window.to_string().into()]);
                }
            }
            format!("the end of agent {session}, or tell its coordinator")
        }
        Handed::Context(tokens) => {
            arguments.extend(["--context".into(), tokens.to_string().into()]);
            format!("the context of agent {session}")
        }
    };
    let using_stores = crate::install_gate::for_connection()?;
    crate::install_gate::hand_to_installed(
        places,
        crate::command::Command::Agent(crate::command::agent::Record),
        &arguments,
        using_stores.as_ref(),
        &what,
    )
}

/// <text>, the value of flag --<name>, as a number.
fn parse_number<T: std::str::FromStr>(name: &str, text: &str) -> Result<T> {
    text.parse()
        .map_err(|_| Fail::Message(format!("--{name} takes a number, not {text:?}")))
}

/// The number that flag --<name> of <args> gives, None when it is absent.
fn number_flag<T: std::str::FromStr>(args: &Args, name: &str) -> Result<Option<T>> {
    args.value(name)?
        .map(|text| parse_number(name, text))
        .transpose()
}

/// `builds agent record`: records what an older builds program handed over
/// because an install moved the store: the end of a process (--number, --at
/// and --status, all or none, with --context and --window for the agent's
/// last turn), which it tells the coordinator of as `drive` does, or the
/// context of a turn alone (--context).
pub fn record(tool: &Tool, args: &Args, cwd: &Path) -> Result<()> {
    let [session] = args.exactly(1)? else {
        unreachable!("exactly one")
    };
    let context = number_flag::<u64>(args, "context")?;
    let window = number_flag::<u64>(args, "window")?;
    let turn = match (context, window) {
        (Some(context), window) => Some(Turn { context, window }),
        (None, None) => None,
        (None, Some(_)) => fail!("--window needs --context: a window belongs to a turn"),
    };
    let process = (
        number_flag::<u32>(args, "number")?,
        number_flag::<i64>(args, "at")?,
        number_flag::<i32>(args, "status")?,
    );
    let store = Store::resolve(&tool.places, args, cwd)?;
    match (process, turn) {
        ((Some(number), Some(at), Some(status)), turn) => {
            let ending = Ending {
                number,
                at,
                status,
                turn,
            };
            match write_ending(&tool.places, &store, session, &ending)? {
                Some(ended) => tell_ended(&tool.places, &tool.sessions(), &store, &ended),
                None => Ok(()),
            }
        }
        (
            (None, None, None),
            Some(Turn {
                context,
                window: None,
            }),
        ) => write_context(&store, session, context),
        ((None, None, None), Some(_)) => {
            fail!("--window goes with the end of a process (--number, --at, --status)")
        }
        ((None, None, None), None) => {
            fail!(
                "builds agent record needs --context or the end of a process (--number, --at, --status)"
            )
        }
        _ => fail!("--number, --at and --status go together: they record the end of one process"),
    }
}

/// An agent as a resume with new items leaves it.
struct Joined {
    work: Work,
    /// The items that run in the agent's worktrees, which each land command
    /// names; none for a planner.
    landing: Vec<u32>,
}

/// The agent of <agents> other than <session> that runs now (<running>) and
/// has <item> in a worktree the item runs in, with that run's place.
fn running_holder<'a>(
    item: &'a crate::lists::Item,
    session: &str,
    agents: &'a [Agent],
    running: &[Running],
) -> Option<(&'a Agent, &'a crate::lists::running::Running)> {
    agents
        .iter()
        .filter(|other| {
            other.session != session
                && other.items.contains(&item.id.0)
                && running_session(running, &other.session).is_some()
        })
        .find_map(|other| {
            let places = other.work.places();
            item.running
                .iter()
                .find(|run| places.iter().any(|place| place.worktree == run.worktree))
                .map(|run| (other, run))
        })
}

/// What <agent> works on once <ids> join it, while the sessions <running>
/// run. A planner takes open items no agent runs. An implementing agent takes
/// items that run, in any worktrees and on any branch, at the tier of its
/// model, unless another of <agents> that runs now has one there. Its places
/// become the ones those items run in, and the earlier items it still has
/// there must run in the same ones.
fn join(
    lists: &Lists,
    agent: &Agent,
    ids: &[Id],
    agents: &[Agent],
    running: &[Running],
) -> Result<Joined> {
    let items = ids
        .iter()
        .map(|id| open_item(lists, *id))
        .collect::<Result<Vec<_>>>()?;
    let unchanged = Joined {
        work: agent.work.clone(),
        landing: Vec::new(),
    };
    if matches!(agent.work, Work::Planner { .. }) {
        for item in &items {
            if let Some(run) = item.running.first() {
                fail!(
                    "{} runs in {}, and a planner takes only items no agent runs",
                    item.id,
                    run.worktree
                );
            }
        }
        return Ok(unchanged);
    }
    // A resume with no item continues the agent's items that still run, in
    // their worktree; an agent with none keeps its folder.
    let items = if items.is_empty() && matches!(agent.work, Work::Implementing { .. }) {
        agent
            .items
            .iter()
            .filter_map(|number| lists.item(Id(*number)))
            .filter(|item| !item.running.is_empty())
            .collect()
    } else {
        items
    };
    for item in &items {
        let Some(run) = item.running.first() else {
            fail!(
                "{} is not running: take it with `builds item take` before an agent resumes on it",
                item.id
            );
        };
        let wanted = run.tier.model(Provider::Claude);
        if agent.model != wanted {
            fail!(
                "{} runs at the {} tier, whose model is {wanted}, and agent {} runs {}, so builds does not resume it on {}: start an agent on {} with `builds agent run`",
                item.id,
                run.tier.word(),
                agent.session,
                agent.model,
                item.id,
                item.id
            );
        }
        if let Some((other, run)) = running_holder(item, &agent.session, agents, running) {
            fail!(
                "agent {} runs now and has {} in {}, so builds does not give {} to agent {}",
                other.session,
                item.id,
                run.worktree,
                item.id,
                agent.session
            );
        }
    }
    let Some(first) = items.first() else {
        return Ok(unchanged);
    };
    let places = run_places(first);
    let brief = agent
        .work
        .brief()
        .expect("an agent that takes items has a brief")
        .to_string();
    let earlier = agent
        .items
        .iter()
        .filter_map(|number| lists.item(Id(*number)))
        .filter(|item| {
            item.running
                .iter()
                .any(|run| places.iter().any(|place| place.worktree == run.worktree))
        });
    let mut landing = Vec::new();
    for item in items.iter().copied().chain(earlier) {
        if run_places(item) != places {
            fail!(
                "{} and {} run in different worktrees; resume an agent on items that run together",
                first.id,
                item.id
            );
        }
        landing.push(item.id.0);
    }
    landing.sort_unstable();
    landing.dedup();
    Ok(Joined {
        work: Work::Implementing { places, brief },
        landing,
    })
}

/// Whether the folder <folder> no longer exists.
fn is_gone(folder: &str) -> Result<bool> {
    Ok(!Path::new(folder)
        .try_exists()
        .context(|| format!("reading the folder {folder}"))?)
}

/// Why builds does not resume agent <session> in <folder>, which no longer
/// exists.
fn gone_refusal(session: &str, folder: &str) -> String {
    format!(
        "agent {session} would resume in {folder}, which no longer exists, because builds removes a worktree once its items land: take the agent's next item into a worktree (`builds item take N --repo R --branch B`) and resume it with --item N, or start a new agent with `builds agent run`"
    )
}

/// `builds agent resume`, printing to <out>.
/// `builds agent resume`.
pub fn resume(tool: &Tool, args: &Args, cwd: &Path, out: &mut dyn Write) -> Result<()> {
    crate::pause::refuse_while_paused(&tool.places, "builds agent resume")?;
    let [session] = args.exactly(1)? else {
        unreachable!("exactly one")
    };
    let ids = args
        .values("item")
        .into_iter()
        .map(Id::parse)
        .collect::<Result<Vec<_>>>()?;
    let message_file = args.value("message-file")?;
    if ids.is_empty() && message_file.is_none() {
        fail!(
            "give the agent something to read: --item N or --message-file F\n{usage}",
            usage = crate::command::Command::Agent(crate::command::agent::Resume).usage_text(),
        );
    }
    let store = Store::resolve(&tool.places, args, cwd)?;
    let lists = store.load()?;
    let agents = {
        let conn = db::open(&store.database(), db::Make::Never)?;
        agent_record::read_all(&conn)?
    };
    let Some(agent) = agents.iter().find(|agent| agent.session == *session) else {
        fail!("project {} records no agent {session}", lists.project);
    };
    if let Some(context) = agent.context.filter(|context| context.past_handoff()) {
        let next = match agent.work {
            Work::Judge => "start a fresh judge with `builds agent run --role judge`".to_string(),
            Work::Implementing { .. } | Work::Planner { .. } => format!(
                "start a fresh agent on its items with `builds agent run`. For an item that still runs, first give it a brief that names the agent's handoff file with `builds item handoff N --brief P`; the agent keeps its scratch files in {}",
                tool.places.agents().join(session).join("scratch").display()
            ),
        };
        fail!(
            "agent {session} has {} of context, past the handoff size of {}, so builds does not resume it: {next}",
            crate::agent_list::thousands(context.tokens),
            crate::agent_list::thousands(agent_record::HANDOFF_TOKENS),
        );
    }
    if agent.work == Work::Judge && !ids.is_empty() {
        fail!("agent {session} is a judge, which takes no item: give it --message-file alone");
    }
    // One resume of the project's judge at a time: the lock is held until the
    // message reached the inbox or the new process is recorded.
    let judge_lock = (agent.work == Work::Judge)
        .then(|| hold_judge_lock(tool, &store))
        .transpose()?;
    let running = crate::claude_sessions::running_sessions(&tool.places)?;
    let joined = join(&lists, agent, &ids, &agents, &running)?;
    let base = match message_file {
        Some(path) => {
            std::fs::read_to_string(path).context(|| format!("reading the message file {path}"))?
        }
        None => String::new(),
    };
    let texts = item_texts(&lists, &ids, tool.now)?;
    let new_items = item_refs(&ids, &texts);
    // builds removes a worktree once its items land, so a worktree the agent
    // worked in may be gone, and the agent can work there no more.
    for place in joined.work.places() {
        if is_gone(&place.worktree)? {
            fail!("{}", gone_refusal(session, &place.worktree));
        }
    }
    let rebase = crate::restart_rebase::resumed_lines(
        joined
            .work
            .places()
            .iter()
            .map(|place| (place.worktree.as_str(), place.branch.as_str())),
    )?;
    let message = crate::agent_prompt::resume_message(
        &lists.project,
        &base,
        &rebase,
        joined.work.places(),
        &joined.landing,
        &new_items,
        agent.tier.trailer(),
    );
    let new_ids: Vec<u32> = ids.iter().map(|id| id.0).collect();
    // Claude Code finds a session by its id from any folder, so a new process
    // runs where the agent's items now run.
    let folder = match joined.work.places().first() {
        Some(place) => &place.worktree,
        None => &agent.folder,
    };
    let live = running_session(&running, session);
    // A running session cannot move to another folder, and a message through
    // its inbox leaves it in the folder it started in, which builds may give
    // to another item.
    if live.is_some() && agent.folder != *folder {
        fail!(
            "agent {session} runs in {}, and its item runs in {folder}: builds cannot move a running session, so stop the agent, then resume it",
            agent.folder
        );
    }
    let socket = live.and_then(|own| own.messaging_socket.as_deref());
    if let Some(socket) = socket {
        let inbox = crate::inbox::Messaging::new(socket, None)?;
        if tool.sessions().send(&inbox, &message)? == crate::inbox::Sent::Delivered {
            let mut conn = db::open(&store.database(), db::Make::Never)?;
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .sql()?;
            agent_record::join(&tx, session, &joined.work, &new_ids, tool.now)?;
            tx.commit().sql()?;
            if let Some(lock) = &judge_lock {
                release_judge_lock(lock)?;
            }
            record_told(tool, args, cwd, &store, session, message_file)?;
            let _ = writeln!(out, "agent {session}: the message reached its inbox");
            return Ok(());
        }
    }
    let name = agent_name(&lists.project, agent.work.role(), &agent.items);
    let arguments = agent_launch::arguments(
        &agent.model,
        &name,
        Session::Resume(session),
        &tool.reviewer.rules_root,
    )?;
    if let Some(other) = agents.iter().find(|other| {
        other.session != *session
            && running_session(&running, &other.session).is_some()
            && other.works_in(folder)
    }) {
        fail!(
            "agent {} runs now in {folder}, so builds does not resume agent {session} there: resume it with --item N for an item that runs in its own worktree",
            other.session
        );
    }
    // The folder of an agent with no running item may be gone too; Claude
    // Code itself resumes a session from any folder. A worktree of the agent's
    // items was checked above.
    if joined.work.places().is_empty() && is_gone(folder)? {
        fail!("{}", gone_refusal(session, folder));
    }
    // The agent's folder goes once its items close and its session ends
    // (agent_prune.rs), so a resume of such an agent makes it again.
    let log = make_folder(tool, session)?.log;
    let command = agent_launch::command(&tool.system, &arguments, Path::new(folder))?;
    let started = agent_launch::start(command, &message, Log::append(&log)?)?;
    let (started, number) = record_process(&store, started, &message, tool.now, |db, process| {
        agent_record::join(db, session, &joined.work, &new_ids, tool.now)?;
        agent_record::set_folder(db, session, folder)?;
        agent_record::add_process(db, session, process)
    })?;
    if let Some(lock) = &judge_lock {
        release_judge_lock(lock)?;
    }
    record_told(tool, args, cwd, &store, session, message_file)?;
    let _ = writeln!(
        out,
        "agent {session}: resumed in {folder}, log {}",
        log.display()
    );
    let _ = out.flush();
    drive(tool, &store, session, number, &agent.model, started, out)
}

/// Marks the matters that the judge's message file <message_file> tells of as
/// told to the judge <session>: a message that a judge starter wrote lists
/// them (`judge_start::matters_of`), and any other message tells of none.
fn record_told(
    tool: &Tool,
    args: &Args,
    cwd: &Path,
    store: &Store,
    session: &str,
    message_file: Option<&str>,
) -> Result<()> {
    let Some(file) = message_file else {
        return Ok(());
    };
    let Some(matters) = crate::review::judge_start::matters_of(Path::new(file))? else {
        return Ok(());
    };
    let stamp = crate::lists::Stamp::resolve(tool.now, args, cwd)?;
    crate::review::judge_told::record(store, &stamp, &matters, session)
}

/// The record in <running> of Claude Code session <session>, None when it
/// does not run.
fn running_session<'a>(running: &'a [Running], session: &str) -> Option<&'a Running> {
    running.iter().find(|running| running.session_id == session)
}

#[cfg(test)]
#[path = "agent_command_tests.rs"]
mod tests;
