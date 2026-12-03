//! The judge of a project's reviews: a standing Codex or Claude Code session
//! that settles the findings of every review of the project's branches, so
//! that each finding is judged by a session that keeps the rules and the
//! earlier settles in its context.
//!
//! ```text
//! builds judge listen --project P [--by WHO]
//! builds review wait LANDING [--project P]
//! builds review dispute FINDING --why TEXT
//! builds review keep FINDING --why TEXT
//! ```
//!
//! `listen` keeps the inbox of the session that runs it (inbox.rs) as the
//! project's judge, in place of any earlier one. Only a main session judges.
//! A dispatched agent works on a branch the judge may need to settle. Only
//! the registered judge and the person give a verdict on a finding
//! (`may_judge`), whether or not the judge's process runs.
//!
//! The project always has a judge, and builds starts it. A judge that `builds
//! agent run --role judge` started is a recorded agent (agent_record.rs): its
//! process ends when it has settled what it was sent, and it stays the judge
//! while it idles. builds sends it a notice through its inbox while its
//! process runs, and otherwise resumes its session with the notice as the
//! message, in a process of its own (`deliver`), one resume at a time for the
//! project (`judge_lock`). When the project has no judge, or its judge is
//! past the handoff size, builds starts one (`start`), which finds every
//! matter that waits when it runs `builds judge listen`.
//!
//! An implementing agent reviews its own branch. When a review leaves
//! findings that nobody has settled, `builds review` tells the judge of them
//! (`tell`). builds records the agent that ran each review run as the agent
//! of the branch it read, and the judge that ran a review never settles its
//! findings. The agent then runs `builds review wait` as a background task,
//! which ends once every finding is settled (`wait`): no inbox reaches a
//! dispatched agent, and a background task's end does. Each settle tells the
//! waits through a folder of the store that a wait watches (`tell_waits`).
//!
//! When someone thinks the judge confirmed a finding wrongly, they dispute it
//! once (`dispute`): builds tells the judge as for a review, and the wait ends
//! once the judge answers, by settling the finding again as dropped or by
//! keeping it (`keep`). A second disagreement goes to the coordinator, who
//! asks the person whether to allow the finding to land. The tables are
//! `judge.sql`; this is the only code that writes them.
//!
//! builds records each matter it told a judge's session of (`judge_told.rs`),
//! and sends the judge every matter it has not told that session of: when the
//! session starts listening, and after each settle, dispute or answer,
//! whichever put the matter there. A matter whose builds process still runs
//! is left to that process, which tells the judge itself; `builds health`
//! sends the others again.

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use rusqlite::{Connection, OptionalExtension, params};

use crate::ack::agent::Caller;
use crate::args::{Args, current_dir};
use crate::db::Sql;
use crate::fail;
use crate::fail::{Context, Fail, Result};
use crate::inbox::{Messaging, Sent, StoredEndpoint};
use crate::lists::Stamp;
use crate::lists::store::Store;
use crate::review::judge_start::{Start, Starter};
use crate::review::judge_told::{self, Matter};
use crate::review::record::{self, Finding};
use crate::review::render;
use crate::tool::Tool;

/// The session that judges a project's reviews.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Judge {
    /// Its session id, which is its main agent's id too.
    pub session: String,
    /// The name it listened under, which its settles carry.
    pub by: String,
    pub inbox: Messaging,
}

impl Judge {
    /// Whether <caller> is this judge: the main agent of its session.
    pub fn is(&self, caller: &Caller) -> bool {
        caller.session == self.session && !caller.is_dispatched()
    }
}

/// The session that last listened as the project's judge, whether or not it
/// still runs.
pub fn registered(db: &Connection) -> Result<Option<Judge>> {
    let row = db
        .query_row(
            "SELECT runtime, address, token, session, by FROM review_judge",
            [],
            |row| {
                Ok((
                    StoredEndpoint::read(row)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                ))
            },
        )
        .optional()
        .sql()?;
    row.map(|(inbox, session, by)| {
        Ok(Judge {
            session,
            by,
            inbox: inbox.restore()?,
        })
    })
    .transpose()
}

/// The Claude Code sessions that run now, from one reading of the processes.
pub fn running_claude(
    sessions: &crate::inbox::Sessions,
) -> Result<Vec<crate::claude_sessions::Running>> {
    crate::claude_sessions::running_now(&sessions.claude)
        .map_err(|why| Fail::Message(format!("reading which Claude Code sessions run: {why}")))
}

