//! Which app checkouts of a lane belong to which agent. An agent owns at most
//! one checkout of a lane on each host. The first app build that an agent
//! runs on a host takes a checkout there out of the lane's shared pool
//! (lock.rs), and from then on the agent's builds that run on that host run
//! there, so each of them after the first is an incremental one, and no other
//! build takes that checkout. A build runs on the host with room for it
//! (lock.rs `Room`), so an agent whose builds went to both Macs keeps a
//! checkout with its build output on each.
//!
//! The owner is the agent's live Claude Code session (claude_sessions.rs),
//! named by the session id that Claude Code gives the shells it starts
//! (`ack::SESSION`), together with the side worktree its build runs in. The
//! ownership ends the moment the session ends: a record whose session no
//! longer runs names nobody, so its checkout goes back to the pool, and each
//! write of the file drops the record. A fresh agent that takes over a
//! worktree is a new session and takes a checkout of its own.
//!
//! The records are one file in the repo's folder, `app-<lane>-owners`, with a
//! line for each checkout that an owner has (`owns`) and for each checkout
//! builds took from an owner while its session ran (`lost`), which the
//! owner's next build says and then removes. Every read that decides what a
//! build may take and every write happens under the lane's queue guard
//! (queue.rs `Queue::guard`), as the lane's set of checkouts does.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::checkout::Checkout;
use crate::fail;
use crate::fail::Result;
use crate::lane::Lane;
use crate::places::Places;

/// The agent that owns a lane's checkout: its live Claude Code session, and
/// the side worktree its builds run in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Owner {
    pub worktree: PathBuf,
    /// The id of the Claude Code session that runs the builds.
    pub session: String,
}

impl Owner {
    /// The owner of the builds that run in the current folder: the Claude Code
    /// session whose shell runs them, in the side worktree it is in. None for
    /// a folder that is no side worktree, such as the main checkout, and for
    /// a shell that no Claude Code session started: those builds own nothing.
    pub fn here() -> Result<Option<Owner>> {
        let Some(checkout) = Checkout::at(Path::new("."))? else {
            return Ok(None);
        };
        let session = match std::env::var(crate::ack::SESSION) {
            Ok(session) if !session.is_empty() => session,
            Ok(_) | Err(std::env::VarError::NotPresent) => return Ok(None),
            Err(std::env::VarError::NotUnicode(_)) => {
                fail!("{} is not Unicode", crate::ack::SESSION)
            }
        };
        Ok(checkout.is_side().then_some(Owner {
            worktree: checkout.top,
            session,
        }))
    }

    /// Who runs the builds and where, for a line of output.
    pub fn words(&self) -> String {
        format!(
            "the Claude Code session {} in {}",
            self.session,
            self.worktree.display()
        )
    }
}

/// A checkout an owner has.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Owned {
    pub checkout: String,
    pub owner: Owner,
}

/// What a lane's file of owners says about owners that live.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Owners {
    pub owned: Vec<Owned>,
    /// A checkout builds took from an owner, and why, for the owner's next
    /// build to say.
    lost: Vec<(Owner, String)>,
    /// The owners of the first list's checkouts that builds took from them,
    /// the others of which were only lent to another agent's build.
    took: Vec<Owner>,
    /// A checkout of an owner that was not building, which a build of
    /// another agent runs in, with that build's process.
    lent: Vec<(String, i32)>,
}

impl Owners {
    /// The checkouts <owner> has, at most one on each host.
    pub fn checkouts_of(&self, owner: &Owner) -> Vec<&str> {
        self.owned
            .iter()
            .filter(|owned| owned.owner == *owner)
            .map(|owned| owned.checkout.as_str())
            .collect()
    }

    /// The checkout <owner> has on the host <host>.
    pub fn checkout_on(&self, owner: &Owner, host: &str) -> Option<&str> {
        self.checkouts_of(owner)
            .into_iter()
            .find(|checkout| crate::app_remote::host_of(checkout) == host)
    }

    /// The owner of <checkout>.
    pub fn owner_of(&self, checkout: &str) -> Option<&Owner> {
        self.owned
            .iter()
            .find(|owned| owned.checkout == checkout)
            .map(|owned| &owned.owner)
    }

    /// The process of the build of another agent that runs in <checkout>,
    /// which an agent owns, while the owner is not building.
    pub fn lent_to(&self, checkout: &str) -> Option<i32> {
        self.lent
            .iter()
            .find(|(lent, _)| lent == checkout)
            .map(|(_, pid)| *pid)
    }

