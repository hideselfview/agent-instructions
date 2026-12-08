//! `builds item add | edit | note | wait | take | check-brief | handoff | stop | drop |
//! backlog | start | place | check-landing | landed | show | list | times`: the work queue's
//! commands. Each refuses a step that lacks what it needs, and every write is
//! one `Store::write` made of the owners' operations (`item`, `running`,
//! `landing`, `record`), so it lands whole or not at all. What reads the file
//! system or runs a program (a brief's file, git) runs before the lock.

use std::path::Path;

use rusqlite::Connection;

use crate::args::{Args, current_dir, parse_named, read_input};
use crate::command::item::Item as Subcommand;
use crate::fail;
use crate::fail::Result;
use crate::lists::check::faults;
use crate::lists::derive::{item_state, unmet_waits, waits_for_others};
use crate::lists::draft::{find_brief, require_draft_briefs};
use crate::lists::item::{
    Audience, Ender, Item, ItemDraft, ItemEdit, Level, Note, Priority, RecordWait, Wait, add_item,
    add_note, add_wait, move_to_backlog, open_item, remove_wait, require_open_wait, set_priority,
    start_from_backlog,
};
use crate::lists::item_wait_foreign;
use crate::lists::record::close;
use crate::lists::show::wait_words;
use crate::lists::store::{self, Store};
use crate::lists::{
    How, Id, Kind, Lists, Located, Stamp, dropped, item_show, kept_work, landing, running, tag,
    take, trail,
};
use crate::lists::{item_change, item_event, project};
use crate::output::note;
use crate::tool::Tool;

/// `builds item`, with <ssh> for the commands that set a worktree up.
pub fn cmd_item(
    tool: &Tool,
    ssh: &crate::host::Ssh,
    command: Subcommand,
    args: &Args,
) -> Result<()> {
    let cwd = current_dir()?;
    match command {
        Subcommand::Add => add(tool, args, &cwd),
        Subcommand::Edit => edit(tool, args, &cwd),
        Subcommand::Note => note_item(tool, args, &cwd),
        Subcommand::Changes => changes(tool, args, &cwd),
        Subcommand::Wait => wait(tool, args, &cwd),
        Subcommand::Take => take::take(tool, ssh, args, &cwd),
        Subcommand::CheckBrief => take::check(tool, args, &cwd),
        Subcommand::Handoff => handoff(tool, args, &cwd),
        Subcommand::Stop => stop(tool, args, &cwd),
        Subcommand::Finished => finished(tool, args, &cwd),
        Subcommand::Drop => drop_item(tool, args, &cwd),
        Subcommand::Backlog => backlog(tool, args, &cwd),
        Subcommand::Start => start(tool, args, &cwd),
        Subcommand::Place => place(tool, args, &cwd),
        Subcommand::CheckLanding => landing::check_landing(tool, args),
        Subcommand::Landed => landing::landed(tool, args),
        Subcommand::Show => item_show::show(tool, args, &cwd),
        Subcommand::List => item_show::list(tool, args, &cwd),
        Subcommand::Times => item_show::times(tool, args, &cwd),
    }
}

/// `builds item <words>`, as a test runs it.
#[cfg(test)]
pub fn item_words(tool: &Tool, ssh: &crate::host::Ssh, words: &[String]) -> Result<()> {
    let (crate::command::Command::Item(command), args) = crate::command::parse_line("item", words)?
    else {
        fail!("{words:?} is no item command");
    };
    cmd_item(tool, ssh, command, &args)
}

/// `builds next`.
pub fn cmd_next(tool: &Tool, args: &Args) -> Result<()> {
    item_show::next(tool, args, &current_dir()?)
}

/// A wait as the command line names it: a record, or a condition's text,
/// whose ender `--until` gives when the wait is made.
enum WaitRef {
    Record(Wait),
    Condition(String),
}

impl WaitRef {
    /// Does <wait> have the name this reference gives? A condition is named
    /// by its text alone.
    fn names(&self, wait: &Wait) -> bool {
        match (self, wait) {
            (WaitRef::Record(named), wait) => named == wait,
            (WaitRef::Condition(text), Wait::Condition { text: held, .. }) => text == held,
            (WaitRef::Condition(_), _) => false,
        }
    }
}