/// The project's registered judge, while its Claude Code session is among
/// <running> (`claude_sessions::running_now`) or its Codex thread can be
/// resumed.
pub fn listening(
    db: &Connection,
    sessions: &crate::inbox::Sessions,
    running: &[crate::claude_sessions::Running],
) -> Result<Option<Judge>> {
    let Some(judge) = registered(db)? else {
        return Ok(None);
    };
    let available = match &judge.inbox {
        Messaging::Claude(_) => running
            .iter()
            .any(|session| session.session_id == judge.session),
        Messaging::Codex(thread) => sessions.codex_can_resume(thread)?,
    };
    Ok(available.then_some(judge))
}

/// How builds reaches the project's registered judge now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reach {
    /// The judge's session runs, or its Codex thread resumes: builds sends to
    /// its inbox.
    Inbox(Judge),
    /// The judge is a recorded judge agent whose
    /// process ended: builds resumes its session with the message.
    Idle(Judge),
}

impl Reach {
    pub fn judge(&self) -> &Judge {
        match self {
            Reach::Inbox(judge) | Reach::Idle(judge) => judge,
        }
    }
}

/// What the store and Claude Code's running sessions say of a judge that
/// `builds agent run --role judge` started.
struct Recorded {
    /// Its session runs now.
    runs: bool,
    /// Its context is past the handoff size, so builds starts another judge.
    past_handoff: bool,
}

/// <session>'s record as a judge that `agent run --role judge` started, None
/// when <session> is no such judge. <running> are Claude Code's running
/// sessions.
fn recorded(
    db: &Connection,
    session: &str,
    running: &[crate::claude_sessions::Running],
) -> Result<Option<Recorded>> {
    Ok(crate::agent_record::read(db, session)?
        .filter(|agent| agent.work == crate::agent_record::Work::Judge)
        .map(|agent| Recorded {
            runs: running.iter().any(|run| run.session_id == session),
            past_handoff: agent.context.is_some_and(|context| context.past_handoff()),
        }))
}

/// How builds reaches the registered judge, None when it reaches none: no
/// judge is registered, a judge that a session registered by hand has ended,
/// or a recorded judge is past the handoff size, so that builds starts
/// another (`start`). <running> are Claude Code's running sessions.
pub fn reach(
    db: &Connection,
    sessions: &crate::inbox::Sessions,
    running: &[crate::claude_sessions::Running],
) -> Result<Option<Reach>> {
    let Some(judge) = registered(db)? else {
        return Ok(None);
    };
    Ok(match recorded(db, &judge.session, running)? {
        Some(Recorded {
            past_handoff: true, ..
        }) => None,
        Some(Recorded { runs, .. }) => Some(if runs {
            Reach::Inbox(judge)
        } else {
            Reach::Idle(judge)
        }),
        None => listening(db, sessions, running)?.map(Reach::Inbox),
    })
}

