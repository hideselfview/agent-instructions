//! Which app checkout of a lane belongs to which agent. The first app build
//! that an agent runs in a lane takes a checkout out of the lane's shared
//! pool (lock.rs), and from then on every build of that agent in the lane runs
//! there, so each build after the first is an incremental one, and no other
//! build takes that checkout.
//!
//! The owner is the claimed side worktree the build runs in, since a claim is
//! how builds says who works in a worktree (claim.rs): a handoff to a fresh
//! agent keeps the worktree and its claim, so the fresh agent inherits the
//! checkout, and a landing, a stop or a release removes the claim, which ends
//! the ownership. A record whose claim is gone names nobody, and each write
//! of the file drops it.
//!
//! The records are one file in the repo's folder, `app-<lane>-owners`, with a
//! line for each checkout that an owner has (`owns`) and for each checkout
//! builds took from an owner while its claim lived (`lost`), which the
//! owner's next build says and then removes. Every read that decides what a
//! build may take and every write happens under the lane's queue guard
//! (queue.rs `Queue::guard`), as the lane's set of checkouts does.

use std::path::{Path, PathBuf};

use crate::checkout::Checkout;
use crate::fail;
use crate::fail::{Context, Result};
use crate::lane::Lane;
use crate::places::Places;

/// The agent that owns a lane's checkout: the claimed side worktree its
/// builds run in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Owner {
    pub worktree: PathBuf,
    /// The worktree's claim file, which exists while an agent holds the
    /// worktree.
    pub claim: PathBuf,
}

impl Owner {
    /// The owner of the builds that run in the current folder: its claimed
    /// side worktree. None for a folder with no claim, such as the main
    /// checkout, whose builds own nothing.
    pub fn here() -> Result<Option<Owner>> {
        let Some(checkout) = Checkout::at(Path::new("."))? else {
            return Ok(None);
        };
        let claim = checkout.claim_file();
        let held = checkout.is_side()
            && claim
                .try_exists()
                .context(|| format!("looking for {}", claim.display()))?;
        Ok(held.then_some(Owner {
            worktree: checkout.top,
            claim,
        }))
    }

    /// Whether an agent still holds the worktree.
    pub fn lives(&self) -> Result<bool> {
        self.claim
            .try_exists()
            .context(|| format!("looking for {}", self.claim.display()))
    }

    /// Who holds the worktree and where it is, for a line of output.
    pub fn words(&self) -> Result<String> {
        Ok(match crate::claim::Claim::read(&self.claim)? {
            Some(claim) => format!("{} in {}", claim.who, self.worktree.display()),
            None => self.worktree.display().to_string(),
        })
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
}

impl Owners {
    /// The checkout <owner> has.
    pub fn checkout_of(&self, owner: &Owner) -> Option<&str> {
        self.owned
            .iter()
            .find(|owned| owned.owner == *owner)
            .map(|owned| owned.checkout.as_str())
    }

    /// The owner of <checkout>.
    pub fn owner_of(&self, checkout: &str) -> Option<&Owner> {
        self.owned
            .iter()
            .find(|owned| owned.checkout == checkout)
            .map(|owned| &owned.owner)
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
    read_file(&file_of(places, repo, lane))
}

/// `read` for the file <file>.
pub fn read_file(file: &Path) -> Result<Owners> {
    let text = match std::fs::read_to_string(file) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Owners::default()),
        Err(error) => fail!("reading {}: {error}", file.display()),
    };
    let mut owners = Owners::default();
    for line in text.lines().filter(|line| !line.is_empty()) {
        let fields: Vec<&str> = line.splitn(4, '\t').collect();
        let owner = |worktree: &str, claim: &str| Owner {
            worktree: worktree.into(),
            claim: claim.into(),
        };
        match fields[..] {
            ["owns", checkout, worktree, claim] => {
                let owner = owner(worktree, claim);
                if owner.lives()? {
                    owners.owned.push(Owned {
                        checkout: checkout.to_string(),
                        owner,
                    });
                }
            }
            ["lost", worktree, claim, why] => {
                let owner = owner(worktree, claim);
                if owner.lives()? {
                    owners.lost.push((owner, why.to_string()));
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
            owned.owner.claim.display()
        ));
    }
    for (owner, why) in &owners.lost {
        text.push_str(&format!(
            "lost\t{}\t{}\t{}\n",
            owner.worktree.display(),
            owner.claim.display(),
            why.replace(['\n', '\t'], " ")
        ));
    }
    if text.is_empty() {
        return crate::whole_file::remove_if_present(&file).map(|_| ());
    }
    crate::whole_file::write(&file, text)
}

/// Gives <checkout> to <owner>, which has none in the lane. The caller holds
/// the lane's queue guard.
pub fn give(places: &Places, repo: &str, lane: Lane, owner: &Owner, checkout: &str) -> Result<()> {
    let mut owners = read(places, repo, lane)?;
    if let Some(has) = owners.checkout_of(owner) {
        fail!(
            "{} already has {has} in {repo}'s {} lane",
            owner.worktree.display(),
            lane.word()
        );
    }
    owners.owned.push(Owned {
        checkout: checkout.to_string(),
        owner: owner.clone(),
    });
    owners.lost.retain(|(lost, _)| lost != owner);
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
    owners.lost.push((
        owned.owner.clone(),
        format!(
            "builds took {checkout} from this agent: {why}; this build takes another checkout of the lane, which it keeps"
        ),
    ));
    write(places, repo, lane, &owners)?;
    Ok(Some(owned.owner))
}

/// What builds took from <owner> and told no build yet, removed from the
/// file as it is read. The caller holds the lane's queue guard.
pub fn take_notice(
    places: &Places,
    repo: &str,
    lane: Lane,
    owner: &Owner,
) -> Result<Option<String>> {
    let mut owners = read(places, repo, lane)?;
    let Some(at) = owners.lost.iter().position(|(lost, _)| lost == owner) else {
        return Ok(None);
    };
    let (_, why) = owners.lost.remove(at);
    write(places, repo, lane, &owners)?;
    Ok(Some(why))
}

#[cfg(test)]
#[path = "app_owner_tests.rs"]
pub(crate) mod tests;