/// `item:N`, `item:PROJECT/N`, `question:N` or `condition:TEXT`.
fn parse_ref(text: &str) -> Result<WaitRef> {
    let Some((kind, rest)) = text.split_once(':') else {
        fail!("'{text}' is not a wait: say item:N, item:PROJECT/N, question:N or condition:TEXT");
    };
    Ok(match kind {
        "item" => match rest.split_once('/') {
            Some((project, id)) => WaitRef::Record(Wait::Foreign {
                project: project.to_string(),
                item: Id::parse(id)?,
            }),
            None => WaitRef::Record(Wait::Item(Id::parse(rest)?)),
        },
        "question" => WaitRef::Record(Wait::Question(Id::parse(rest)?)),
        "condition" => WaitRef::Condition(rest.to_string()),
        _ => fail!("'{text}' is not a wait: the kind is item, question or condition"),
    })
}

/// The waits that <refs> name, each condition ended by the next of <untils>
/// (`--until`, one for each condition in the order given).
fn waits_of(refs: &[WaitRef], untils: &[&str]) -> Result<Vec<Wait>> {
    let mut untils = untils.iter();
    let waits = refs
        .iter()
        .map(|wait_ref| match wait_ref {
            WaitRef::Record(wait) => Ok(wait.clone()),
            WaitRef::Condition(text) => match untils.next() {
                Some(word) => Ok(Wait::condition(text.clone(), Ender::parse(word)?)),
                None => fail!(
                    "a wait on a condition says who ends it: add `--until {}` (a wait on the person is a your-step question: `builds question ask --kind your-step ...`, then `--on question:N`)",
                    Ender::NAMES.replace(" or ", "|").replace(", ", "|")
                ),
            },
        })
        .collect::<Result<Vec<_>>>()?;
    if untils.next().is_some() {
        fail!("--until goes with a `condition:TEXT` wait, and each condition takes one");
    }
    Ok(waits)
}

/// The waits that the reference texts <refs> name (see `waits_of`).
pub fn parse_waits(refs: &[&str], untils: &[&str]) -> Result<Vec<Wait>> {
    let refs = refs
        .iter()
        .map(|text| parse_ref(text))
        .collect::<Result<Vec<_>>>()?;
    waits_of(&refs, untils)
}

fn one_id(args: &Args) -> Result<Id> {
    let [id] = args.exactly(1)? else {
        unreachable!("exactly one")
    };
    Id::parse(id)
}

fn add(tool: &Tool, args: &Args, cwd: &Path) -> Result<()> {
    args.exactly(0)?;
    let origin = args.id("origin")?;
    let priority = match (args.choice::<Level>("priority")?, args.value("why")?) {
        (Some(level), Some(why)) => Some(Priority {
            level,
            why: why.to_string(),
        }),
        (None, None) => None,
        (Some(_), None) => fail!(
            "--priority needs --why: say why it goes {}",
            args.require("priority")?
        ),
        (None, Some(_)) => fail!("--why belongs to --priority first|last"),
    };
    let draft = ItemDraft {
        title: args.require("title")?.to_string(),
        area: args.require("area")?.to_string(),
        details: read_input(args.require("details-file")?)?,
        r#for: args.choice("for")?.unwrap_or(Audience::Coordinator),
        waits: parse_waits(&args.values("wait"), &args.values("until"))?,
        brief: args.value("brief")?.map(str::to_string),
        priority,
        tags: tag::parse_tags(args.values("tag"))?,
        backlog: args.value("backlog")?.map(str::to_string),
    };
    let store = Store::resolve(&tool.places, args, cwd)?;
    for wait in &draft.waits {
        item_wait_foreign::require_open(&tool.places.lists, &store.project, wait)?;
    }
    require_draft_briefs(&tool.places, &store.repos()?, std::slice::from_ref(&draft))?;
    let stamp = Stamp::resolve(tool.now, args, cwd)?;
    let (id, state) = store.write(&stamp, &format!("item add {}", draft.title), |db| {
        let id = add_item(db, &draft, origin, &stamp)?;
        let lists = store::read(db)?;
        Ok((id, item_state(&lists, lists.item(id).expect("just added"))))
    })?;
    note(format!(
        "added {id} \"{}\" ({})",
        draft.title,
        state.label()
    ));
    Ok(())
}