/// Whether a judge that `builds agent run --role judge` started runs now, is
/// not past the handoff size and is not the registered judge: it was started
/// to be the judge, and has not yet run `builds judge listen`.
pub fn is_starting(db: &Connection, running: &[crate::claude_sessions::Running]) -> Result<bool> {
    let registered = registered(db)?.map(|judge| judge.session);
    for agent in crate::agent_record::read_all(db)? {
        if registered.as_deref() == Some(agent.session.as_str()) {
            continue;
        }
        if let Some(Recorded {
            runs: true,
            past_handoff: false,
        }) = recorded(db, &agent.session, running)?
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Records the caller as the agent of the reviewed branch, including a main
/// session that ran a review on its own branch.
pub fn record_branch_agent(db: &Connection, run: i64, caller: &Caller) -> Result<()> {
    db.execute(
        "INSERT INTO review_branch_agent (run_id, session, agent) VALUES (?1, ?2, ?3)",
        params![run, caller.session, caller.id],
    )
    .sql()?;
    Ok(())
}

/// The agent of the branch that review run <run> read, when a session
/// dispatched the agent that ran it.
pub fn branch_agent(db: &Connection, run: i64) -> Result<Option<Caller>> {
    db.query_row(
        "SELECT session, agent FROM review_branch_agent WHERE run_id = ?1",
        [run],
        |row| {
            Ok(Caller {
                session: row.get(0)?,
                id: row.get(1)?,
            })
        },
    )
    .optional()
    .sql()
}

/// Whether <owner>, the agent that ran a review, is the project's <judge>,
/// which would settle its findings. Such a review needs an independent judge.
pub fn would_settle(judge: &Judge, owner: &Caller) -> bool {
    judge.is(owner)
}

/// Whether <finding>'s review belongs to an agent that matches <is>.
pub fn owner_matches(
    db: &Connection,
    finding: &Finding,
    is: impl FnOnce(&Caller) -> bool,
) -> Result<bool> {
    Ok(branch_agent(db, finding.run_id)?.as_ref().is_some_and(is))
}

/// Refuses <caller> a settle of finding <id> that records no verdict, such as
/// the person's words that allow a confirmed finding to land, when <caller>
/// is the agent of the branch that holds the finding: the agent that ran the
/// review run that raised it. The person (no caller) is never refused.
pub fn may_record(db: &Connection, id: i64, caller: Option<&Caller>) -> Result<()> {
    let Some(caller) = caller else {
        return Ok(());
    };
    let finding = record::finding_of(db, id)?;
    if owner_matches(db, &finding, |owner| owner == caller)? {
        fail!(
            "you ran review run {}, which raised finding {id} on your branch, so you never settle it: only the judge settles it",
            finding.run_id
        );
    }
    Ok(())
}

/// Refuses <caller> a verdict on finding <id> (confirmed, dropped, or dropped
/// on a second settle) as `may_record` does, and unless <caller> is the
/// project's registered judge, whether or not the judge's process runs. The
/// person (no caller) is never refused.
pub fn may_judge(db: &Connection, id: i64, caller: Option<&Caller>) -> Result<()> {
    may_record(db, id, caller)?;
    let Some(caller) = caller else {
        return Ok(());
    };
    match registered(db)? {
        Some(judge) if judge.is(caller) => Ok(()),
        Some(judge) => fail!(
            "{} judges this project's reviews, and only the judge settles a finding: leave finding {id} to it",
            judge.by
        ),
        None => fail!(
            "only the judge settles a finding, and this project has none registered: builds starts a judge when a review needs one, so leave finding {id} to it"
        ),
    }
}

/// The findings of a review that nobody has settled, and the review they
/// belong to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToSettle {
    pub project: String,
    pub landing: i64,
    /// The key of the change under review, such as `branch:work`.
    pub key: String,
    /// The worktree that holds the branch, when the review that raised the
    /// findings is the one that tells of them.
    pub worktree: Option<PathBuf>,
    pub findings: Vec<i64>,
}

impl ToSettle {
    pub(super) fn ids(&self) -> String {
        self.findings
            .iter()
            .map(i64::to_string)
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// What an agent tells the session that settles: the findings of a review
/// to settle, or a dispute of a confirmed finding to answer.
pub struct Notice {
    project: String,
    landing: i64,
    /// The message after its opening, given the `--by` that the judge's
    /// commands carry.
    message: Box<dyn Fn(&str) -> String>,
    /// What builds told the settler, as the agent reads it: "to settle
    /// findings 3, 4".
    asked: String,
    /// The matters the notice puts to the judge: each finding to settle, or
    /// each dispute to answer.
    pub matters: Vec<(i64, Matter)>,
    /// What the agent's wait ends on and prints.
    wait_ends: &'static str,
}

impl ToSettle {
    /// The notice of these findings; None when there are none.
    pub fn notice(&self) -> Option<Notice> {
        if self.findings.is_empty() {
            return None;
        }
        let to = self.clone();
        Some(Notice {
            project: self.project.clone(),
            landing: self.landing,
            message: Box::new(move |by| {
                let place = match &to.worktree {
                    Some(worktree) => format!("{} in {}", to.key, worktree.display()),
                    None => to.key.clone(),
                };
                format!(
                    "findings {} of review landing #{} of project {} ({place}) wait for you to settle them. List them with `builds review show {} --project {}`, judge each against the code and its rule, and settle each with `builds review settle N confirmed|dropped --why TEXT --project {} --by {by}`.",
                    to.ids(),
                    to.landing,
                    to.project,
                    to.landing,
                    to.project,
                    to.project,
                )
            }),
            matters: self
                .findings
                .iter()
                .map(|id| (*id, Matter::Settle))
                .collect(),
            asked: format!("to settle findings {}", self.ids()),
            wait_ends: "the review has no finding left to settle, and prints each settle with its reason",
        })
    }
}

/// The notice of the dispute of <finding> of <project>. Fails when nobody
/// disputed it, and when it belongs to no review landing.
pub fn dispute_notice(db: &Connection, project: &str, finding: &Finding) -> Result<Notice> {
    let (id, landing) = (finding.id, landing_of(finding)?);
    let Some(dispute) = dispute_of(db, id)? else {
        fail!("nobody disputed finding {id}");
    };
    let (file, line) = finding.location();
    let (project_owned, rule, file) = (project.to_string(), finding.rule.clone(), file.to_string());
    Ok(Notice {
        project: project.to_string(),
        landing,
        message: Box::new(move |by| {
            let project = &project_owned;
            format!(
                "{} thinks confirmed finding {id} of review landing #{landing} ({rule}, {file}:{line}) is wrong: {}. Answer once: settle it again as dropped with `builds review settle {id} --again --why TEXT --project {project} --by {by}`, or keep it with `builds review keep {id} --why TEXT --project {project} --by {by}`.",
                dispute.by,
                crate::text::one_line(&dispute.why),
            )
        }),
        matters: vec![(id, Matter::Answer)],
        asked: format!("of your dispute of finding {id}"),
        wait_ends: "the dispute has its answer, and prints the answer",
    })
}

/// The lock file that keeps one resume or start of the project's judge at a
/// time, in <store_dir>.
pub fn judge_lock(store_dir: &Path) -> PathBuf {
    store_dir.join("judge.lock")
}

/// What became of a notice builds delivered to the judge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Delivery {
    /// The judge's inbox took it, or was gone.
    Sent(Sent),
    /// builds resumed the idle judge's session with the notice as its message,
    /// in a process of its own, which marks the notice's matters told once it
    /// delivered it (`judge_start::matters_of`).
    Resumed,
    /// Another resume or start of the judge holds the judge lock, so builds
    /// sent nothing: the notice stays untold, and `judge_told::tell_waiting`
    /// sends it once the judge runs.
    Busy,
}

/// Sends <notice> to the judge <reach> names, and returns what became of it.
pub(super) fn tell_judge(
    store: &Store,
    sessions: &crate::inbox::Sessions,
    starter: &Starter,
    reach: &Reach,
    notice: &Notice,
) -> Result<Delivery> {
    let judge = reach.judge();
    let text = notice.text(judge);
    match reach {
        Reach::Inbox(judge) => Ok(Delivery::Sent(sessions.send(&judge.inbox, &text)?)),
        Reach::Idle(judge) => resume(store, sessions, starter, judge, notice, &text),
    }
}

/// Resumes the idle recorded judge <judge> with <text> as its message, in a
/// process of its own, under the judge lock, which that process holds until it
/// has recorded itself. When the judge runs once the lock is held, sends to
/// its inbox instead.
fn resume(
    store: &Store,
    sessions: &crate::inbox::Sessions,
    starter: &Starter,
    judge: &Judge,
    notice: &Notice,
    text: &str,
) -> Result<Delivery> {
    let path = judge_lock(&store.dir);
    let Some(lock) = crate::flock::try_lock_creating(&path, libc::LOCK_EX)? else {
        return Ok(Delivery::Busy);
    };
    let running = running_claude(sessions)?;
    if running.iter().any(|run| run.session_id == judge.session) {
        return Ok(Delivery::Sent(sessions.send(&judge.inbox, text)?));
    }
    let message = starter.message_file(&judge.session, text, &notice.matters)?;
    starter.start(
        Start::Resume {
            project: &store.project,
            session: &judge.session,
            message: &message,
        },
        &lock,
    )?;
    Ok(Delivery::Resumed)
}

/// What `start` did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Started {
    /// builds started a judge session, which finds each matter that waits
    /// when it runs `builds judge listen`.
    Started,
    /// A judge started earlier has not run `builds judge listen` yet, or
    /// another command is starting one now.
    Starting,
}

/// Starts a judge session for the project with `builds agent run --role
/// judge`, in a process of its own, unless one is starting. The check is made
/// under the judge lock, which the process inherits.
pub fn start(
    store: &Store,
    starter: &Starter,
    running: &[crate::claude_sessions::Running],
) -> Result<Started> {
    let Some(lock) = crate::flock::try_lock_creating(&judge_lock(&store.dir), libc::LOCK_EX)?
    else {
        return Ok(Started::Starting);
    };
    if is_starting(&*store.open_existing()?, running)? {
        return Ok(Started::Starting);
    }
    starter.start(
        Start::New {
            project: &store.project,
        },
        &lock,
    )?;
    Ok(Started::Started)
}

/// Sends <notice> to the project's judge, starting one when the project has
/// none, and returns what to tell the agent that sent it: what builds did, and
/// that the agent waits with `builds review wait`.
pub fn tell(
    store: &Store,
    stamp: &Stamp,
    (sessions, starter): (&crate::inbox::Sessions, &Starter),
    running: &[crate::claude_sessions::Running],
    notice: &Notice,
) -> Result<String> {
    let project = &notice.project;
    let db = store.open_existing()?;
    let waits = format!(
        "Run `{}` as a background task: it ends once {}.\n",
        wait_command(project, notice.landing),
        notice.wait_ends
    );
    let asked = &notice.asked;
    let Some(reach) = reach(&db, sessions, running)? else {
        return Ok(match start(store, starter, running)? {
            Started::Started => format!(
                "Project {project} has no judge, so builds started one. It settles {asked} when it runs `builds judge listen`. {waits}"
            ),
            Started::Starting => format!(
                "Project {project} has no judge yet, and builds is starting one. It settles {asked} when it runs `builds judge listen`. {waits}"
            ),
        });
    };
    let judge = reach.judge();
    if has_owner(&db, notice, |owner| would_settle(judge, owner))? {
        return Ok(format!(
            "{} ran the review and cannot settle its findings. Ask an independent session to register as judge. {waits}",
            judge.by
        ));
    }
    Ok(
        match tell_judge(store, sessions, starter, &reach, notice)? {
            delivery @ Delivery::Sent(Sent::Delivered | Sent::Queued) => {
                judge_told::record(store, stamp, &notice.matters, &judge.session)?;
                format!(
                    "builds told the judge of project {project} ({}) {asked}. {}{waits}",
                    judge.by,
                    delivery.notice()
                )
            }
            Delivery::Resumed => format!(
                "builds resumed the idle judge of project {project} ({}) with {asked}. {waits}",
                judge.by
            ),
            Delivery::Busy => format!(
                "builds is resuming the judge of project {project} ({}) for another notice, so it has not told it {asked} yet: builds tells it once it runs. {waits}",
                judge.by
            ),
            Delivery::Sent(Sent::Gone) => format!(
                "The judge of project {project} ({}) runs, but its inbox is gone, so builds told nobody, and only the judge settles: tell the judge to run `builds judge listen --project {project} --by {}` again, which sends it {asked}, then {}",
                judge.by,
                judge.by,
                waits.replacen("Run", "run", 1)
            ),
        },
    )
}

impl Delivery {
    /// What the delivery adds to the line that says the judge was told.
    pub fn notice(self) -> &'static str {
        match self {
            Delivery::Sent(sent) => sent.resume_notice(),
            Delivery::Resumed => "",
            Delivery::Busy => "",
        }
    }
}