    /// Whether <checkout> belongs to an owner, so no other build takes it.
    pub fn reserves(&self, checkout: &str) -> bool {
        self.owner_of(checkout).is_some()
    }
}

/// The file of the owners of <repo>'s <lane> checkouts.
pub(crate) fn file_of(places: &Places, repo: &str, lane: Lane) -> PathBuf {
    places.root.join(repo).join(lane.owners_file_name())
}

/// The lane and checkout of each app checkout that the agent in the side
/// worktree <worktree> owns, in the lanes of the worktree's repo. Empty for a
/// path that is no side worktree.
pub fn checkouts_of_worktree(places: &Places, worktree: &str) -> Result<Vec<(Lane, String)>> {
    let Some((_, repo, _)) = crate::lists::running::side_worktree_split(worktree) else {
        return Ok(Vec::new());
    };
    let mut found = Vec::new();
    for lane in crate::repo_lanes::with_files(places, &repo)? {
        let owners = read(places, &repo, lane)?;
        found.extend(
            owners
                .owned
                .into_iter()
                .filter(|owned| owned.owner.worktree == Path::new(worktree))
                .map(|owned| (lane, owned.checkout)),
        );
    }
    Ok(found)
}

/// The owners of <repo>'s <lane> checkouts that live.
pub fn read(places: &Places, repo: &str, lane: Lane) -> Result<Owners> {
    read_file(&file_of(places, repo, lane), &places.claude_sessions())
}

/// The ids of the Claude Code sessions that run, from the records in <dir>.
fn live_sessions(dir: &Path) -> Result<HashSet<String>> {
    match crate::claude_sessions::running_now(dir) {
        Ok(running) => Ok(running.into_iter().map(|run| run.session_id).collect()),
        Err(why) => fail!("reading the running Claude Code sessions: {why}"),
    }
}

/// `read` for the file <file>, with the running sessions' records in
/// <sessions>.
pub fn read_file(file: &Path, sessions: &Path) -> Result<Owners> {
    let text = match std::fs::read_to_string(file) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Owners::default()),
        Err(error) => fail!("reading {}: {error}", file.display()),
    };
    let mut owners = Owners::default();
    let mut live: Option<HashSet<String>> = None;
    let mut lives = |owner: &Owner| -> Result<bool> {
        if live.is_none() {
            live = Some(live_sessions(sessions)?);
        }
        Ok(live
            .as_ref()
            .is_some_and(|live| live.contains(&owner.session)))
    };
    for line in text.lines().filter(|line| !line.is_empty()) {
        let fields: Vec<&str> = line.splitn(4, '\t').collect();
        let owner = |worktree: &str, session: &str| Owner {
            worktree: worktree.into(),
            session: session.to_string(),
        };
        match fields[..] {
            ["owns", checkout, worktree, session] => {
                let owner = owner(worktree, session);
                if lives(&owner)? {
                    owners.owned.push(Owned {
                        checkout: checkout.to_string(),
                        owner,
                    });
                }
            }
            ["lent", checkout, pid] => {
                let Ok(pid) = pid.parse::<i32>() else {
                    fail!(
                        "{} has a lent line with no process: {line:?}",
                        file.display()
                    );
                };
                if crate::procs::runs(pid) {
                    owners.lent.push((checkout.to_string(), pid));
                }
            }
            ["lost", worktree, session, why] => {
                let owner = owner(worktree, session);
                if lives(&owner)? {
                    owners.lost.push((owner, why.to_string()));
                }
            }
            ["took", worktree, session] => {
                let owner = owner(worktree, session);
                if lives(&owner)? {
                    owners.took.push(owner);
                }
            }
            _ => fail!("{} has a line that is no record: {line:?}", file.display()),
        }
    }
    Ok(owners)
}

fn write(places: &Places, repo: &str, lane: Lane, owners: &Owners) -> Result<()> {
    let file = file_of(places, repo, lane);
    let mut text = String::new();
    for owned in &owners.owned {
        text.push_str(&format!(
            "owns\t{}\t{}\t{}\n",
            owned.checkout,
            owned.owner.worktree.display(),
            owned.owner.session
        ));
    }
    for (checkout, pid) in &owners.lent {
        text.push_str(&format!("lent\t{checkout}\t{pid}\n"));
    }
    for (owner, why) in &owners.lost {
        text.push_str(&format!(
            "lost\t{}\t{}\t{}\n",
            owner.worktree.display(),
            owner.session,
            why.replace(['\n', '\t'], " ")
        ));
    }
    for owner in &owners.took {
        text.push_str(&format!(
            "took\t{}\t{}\n",
            owner.worktree.display(),
            owner.session
        ));
    }
    if text.is_empty() {
        return crate::whole_file::remove_if_present(&file).map(|_| ());
    }
    crate::whole_file::write(&file, text)
}