/// `item edit N`: changes an open item's fields, and gives any item, open or
/// closed, the origin `--origin` names and the tags `--tag` names, and removes
/// the tags `--untag` names.
fn edit(tool: &Tool, args: &Args, cwd: &Path) -> Result<()> {
    let id = one_id(args)?;
    let origin = args.id("origin")?;
    let edit = ItemEdit {
        title: args.value("title")?.map(str::to_string),
        area: args.value("area")?.map(str::to_string),
        details: args.value("details-file")?.map(read_input).transpose()?,
        brief: args.value("brief")?.map(str::to_string),
        r#for: args.choice("for")?,
    };
    let tags = tag::parse_tags(args.values("tag"))?;
    let untags = tag::parse_tags(args.values("untag"))?;
    let fields = !edit.is_empty();
    if !fields && origin.is_none() && tags.is_empty() && untags.is_empty() {
        fail!(
            "the edit of {id} changes nothing: it names no field, no origin and no tag\n{usage}",
            usage = crate::command::Command::Item(crate::command::item::Edit).usage_text(),
        );
    }
    let store = Store::resolve(&tool.places, args, cwd)?;
    if let Some(brief) = &edit.brief {
        find_brief(&tool.places, &store.repos()?, brief)?;
    }
    let stamp = Stamp::resolve(tool.now, args, cwd)?;
    store.write(&stamp, &format!("item edit {id}"), |db| {
        let lists = store::read(db)?;
        if fields {
            open_item(&lists, id)?;
            edit.apply(db, id, &stamp)?;
        } else if !matches!(
            lists.locate(id),
            Some(Located {
                kind: Kind::Item,
                ..
            })
        ) {
            // The edit gives an open or a closed item its origin and tags; for
            // a record that is no item, open_item refuses the edit and says
            // what the record is.
            open_item(&lists, id)?;
        }
        if let Some(origin) = origin {
            trail::set_origin(db, trail::Entry::Item, id, origin)?;
            if lists.decision(origin).is_some() {
                item_change::record_decision(db, id, origin, &stamp)?;
            }
        }
        tag::remove_tags(db, id, &untags)?;
        tag::add_tags(db, id, &tags)
    })?;
    note(format!("edited {id}"));
    Ok(())
}

/// `item changes N`: prints each change of running item N made since its
/// take that nobody read, whole, and records that the caller read them.
fn changes(tool: &Tool, args: &Args, cwd: &Path) -> Result<()> {
    let id = one_id(args)?;
    let store = Store::resolve(&tool.places, args, cwd)?;
    let stamp = Stamp::resolve(tool.now, args, cwd)?;
    let text = store.write(&stamp, &format!("item changes {id}"), |db| {
        let lists = store::read(db)?;
        let item = open_item(&lists, id)?;
        if item.running.is_empty() {
            fail!("{id} does not run, so no change of it is unread");
        }
        let unread = item.unread_changes();
        let mut text = String::new();
        for change in &unread {
            text.push_str(&item_change::words(&lists, change));
            text.push('\n');
        }
        let ids: Vec<i64> = unread.iter().map(|change| change.id).collect();
        item_change::mark_read(db, &ids, &stamp)?;
        Ok(text)
    })?;
    if text.is_empty() {
        note(format!("{id} has no unread change since its take"));
    } else {
        crate::output::answer(text);
        note(format!("recorded that you read the changes of {id}"));
    }
    Ok(())
}

fn note_item(tool: &Tool, args: &Args, cwd: &Path) -> Result<()> {
    let Some((id, words)) = args.positional().split_first() else {
        fail!(
            "{}",
            crate::command::Command::Item(crate::command::item::Note).usage_text()
        )
    };
    let id = Id::parse(id)?;
    let text = words.join(" ");
    if text.trim().is_empty() {
        fail!("a note needs its text: builds item note {} TEXT", id.0);
    }
    let store = Store::resolve(&tool.places, args, cwd)?;
    let stamp = Stamp::resolve(tool.now, args, cwd)?;
    store.write(&stamp, &format!("item note {id}"), |db| {
        open_item(&store::read(db)?, id)?;
        add_note(
            db,
            id,
            Note {
                at: stamp.at,
                by: stamp.by.clone(),
                text,
            },
        )
    })?;
    note(format!("noted on {id}"));
    Ok(())
}

/// Refuses a change that leaves the state failing its check, naming what
/// fails, instead of the check's own "nothing repairs them" wrapper (the
/// state on disk is untouched: the write has not happened).
fn require_state_holds(db: &Connection, what: &str) -> Result<()> {
    let found = faults(db, &project::name(db)?)?;
    if found.is_empty() {
        return Ok(());
    }
    fail!("{what}: {}", found.join("; "));
}