fn has_owner(db: &Connection, notice: &Notice, is: impl Fn(&Caller) -> bool) -> Result<bool> {
    for (id, _) in &notice.matters {
        let finding = record::finding_of(db, *id)?;
        if owner_matches(db, &finding, &is)? {
            return Ok(true);
        }
    }
    Ok(false)
}

impl Notice {
    /// The message to <judge>: the opening, then the notice's words.
    fn text(&self, judge: &Judge) -> String {
        format!(
            "You judge project {}: {}",
            self.project,
            (self.message)(&judge.by)
        )
    }
}

/// The command that waits for the settles of review landing <landing> of
/// <project>.
fn wait_command(project: &str, landing: i64) -> String {
    format!("builds review wait {landing} --project {project}")
}

/// A dispute of a confirmed finding: someone thinks the judge settled it
/// wrongly.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dispute {
    pub why: String,
    pub by: String,
    /// When the dispute was made.
    pub at: i64,
    /// The judge's answer that kept the finding confirmed: why, and who.
    pub kept: Option<(String, String)>,
}

/// The dispute of finding <id>, if anyone disputed it.
pub(super) fn dispute_of(db: &Connection, id: i64) -> Result<Option<Dispute>> {
    db.query_row(
        "SELECT d.why, d.by, k.why, k.by, d.at FROM review_dispute d LEFT JOIN review_kept k ON k.finding_id = d.finding_id WHERE d.finding_id = ?1",
        [id],
        |row| {
            let kept: (Option<String>, Option<String>) = (row.get(2)?, row.get(3)?);
            Ok(Dispute {
                why: row.get(0)?,
                by: row.get(1)?,
                at: row.get(4)?,
                kept: kept.0.zip(kept.1),
            })
        },
    )
    .optional()
    .sql()?
    .map(|mut dispute| {
        if dispute.kept.is_some()
            && let Some(correction) = super::kept_correction::latest(db, id)?
        {
            dispute.kept = Some(correction);
        }
        Ok(dispute)
    })
    .transpose()
}

