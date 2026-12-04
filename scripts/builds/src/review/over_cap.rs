//! The branches whose review would give a reviewer more diff than the
//! review's limit (`run::MAX_READ_BYTES`): what `builds review` records of
//! each and what `builds land` reads. Such a review starts no reviewer and
//! asks the person on the decision stack, with the files that made it too
//! large; the person's answer has the branch reviewed whole, and a question
//! closed any other way leaves it unreviewed and unlanded.

use rusqlite::{Connection, OptionalExtension, params};

use crate::db::Sql;
use crate::fail;
use crate::fail::Result;
use crate::lists::question::{self, Effect, NewQuestion, QuestionKind};
use crate::lists::record::{self as lists_record, How, Kind};
use crate::lists::{Id, Stamp};
use crate::review::marked_mechanical::Branch;
use crate::review::record::Change;
use crate::review::run::{MAX_READ_BYTES, TooLarge};

/// Where a branch over the limit stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Standing {
    /// The person has not answered question <Id> yet.
    Asked(Id),
    /// The person answered question <Id>: the branch is reviewed whole.
    Approved(Id),
    /// Question <Id> was closed without the person's answer: the branch is
    /// not reviewed and does not land.
    Declined(Id),
}

/// What the store says of <branch> over the limit, if it recorded it. A
/// question about the branch asked since its last review landing ended holds
/// for the branch while it is open or answered: a fix, an added commit or a
/// rebase changes the net change's patch id, and the branch keeps the
/// question (`for_branch`). A question closed without an answer holds only
/// for the net change it asked about, so a changed branch asks again.
pub fn standing(db: &Connection, branch: Branch) -> Result<Option<Standing>> {
    let exact: Option<Id> = db
        .query_row(
            "SELECT question_id FROM review_over_cap WHERE repo = ?1 AND key = ?2 AND patch_id = ?3",
            params![branch.change.repo, branch.change.key, branch.patch_id],
            |row| row.get(0),
        )
        .optional()
        .sql()?;
    if let Some(id) = exact {
        return question_standing(db, id).map(Some);
    }
    for_branch(db, branch.change)
}

/// The latest question about <change> asked after the last of the change's
/// review landings ended that is open or answered. A later landing of the
/// same branch name is new work, which asks again.
fn for_branch(db: &Connection, change: Change) -> Result<Option<Standing>> {
    let mut statement = db
        .prepare(
            "SELECT question_id FROM review_over_cap WHERE repo = ?1 AND key = ?2
               AND at > COALESCE((SELECT MAX(COALESCE(landed_at, abandoned_at)) FROM review_landing WHERE repo = ?1 AND key = ?2), -1)
             ORDER BY at DESC, id DESC",
        )
        .sql()?;
    let asked: Vec<Id> = statement
        .query_map(params![change.repo, change.key], |row| row.get(0))
        .sql()?
        .collect::<std::result::Result<_, _>>()
        .sql()?;
    for id in asked {
        match question_standing(db, id)? {
            Standing::Declined(_) => {}
            standing => return Ok(Some(standing)),
        }
    }
    Ok(None)
}

/// Where the branch stands by the state of its question <id>; fails when the
/// store holds no question under that id.
fn question_standing(db: &Connection, id: Id) -> Result<Standing> {
    Ok(match lists_record::standing(db, id)? {
        Some((Kind::Question, None)) => Standing::Asked(id),
        Some((Kind::Question, Some(How::Answered(_)))) => Standing::Approved(id),
        Some((Kind::Question, Some(_))) => Standing::Declined(id),
        other => fail!("review_over_cap names {id} as a question, and the store has {other:?}"),
    })
}

/// Records <branch>, whose review <too_large> describes, and asks the person
/// whether to review it whole. Returns the question.
pub fn record_asked(
    db: &Connection,
    branch: Branch,
    too_large: &TooLarge,
    stamp: &Stamp,
) -> Result<Id> {
    let change = branch.change;
    let files: Vec<String> = too_large
        .files()
        .iter()
        .map(|(path, size)| format!("{path} ({size} bytes)"))
        .collect();
    let id = question::ask(
        db,
        NewQuestion {
            title: format!(
                "Review branch {} of {} with {}, which make its review too large?",
                change.key,
                change.repo,
                files.join(", ")
            ),
            details: format!(
                "builds review started no reviewer of branch {} in repo {}: a reviewer would read more than the limit of {MAX_READ_BYTES} bytes of diff.\n{}A diff that large often holds files no code review should read, such as generated or translated text. Answer this question to have the branch reviewed with these files, one reviewer for each group that covers them. Drop it to leave the branch unreviewed: builds land then takes none of its commits.",
                change.key,
                change.repo,
                too_large.text()
            ),
            kind: QuestionKind::Question,
            effect: Effect::SlowsAgents,
            blocks_nothing: Some(format!(
                "builds land waits on it for branch {} of repo {}",
                change.key, change.repo
            )),
            first: None,
            plan: None,
            origin: None,
        },
        stamp,
    )?;
    db.execute(
        "INSERT INTO review_over_cap (repo, key, patch_id, at, question_id) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            branch.change.repo,
            branch.change.key,
            branch.patch_id,
            stamp.at,
            id
        ],
    )
    .sql()?;
    Ok(id)
}

/// What `builds review` and `builds land` say of branch <key> over the limit
/// while it waits on the person, or after they closed the question.
pub fn waiting_text(key: &str, standing: Standing) -> String {
    match standing {
        Standing::Asked(id) => format!(
            "{key} is too large to review: a reviewer would read more than {MAX_READ_BYTES} bytes of diff, so no reviewer started. Question {id} asks the person whether to review it, and builds land takes none of its commits until they answer. Stop work on the branch: no agent raises the limit, splits the diff or works around it.\n"
        ),
        Standing::Declined(id) => format!(
            "{key} is too large to review: a reviewer would read more than {MAX_READ_BYTES} bytes of diff. Question {id} was closed without the person's answer, so builds starts no reviewer of it and builds land takes none of its commits.\n"
        ),
        Standing::Approved(id) => format!(
            "{key} is over the review's limit of {MAX_READ_BYTES} bytes of diff a reviewer reads, and the person answered question {id}, so its reviewers read the diff whole.\n"
        ),
    }
}