fn wait(tool: &Tool, args: &Args, cwd: &Path) -> Result<()> {
    let id = one_id(args)?;
    let (verb, reference, on) = match (args.value("on")?, args.value("off")?) {
        (Some(reference), None) => ("wait on", reference, true),
        (None, Some(reference)) => ("stop waiting on", reference, false),
        _ => fail!(
            "give exactly one of --on REF and --off REF (REF is item:N, item:PROJECT/N, question:N or condition:TEXT, and a condition takes --until agent|coordinator|ci)"
        ),
    };
    let untils = args.values("until");
    if !on && !untils.is_empty() {
        fail!("--until goes with --on: a condition is removed by its text");
    }
    let wait_ref = parse_ref(reference)?;
    let new_wait = if on {
        Some(waits_of(std::slice::from_ref(&wait_ref), &untils)?.remove(0))
    } else {
        None
    };
    let wait_ref_is_question = matches!(wait_ref, WaitRef::Record(Wait::Question(_)));
    let blocks_nothing = args.value("blocks-nothing")?.map(str::to_string);
    if let Some(why) = &blocks_nothing {
        if on || !wait_ref_is_question {
            fail!(
                "--blocks-nothing goes with --off question:N: it gives the reason the question stays open once no open item waits on it"
            );
        }
        if why.trim().is_empty() {
            fail!("--blocks-nothing needs its why");
        }
    }
    let store = Store::resolve(&tool.places, args, cwd)?;
    if let Some(new) = &new_wait {
        item_wait_foreign::require_open(&tool.places.lists, &store.project, new)?;
    }
    let stamp = Stamp::resolve(tool.now, args, cwd)?;
    let state = store.write(
        &stamp,
        &format!("item wait {id} {}", if on { "--on" } else { "--off" }),
        |db| {
            let lists = store::read(db)?;
            let lists = &lists;
            let item = open_item(lists, id)?;
            let held = item.waits.iter().find(|held| wait_ref.names(held));
            if let Some(new) = &new_wait {
                if *new == Wait::Item(id) {
                    fail!("{id} cannot wait on itself");
                }
                require_open_wait(db, new)?;
                if held.is_some() {
                    fail!("{id} already waits on {reference}");
                }
                add_wait(db, id, new.clone())?;
            } else {
                let Some(held) = held else {
                    let current: Vec<String> =
                        item.waits.iter().map(|w| wait_words(lists, w)).collect();
                    let current = if current.is_empty() {
                        "nothing".to_string()
                    } else {
                        current.join("; ")
                    };
                    fail!("{id} does not wait on {reference}; it waits on {current}");
                };
                remove_wait(db, id, held)?;
                if let (Wait::Question(asked), Some(why)) = (held, &blocks_nothing) {
                    crate::lists::question::edit(db, *asked, None, None, None, Some(why.clone()))?;
                }
            }
            require_state_holds(db, &format!("{id} cannot {verb} {reference}"))?;
            let lists = store::read(db)?;
            Ok(item_state(&lists, lists.item(id).expect("open")))
        },
    )?;
    note(format!(
        "{id} {} {reference} ({})",
        if on {
            "now waits on"
        } else {
            "no longer waits on"
        },
        state.label()
    ));
    Ok(())
}

fn handoff(tool: &Tool, args: &Args, cwd: &Path) -> Result<()> {
    let id = one_id(args)?;
    let brief = args.require("brief")?.to_string();
    let store = Store::resolve(&tool.places, args, cwd)?;
    find_brief(&tool.places, &store.repos()?, &brief)?;
    let stamp = Stamp::resolve(tool.now, args, cwd)?;
    store.write(&stamp, &format!("item handoff {id}"), |db| {
        open_item(&store::read(db)?, id)?;
        running::handoff(db, id, &brief)?;
        item_event::record(db, id, stamp.at, item_event::Kind::HandedOff, Some(&brief))
    })?;
    note(format!("{id} is handed to the brief {brief}"));
    Ok(())
}