/// The review landing of <finding>. Every review run belongs to a landing,
/// so a finding of a review with none is broken state, and this fails
/// naming the finding.
pub(super) fn landing_of(finding: &Finding) -> Result<i64> {
    match finding.landing_id {
        Some(landing) => Ok(landing),
        None => fail!(
            "finding {} of run {} belongs to no review landing, as no finding of a review can",
            finding.id,
            finding.run_id
        ),
    }
}

/// Whether the dispute of <finding> waits for an answer: the judge neither
/// kept the finding nor settled it again, and no review closed it.
fn waits_for_answer(finding: &Finding, dispute: &Dispute) -> bool {
    finding.is_open() && dispute.kept.is_none()
}

/// Records <stamp>'s dispute of open confirmed finding <id>, with <why>, and
/// returns the finding. A finding has one dispute: builds refuses a second,
/// and a finding that is no open confirmed finding of a review.
pub fn dispute(db: &Connection, id: i64, why: &str, stamp: &Stamp) -> Result<Finding> {
    let finding = record::finding_of(db, id)?;
    if !finding.is_open() {
        fail!(
            "finding {id} is no open confirmed finding of a review, so there is nothing to dispute"
        );
    }
    match dispute_of(db, id)? {
        Some(Dispute { kept: Some(_), .. }) => fail!(
            "the judge answered the dispute of finding {id} and kept it: a second disagreement goes to the coordinator, who asks the person whether to allow the finding to land as it is"
        ),
        Some(_) => fail!(
            "the dispute of finding {id} waits for its answer: run `builds review wait {}` as a background task",
            landing_of(&finding)?
        ),
        None => {}
    }
    db.execute(
        "INSERT INTO review_dispute (finding_id, why, at, by) VALUES (?1, ?2, ?3, ?4)",
        params![id, why, stamp.at, stamp.by],
    )
    .sql()?;
    judge_told::begin(db, &[(id, Matter::Answer)])?;
    Ok(finding)
}