/// Gives <checkout> to <owner>, which has none in the lane on the checkout's
/// host. The caller holds the lane's queue guard.
pub fn give(places: &Places, repo: &str, lane: Lane, owner: &Owner, checkout: &str) -> Result<()> {
    let mut owners = read(places, repo, lane)?;
    if let Some(has) = owners.checkout_on(owner, crate::app_remote::host_of(checkout)) {
        fail!(
            "{} already has {has} in {repo}'s {} lane on its host",
            owner.worktree.display(),
            lane.word()
        );
    }
    owners.owned.push(Owned {
        checkout: checkout.to_string(),
        owner: owner.clone(),
    });
    owners.lost.retain(|(lost, _)| lost != owner);
    owners.took.retain(|took| took != owner);
    write(places, repo, lane, &owners)
}

/// Takes <checkout> from its owner, for the reason <why>, when it has one:
/// the owner's next build says so. Returns the owner. The caller holds the
/// lane's queue guard.
pub fn take_from_owner(
    places: &Places,
    repo: &str,
    lane: Lane,
    checkout: &str,
    why: &str,
) -> Result<Option<Owner>> {
    let mut owners = read(places, repo, lane)?;
    let Some(at) = owners
        .owned
        .iter()
        .position(|owned| owned.checkout == checkout)
    else {
        // Rewrites the file without the records of owners that ended.
        write(places, repo, lane, &owners)?;
        return Ok(None);
    };
    let owned = owners.owned.remove(at);
    owners.lost.retain(|(lost, _)| *lost != owned.owner);
    owners.took.retain(|took| *took != owned.owner);
    owners.took.push(owned.owner.clone());
    owners.lost.push((
        owned.owner.clone(),
        format!(
            "builds took {checkout} from this agent: {why}; this build takes another checkout of the lane, which it keeps"
        ),
    ));
    write(places, repo, lane, &owners)?;
    Ok(Some(owned.owner))
}

/// Records that the build of <pid>, of an agent that has no checkout it can
/// use, runs in <checkout>, which another agent owns and is not building in.
/// The owner keeps it, and its next build says that another build used it. Does
/// nothing, and says false, when <checkout> has no owner that lives. The
/// caller holds the lane's queue guard.
pub fn lend(places: &Places, repo: &str, lane: Lane, checkout: &str, pid: i32) -> Result<bool> {
    let mut owners = read(places, repo, lane)?;
    let Some(owner) = owners.owner_of(checkout).cloned() else {
        return Ok(false);
    };
    owners.lent.retain(|(lent, _)| lent != checkout);
    owners.lent.push((checkout.to_string(), pid));
    owners.lost.push((
        owner,
        format!(
            "another build used {checkout} while this agent was not building in the lane; this agent still owns it"
        ),
    ));
    write(places, repo, lane, &owners)?;
    Ok(true)
}

/// Whether builds took <owner>'s checkout from it, and a build of <owner> has
/// not yet got another: a running agent that lost its checkout. A lent
/// checkout is no loss. The caller holds the lane's queue guard.
pub fn took_checkout_from(places: &Places, repo: &str, lane: Lane, owner: &Owner) -> Result<bool> {
    Ok(read(places, repo, lane)?.took.contains(owner))
}

/// What builds told <owner> of its checkout and no build has said yet, joined
/// and removed from the file as it is read. The caller holds the lane's queue
/// guard.
pub fn take_notice(
    places: &Places,
    repo: &str,
    lane: Lane,
    owner: &Owner,
) -> Result<Option<String>> {
    let mut owners = read(places, repo, lane)?;
    let told: Vec<String> = owners
        .lost
        .iter()
        .filter(|(lost, _)| lost == owner)
        .map(|(_, why)| why.clone())
        .collect();
    if told.is_empty() {
        return Ok(None);
    }
    owners.lost.retain(|(lost, _)| lost != owner);
    write(places, repo, lane, &owners)?;
    Ok(Some(told.join("; ")))
}

#[cfg(test)]
#[path = "app_owner_tests.rs"]
pub(crate) mod tests;