/// `item stop N --why WHY`: ends each agent that works where the item runs
/// (agent_end.rs), then ends the item's run and puts it back in the
/// queue. A worktree where the item ran, that holds work origin/main lacks
/// (commits, files not committed or scratch boards) and where no other item
/// runs, stays the
/// item's: the item keeps the worktree and branch (lists/kept_work.rs). The
/// store's write commits first, and then stop removes the claim of each kept
/// worktree, since no agent works there. A claim that stays (its removal
/// failed) leaves the item kept, and the same stop again, which finds the
/// item keeping the worktrees, removes the claims that are left and does
/// nothing else. The next `item take` of the item runs it there again.
fn stop(tool: &Tool, args: &Args, cwd: &Path) -> Result<()> {
    let id = one_id(args)?;
    let why = args.why()?.to_string();
    let store = Store::resolve(&tool.places, args, cwd)?;
    let stamp = Stamp::resolve(tool.now, args, cwd)?;
    let lists = store.load()?;
    let item = open_item(&lists, id)?;
    if item.running.is_empty() && !item.kept.is_empty() {
        let left = remove_claims(id, &item.kept, true)?;
        if left == 0 {
            note(format!(
                "{id} is stopped and keeps {} already; nothing is left to do",
                kept_work::places_words(item.kept.iter().map(|k| (&k.worktree, &k.branch)))
            ));
        }
        return Ok(());
    }
    let every = store::every_lists(&tool.places)?;
    end_agents_of(tool, &store, &every, item)?;
    let lists = store.load()?;
    let item = open_item(&lists, id)?;
    let keeping = work_to_keep(&every, &store.project, item, &[id], &stamp)?;
    store.write(&stamp, &format!("item stop {id}"), |db| {
        stop_in(db, id, &stamp, &why, &keeping)
    })?;
    let kept = kept_of(&keeping);
    if kept.is_empty() {
        note(format!("stopped {id}; it is back in the queue"));
    } else {
        note(format!(
            "stopped {id}; it is back in the queue and keeps {}{}",
            kept_work::places_words(kept.iter().map(|k| (&k.worktree, &k.branch))),
            scratch_words(&keeping)
        ));
    }
    remove_claims(id, &kept, false)?;
    Ok(())
}

/// Ends each agent that works in a worktree <item> runs in or keeps and no
/// other open item of <every> (each project's lists) runs or is kept in,
/// before the item's stop or drop releases the worktree: an agent left
/// running there would share the folder with the next item that takes it. A
/// worktree another item uses stays with that item's agent. Says each agent
/// it ended.
fn end_agents_of(tool: &Tool, store: &Store, every: &[Lists], item: &Item) -> Result<()> {
    let alone =
        |worktree: &&str| dropped::others_in(every, &store.project, item.id, worktree).is_empty();
    let worktrees: Vec<&str> = item
        .places()
        .into_iter()
        .map(|(worktree, _)| worktree)
        .filter(alone)
        .collect();
    for session in crate::agent_end::end_agents_in(tool, store, &worktrees)? {
        note(format!(
            "ended agent {session}, which worked where {} ran",
            item.id
        ));
    }
    Ok(())
}

/// Ends each agent that works in a worktree of <works>, the work that dropped
/// item <id> of the project <store> holds and a drop that already committed
/// throws away. It runs after the drop's write, which holds every refusal, and
/// before the drop removes the worktree's claim, so a refused drop ends no
/// agent and no folder goes to another item while the agent still works in
/// it. A worktree another open item of <every> (each project's lists) uses
/// stays with that item's agent: a drop that runs again after an earlier run
/// freed a worktree finds it there. When ending fails, the drop's record
/// stays, and the error names the command that finishes it.
pub fn end_agents_of_works(
    tool: &Tool,
    store: &Store,
    every: &[Lists],
    id: Id,
    works: &[dropped::DroppedWork],
) -> Result<()> {
    let worktrees: Vec<&str> = works
        .iter()
        .map(|work| work.worktree.as_str())
        .filter(|worktree| dropped::others_in(every, &store.project, id, worktree).is_empty())
        .collect();
    match crate::agent_end::end_agents_in(tool, store, &worktrees) {
        Ok(ended) => {
            for session in ended {
                note(format!(
                    "ended agent {session}, which worked where {id} ran"
                ));
            }
            Ok(())
        }
        Err(error) => fail!(
            "dropped {id}, but could not end its agent: {}; run `builds item drop {} --why WHY` again to finish",
            error.text(),
            id.0
        ),
    }
}

/// For each of <dropped> (item, recorded work), ends the agents that work in
/// its worktrees and then throws its work away, trying every item even when
/// one fails; the failure names each item whose agents or work stay and the
/// drop that finishes it. An item whose agents did not end keeps its work.
pub fn end_and_discard_each(
    tool: &Tool,
    store: &Store,
    every: &[Lists],
    dropped: &[(Id, Vec<dropped::DroppedWork>)],
) -> Result<()> {
    let failures: Vec<String> = dropped
        .iter()
        .filter_map(|(id, works)| {
            end_agents_of_works(tool, store, every, *id, works)
                .and_then(|()| dropped::discard_all(*id, works))
                .err()
        })
        .map(|error| error.text())
        .collect();
    if !failures.is_empty() {
        fail!("{}", failures.join("\n"));
    }
    Ok(())
}