/// Records the answer that keeps disputed finding <id> confirmed, with
/// <why>. Refuses a finding with no dispute that waits for an answer.
pub fn keep(db: &Connection, id: i64, why: &str, stamp: &Stamp) -> Result<()> {
    let finding = record::finding_of(db, id)?;
    let Some(dispute) = dispute_of(db, id)? else {
        fail!("nobody disputed finding {id}, so there is no dispute to answer");
    };
    if dispute.kept.is_some() {
        fail!(
            "you kept finding {id} already: to correct the reason you gave, run `builds review keep {id} --again --why TEXT`"
        );
    }
    if !waits_for_answer(&finding, &dispute) {
        fail!("the dispute of finding {id} needs no answer: it is no open confirmed finding");
    }
    db.execute(
        "INSERT INTO review_kept (finding_id, why, at, by) VALUES (?1, ?2, ?3, ?4)",
        params![id, why, stamp.at, stamp.by],
    )
    .sql()?;
    Ok(())
}

/// Records <stamp>'s correction of the reason for which the judge kept
/// finding <id>, with <why>. The keep stays as recorded, and the correction is
/// the reason builds shows from then on. Refuses a finding the judge has not
/// kept.
pub fn correct_keep(db: &Connection, id: i64, why: &str, stamp: &Stamp) -> Result<()> {
    record::finding_of(db, id)?;
    if dispute_of(db, id)?.is_none_or(|dispute| dispute.kept.is_none()) {
        fail!("you kept no finding {id}, so there is no reason to correct");
    }
    super::kept_correction::record(db, id, why, stamp)
}

/// How long `builds review wait` waits for the settles before it fails.
pub const WAIT_LIMIT: Duration = Duration::from_secs(2 * 60 * 60);

/// The folder in <store_dir> whose changes tell each `builds review wait`
/// that a finding was settled: a settle adds a file there and removes it.
pub(super) fn settles_dir(store_dir: &Path) -> PathBuf {
    store_dir.join("review-settles")
}

/// Tells every `builds review wait` of the store at <store_dir> that a
/// finding was settled, after the settle's write committed: a wait woken
/// before the commit would read the finding unsettled and wait on. Fails
/// when the waits could not be told, since a wait that is not told ends
/// only at its limit; the settle stands, and the error says so.
pub fn tell_waits(store_dir: &Path) -> Result<()> {
    let dir = settles_dir(store_dir);
    if !dir.is_dir() {
        return Ok(());
    }
    let mark = dir.join(std::process::id().to_string());
    match std::fs::write(&mark, "").and_then(|()| std::fs::remove_file(&mark)) {
        Ok(()) => Ok(()),
        Err(error) => fail!(
            "builds recorded the settle, but could not tell the waits in {} of it: {error}. A `builds review wait` of this review ends only at its limit: stop it and run it again",
            dir.display()
        ),
    }
}

/// The matters of <findings>, those of one review landing, that wait on the
/// judge: each finding nobody has settled, and each finding whose dispute
/// waits for an answer, with when the matter began to wait.
pub(super) fn waiting_matters(db: &Connection, findings: Vec<Finding>) -> Result<Vec<Waiting>> {
    let mut found = Vec::new();
    for finding in findings {
        found.extend(waiting_on(db, finding)?);
    }
    Ok(found)
}

/// What <finding> waits on the judge for, or None when it waits for
/// nothing.
pub(super) fn waiting_on(db: &Connection, finding: Finding) -> Result<Option<Waiting>> {
    if finding.is_unsettled() {
        return Ok(Some(Waiting {
            finding,
            wait: Wait::Settle,
        }));
    }
    Ok(match dispute_of(db, finding.id)? {
        Some(dispute) if waits_for_answer(&finding, &dispute) => Some(Waiting {
            finding,
            wait: Wait::Answer {
                disputed_at: dispute.at,
            },
        }),
        _ => None,
    })
}

/// A finding that waits on the judge, and why.
pub(super) struct Waiting {
    pub finding: Finding,
    pub wait: Wait,
}

/// What a finding waits on the judge for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Wait {
    /// A settle of the finding.
    Settle,
    /// The answer to the dispute made at <disputed_at>.
    Answer { disputed_at: i64 },
}

impl Wait {
    /// The matter builds tells the judge of for this wait.
    pub fn matter(self) -> Matter {
        match self {
            Wait::Settle => Matter::Settle,
            Wait::Answer { .. } => Matter::Answer,
        }
    }
}

/// The findings of review landing <landing> that wait on the judge.
fn waiting(db: &Connection, landing: i64) -> Result<Vec<Finding>> {
    Ok(
        waiting_matters(db, record::findings_of_landing(db, landing)?)?
            .into_iter()
            .map(|waiting| waiting.finding)
            .collect(),
    )
}

/// Waits, for at most <limit>, until every finding of review landing
/// <landing> in <store> is settled, and returns how the findings that
/// waited were settled and what is left to do. Fails when the limit ends
/// first.
pub fn wait(store: &Store, landing: i64, limit: Duration) -> Result<String> {
    let dir = settles_dir(&store.dir);
    std::fs::create_dir_all(&dir).context(|| format!("creating {}", dir.display()))?;
    let (told, heard) = mpsc::channel();
    // Started before the first read: a settle after the read is heard.
    let _watch = crate::daemon::vnode::Watch::start(&dir, move || {
        let _ = told.send(());
    })
    .context(|| format!("watching {}", dir.display()))?;
    let ends = Instant::now() + limit;
    let waited: Vec<i64> = {
        let conn = store.open_existing()?;
        record::landing(&conn, landing)?;
        waiting(&conn, landing)?.iter().map(|f| f.id).collect()
    };
    loop {
        {
            let conn = store.open_existing()?;
            let left = waiting(&conn, landing)?;
            if left.is_empty() {
                return settled_words(&conn, landing, &waited);
            }
            let now = Instant::now();
            if now >= ends {
                fail!(
                    "after {} minutes, findings {} of review landing {landing} still wait for a settle or for the answer to a dispute; run `builds review wait {landing}` again to keep waiting",
                    limit.as_secs() / 60,
                    left.iter()
                        .map(|f| f.id.to_string())
                        .collect::<Vec<_>>()
                        .join(", ")
                );
            }
        }
        // Heard a settle, or reached the limit: either way, read again.
        match heard.recv_timeout(ends.saturating_duration_since(Instant::now())) {
            Ok(()) | Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                fail!("the watch of {} stopped", dir.display())
            }
        }
    }
}

/// How each of <waited>, findings of <landing>, was settled, and what is
/// left to do.
fn settled_words(db: &Connection, landing: i64, waited: &[i64]) -> Result<String> {
    let findings = record::findings_of_landing(db, landing)?;
    let mut text = format!(
        "review landing {landing} has no finding left to settle and no dispute left to answer\n"
    );
    for finding in findings.iter().filter(|f| waited.contains(&f.id)) {
        text.push_str(&render::finding_text(finding));
        if let Some(dispute) = dispute_of(db, finding.id)? {
            text.push_str(&render::dispute_text(&dispute));
        }
    }
    let open: Vec<&Finding> = findings.iter().filter(|f| f.is_open()).collect();
    if open.is_empty() {
        text.push_str("No confirmed finding is open.\n");
    } else {
        text.push_str(&format!(
            "{} open: fix each in a new commit, then run builds review in the branch's worktree, which closes each finding the fix removes. When you think one is wrong, dispute it once: builds review dispute <finding> --why TEXT\n",
            match open.len() {
                1 => "1 confirmed finding is".to_string(),
                n => format!("{n} confirmed findings are"),
            }
        ));
        for finding in open.iter().filter(|f| !waited.contains(&f.id)) {
            text.push_str(&render::finding_text(finding));
        }
    }
    Ok(text)
}