/// A worktree a stopping item keeps, with the scratch boards in it.
pub struct Keeping {
    pub work: kept_work::KeptWork,
    /// The paths of its scratch boards' files, which no commit holds.
    pub scratch_boards: Vec<String>,
}

/// The worktrees of <keeping>.
pub fn kept_of(keeping: &[Keeping]) -> Vec<kept_work::KeptWork> {
    keeping.iter().map(|keeping| keeping.work.clone()).collect()
}

/// The worktrees open item <item> of project <project> keeps when its run
/// stops at <stamp> together with the items <stopping> of the project: each
/// worktree it runs in, where no item but those runs and that holds work
/// origin/main lacks (commits, files not committed or scratch boards). Reads
/// the worktrees' git state and files, so it runs before the store's write.
pub fn work_to_keep(
    every: &[Lists],
    project: &str,
    item: &Item,
    stopping: &[Id],
    stamp: &Stamp,
) -> Result<Vec<Keeping>> {
    let mut kept = Vec::new();
    for running in &item.running {
        let shared = crate::lists::running::running_in_any(every, &running.worktree)
            .into_iter()
            .any(|(lists, other)| !(lists.project == project && stopping.contains(&other.id)));
        let git = match crate::side_git::read(Path::new(&running.worktree)) {
            Ok(git) => git,
            Err(error) => fail!("reading {}: {error}", running.worktree),
        };
        let scratch_boards = crate::unlanded::scratch_boards(Path::new(&running.worktree))?;
        if !shared && (!git.ahead.is_empty() || git.uncommitted > 0 || !scratch_boards.is_empty()) {
            kept.push(Keeping {
                work: kept_work::KeptWork {
                    worktree: running.worktree.clone(),
                    branch: running.branch.clone(),
                    since: stamp.clone(),
                },
                scratch_boards,
            });
        }
    }
    Ok(kept)
}

/// The store changes of stopping running item <id>, inside a write: its run
/// ends (`running::stop` refuses an item that is closed or does not run), it
/// keeps <keeping> (from `work_to_keep`), and it gets a note with <why> that
/// names each scratch board in a worktree it keeps.
pub fn stop_in(
    db: &Connection,
    id: Id,
    stamp: &Stamp,
    why: &str,
    keeping: &[Keeping],
) -> Result<()> {
    running::stop(db, id, stamp)?;
    if !keeping.is_empty() {
        kept_work::keep(db, id, &kept_of(keeping))?;
    }
    add_note(
        db,
        id,
        Note {
            at: stamp.at,
            by: stamp.by.clone(),
            text: format!("stopped: {why}{}", scratch_words(keeping)),
        },
    )
}

/// What a stop note says of the scratch boards in the worktrees of
/// <keeping>: empty when there are none.
pub fn scratch_words(keeping: &[Keeping]) -> String {
    keeping
        .iter()
        .filter(|keeping| !keeping.scratch_boards.is_empty())
        .map(|keeping| {
            format!(
                "; {} has {}, which no commit holds: {}",
                keeping.work.worktree,
                crate::text::counted(
                    keeping.scratch_boards.len(),
                    "scratch board",
                    "scratch boards"
                ),
                keeping.scratch_boards.join(", ")
            )
        })
        .collect()
}

/// Removes the claim of each worktree <kept> names, which item <id> keeps,
/// and says each it removed. Says how many it removed. When <only_stale>
/// (the item kept the worktrees in an earlier stop), a claim made since the
/// keep is a new agent's and stays. A removal that fails stops here and names
/// the worktree and the command that finishes the job.
pub fn remove_claims(id: Id, kept: &[kept_work::KeptWork], only_stale: bool) -> Result<usize> {
    let mut removed = 0;
    for place in kept {
        let worktree = place.worktree.as_str();
        let checkout = crate::checkout::Checkout::find(worktree)?;
        if only_stale {
            match crate::claim::Claim::read(&checkout.claim_file())? {
                Some(claim) if kept_work::is_stale_claim(place, &claim) => {}
                _ => continue,
            }
        }
        match crate::claim::unclaim(&checkout) {
            Ok(Some(claim)) => {
                removed += 1;
                note(format!("removed the claim on {worktree}: {}", claim.text()));
            }
            Ok(None) => {}
            Err(error) => fail!(
                "{id} keeps {worktree}, whose claim stays: {}; run `builds item stop {} --why WHY` again to remove it",
                error.text(),
                id.0
            ),
        }
    }
    Ok(removed)
}

/// Refuses to <how> (a verb: drop, close) <item> while it keeps a
/// worktree: the worktree holds its commits and files.
fn require_not_kept(item: &Item, how: &str) -> Result<()> {
    if item.kept.is_empty() {
        return Ok(());
    }
    let worktrees: Vec<&str> = item.kept.iter().map(|p| p.worktree.as_str()).collect();
    fail!(
        "{} keeps {}, which holds its commits and files; take it there and land the work before you {how} it",
        item.id,
        worktrees.join(" and ")
    );
}

/// What stands in the way of item <id> leaving the queue without being done:
/// an open item waits on it, or it is the last item an open question blocks.
/// Names each and the command that frees it. Unless <work_goes> (a drop,
/// which throws the item's work away), it also must not run or be kept.
fn require_can_leave(lists: &Lists, id: Id, how: &str, work_goes: bool) -> Result<()> {
    let item = open_item(lists, id)?;
    if !work_goes && !item.running.is_empty() {
        let worktrees: Vec<&str> = item.running.iter().map(|r| r.worktree.as_str()).collect();
        fail!(
            "{id} runs in {}; `builds item stop {} --why WHY` first, then {how} it",
            worktrees.join(" and "),
            id.0
        );
    }
    if !work_goes {
        require_not_kept(item, how)?;
    }
    lists.require_none_waits_on(RecordWait::Item(id), how)?;
    for question in &lists.questions {
        let asked = Wait::Question(question.id);
        let blocked: Vec<Id> = lists.open_items_waiting_on(&asked).map(|i| i.id).collect();
        if blocked == [id] {
            fail!(
                "{id} is the last item question {} \"{}\" blocks; {how} it would leave that question blocking nothing: \
                 answer or drop the question first, or stop {id} waiting on it and give the reason the question stays open \
                 (`builds item wait {} --off question:{} --blocks-nothing WHY`)",
                question.id,
                question.title,
                id.0,
                question.id.0
            );
        }
    }
    Ok(())
}

/// `item finished N --made WHAT`: closes an open item whose work finished
/// with no commits (an audit, research), saying what it made, and removes it
/// from every worktree it runs in. Closing the item frees the items that wait
/// on it, as a landing does.
fn finished(tool: &Tool, args: &Args, cwd: &Path) -> Result<()> {
    let id = one_id(args)?;
    let made = args.require("made")?.to_string();
    let store = Store::resolve(&tool.places, args, cwd)?;
    let stamp = Stamp::resolve(tool.now, args, cwd)?;
    store.write(&stamp, &format!("item finished {id}"), |db| {
        let lists = store::read(db)?;
        if let Some(item) = lists.item(id) {
            require_not_kept(item, "close")?;
        }
        running::end(db, id, running::Ended::Closed, &stamp)?;
        close(db, id, How::Finished(made.clone()), &stamp)
    })?;
    note(format!("closed {id} as finished"));
    Ok(())
}