/// Keeps <inbox>, the inbox of <caller>'s session, as the project's judge,
/// in place of any earlier one. Refuses an agent that a session dispatched.
pub fn listen(db: &Connection, inbox: &Messaging, caller: &Caller, stamp: &Stamp) -> Result<()> {
    if caller.is_dispatched() {
        fail!(
            "session {} dispatched agent {}, which shares that session's inbox, so builds could not reach the agent: run builds judge listen as the main agent of the judge's own session",
            caller.session,
            caller.id
        );
    }
    let (runtime, address, token) = inbox.stored();
    db.execute(
        "INSERT OR REPLACE INTO review_judge (singleton, runtime, address, token, session, at, by) VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            runtime,
            address,
            token,
            caller.session,
            stamp.at,
            stamp.by
        ],
    )
    .sql()?;
    Ok(())
}

pub fn move_legacy_judge(db: &Connection) -> Result<()> {
    use crate::db::{self, SCHEMA};
    crate::inbox::move_legacy_destination(
        db,
        "review_judge",
        db::statement(SCHEMA, "CREATE TABLE review_judge (", ") STRICT;"),
        "singleton",
        ", session, at, by",
    )?;
    db::remake_table(
        db,
        "review_branch_agent",
        db::statement(SCHEMA, "CREATE TABLE review_branch_agent (", ") STRICT;"),
        |db| {
            db.execute_batch("INSERT INTO review_branch_agent (run_id, session, agent) SELECT run_id, session, agent FROM review_branch_agent_old;").sql()
        },
        &[],
    )
}

/// `builds judge <command>`.
/// `builds judge listen`.
pub fn cmd_listen(tool: &Tool, args: &Args) -> Result<()> {
    let said = listen_command(
        tool,
        args,
        &current_dir()?,
        tool.session.caller()?.as_ref(),
        Messaging::for_session(&tool.session)?.as_ref(),
    )?;
    crate::output::answer(said);
    Ok(())
}

/// `listen --project P`, run in <cwd> by <caller>, whose session's inbox is
/// <inbox>.
pub fn listen_command(
    tool: &Tool,
    args: &Args,
    cwd: &Path,
    caller: Option<&Caller>,
    inbox: Option<&Messaging>,
) -> Result<String> {
    args.exactly(0)?;
    let project = args.require("project")?;
    let Some(caller) = caller else {
        fail!(
            "Run this command from the Codex or Claude Code session that will judge the project."
        );
    };
    let Some(inbox) = inbox else {
        fail!(
            "This session cannot receive notifications. Run the command from a Codex thread or a Claude Code session with cross-session messaging."
        );
    };
    let store = Store::named(&tool.places, project)?;
    let stamp = Stamp::resolve(tool.now, args, cwd)?;
    let sessions = tool.sessions();
    let starter = tool.judge_starter();
    let running = running_claude(&sessions)?;
    store.write(&stamp, "judge listen", |db| {
        listen(db, inbox, caller, &stamp)
    })?;
    let mut said = format!(
        "This session judges project {project}. Builds sends it each review finding to settle.\n"
    );
    for line in judge_told::tell_waiting(&store, &stamp, (&sessions, &starter), &running)? {
        said.push_str(&line);
        said.push('\n');
    }
    Ok(said)
}

/// Forgets the project's judge.
pub fn forget(db: &Connection) -> Result<()> {
    db.execute("DELETE FROM review_judge", []).sql()?;
    Ok(())
}

/// The judge that last listened, when builds should forget it: a judge that a
/// session registered by hand, whose session no longer runs (`last`,
/// `listening`), or a recorded judge that is past the handoff size and idle,
/// which a judge that builds started replaces. A recorded judge under the
/// handoff size stays the judge while it idles.
pub(super) fn ended(
    db: &Connection,
    sessions: &crate::inbox::Sessions,
    running: &[crate::claude_sessions::Running],
) -> Result<Option<Judge>> {
    let Some(judge) = registered(db)? else {
        return Ok(None);
    };
    let ended = match recorded(db, &judge.session, running)? {
        Some(Recorded { runs, past_handoff }) => !runs && past_handoff,
        None => listening(db, sessions, running)?.is_none(),
    };
    Ok(ended.then_some(judge))
}

#[cfg(test)]
pub(crate) use tests::REVIEW_BRANCH_AGENT;

#[cfg(test)]
#[path = "judge_tests.rs"]
pub(crate) mod tests;