/// `item drop N --why WHY`: closes the item as dropped. drop refuses an item
/// while another open item of any project runs or is kept in one of its
/// worktrees (`dropped::require_alone`). When the item runs or is kept
/// alone, the drop throws its work away: one store write closes the item
/// and records each worktree's branch, the commits origin/main lacks and the
/// files not committed, and then the drop ends each agent that works in a
/// worktree (agent_end.rs), detaches each worktree at origin/main, discards its changes, deletes the branch and removes its
/// claim (lists/dropped.rs). The record comes first because a rollback
/// can't undo git: when git fails, the drop names the failure and the
/// command to run again, and a drop of an item closed as dropped throws away
/// what is left of its recorded work, since each git step does nothing to
/// work already thrown away.
fn drop_item(tool: &Tool, args: &Args, cwd: &Path) -> Result<()> {
    let id = one_id(args)?;
    let why = args.why()?.to_string();
    let store = Store::resolve(&tool.places, args, cwd)?;
    let stamp = Stamp::resolve(tool.now, args, cwd)?;
    if let Some(crate::lists::Closed {
        record: crate::lists::Record::Item(item),
        how: How::Dropped(_),
        ..
    }) = store.load()?.closed_record(id)
        && !item.dropped.is_empty()
    {
        let every = store::every_lists(&tool.places)?;
        end_agents_of_works(tool, &store, &every, id, &item.dropped)?;
        dropped::discard_all(id, &item.dropped)?;
        note(format!(
            "{id} is closed as dropped already; threw away the rest of the work it held"
        ));
        return Ok(());
    }
    // In a repo two projects hold, an item of either project may run in any
    // of its worktrees, so drop reads the other projects' items too.
    let other_projects = dropped::other_projects(&tool.places, &store.project)?;
    let works = store.write(&stamp, &format!("item drop {id}"), |db| {
        let lists = store::read(db)?;
        require_can_leave(&lists, id, "drop", true)?;
        dropped::drop_open_item(db, &lists, &other_projects, id, &why, &stamp)
    })?;
    let every = store::every_lists(&tool.places)?;
    end_agents_of_works(tool, &store, &every, id, &works)?;
    dropped::discard_all(id, &works)?;
    for work in &works {
        note(dropped::thrown_away_line(work));
    }
    note(format!("dropped {id}"));
    Ok(())
}

fn backlog(tool: &Tool, args: &Args, cwd: &Path) -> Result<()> {
    let ids = args.positional_ids()?;
    let why = args.why()?.to_string();
    let store = Store::resolve(&tool.places, args, cwd)?;
    let stamp = Stamp::resolve(tool.now, args, cwd)?;
    let named: Vec<String> = ids.iter().map(|id| id.0.to_string()).collect();
    let moves: Vec<(Id, String)> = ids.iter().map(|id| (*id, why.clone())).collect();
    store.write(&stamp, &format!("item backlog {}", named.join(" ")), |db| {
        move_to_backlog(db, &moves, &stamp)
    })?;
    for id in &ids {
        note(format!("moved {id} to the backlog"));
    }
    Ok(())
}

fn start(tool: &Tool, args: &Args, cwd: &Path) -> Result<()> {
    let ids = args.positional_ids()?;
    let said = args.require("said")?.to_string();
    let store = Store::resolve(&tool.places, args, cwd)?;
    let stamp = Stamp::resolve(tool.now, args, cwd)?;
    for (id, state) in start_items(&store, &ids, &said, &stamp)? {
        note(format!("started {id} ({})", state.label()));
    }
    Ok(())
}

/// Moves the backlog items <ids> to the queue in one write of <store>, and
/// returns each one's state after.
fn start_items(
    store: &Store,
    ids: &[Id],
    said: &str,
    stamp: &Stamp,
) -> Result<Vec<(Id, crate::lists::derive::ItemState)>> {
    let named: Vec<String> = ids.iter().map(|id| id.0.to_string()).collect();
    store.write(stamp, &format!("item start {}", named.join(" ")), |db| {
        start_from_backlog(db, ids, said, stamp)?;
        let lists = store::read(db)?;
        Ok(ids
            .iter()
            .map(|id| (*id, item_state(&lists, lists.item(*id).expect("open"))))
            .collect())
    })
}

fn place(tool: &Tool, args: &Args, cwd: &Path) -> Result<()> {
    let [id, at] = args.exactly(2)? else {
        unreachable!("exactly two")
    };
    let id = Id::parse(id)?;
    let why = args.why()?;
    let priority = match at.as_str() {
        "none" => None,
        other => Some(Priority {
            level: parse_named("the place", other, "first, last or none")?,
            why: why.to_string(),
        }),
    };
    let store = Store::resolve(&tool.places, args, cwd)?;
    let stamp = Stamp::resolve(tool.now, args, cwd)?;
    store.write(&stamp, &format!("item place {id} {at}"), |db| {
        open_item(&store::read(db)?, id)?;
        set_priority(db, id, priority)
    })?;
    note(format!("placed {id} {at}"));
    Ok(())
}

/// The waits of <item> that keep it from starting, named; empty when none.
pub fn blocking_words(lists: &Lists, item: &Item) -> Vec<String> {
    let mut words: Vec<String> = unmet_waits(lists, item)
        .iter()
        .map(|w| wait_words(lists, w))
        .collect();
    if waits_for_others(lists, item) {
        words.push("every other open item for the same audience (it is last)".to_string());
    }
    words
}

#[cfg(test)]
#[path = "item_command_tests.rs"]
mod tests;
