//! Removing the worktrees on the hosts that no checkout's jobs use. A job runs
//! in the worktree on its host that belongs to the checkout it comes from
//! (`remote::pinned_name`): `~/dev/<repo>-worktrees/remote-<the checkout's
//! folder name>`, or `remote-<name>.<n>` while another job holds that one.
//! Once the checkout is gone from this Mac (a retired side worktree), or the
//! worktree has a name from before builds named them after checkouts (the
//! numbered remote-1, remote-2 and on), no job uses it again, and it keeps its
//! build folders on the host. A worktree holds no work of its own, only the
//! warm build for its checkout's next job, so one whose last job ended more
//! than `BUILDS_UNUSED_DAYS` ago keeps nothing worth its disk either: the
//! job's release sets the worktree folder's modified time as the job ends
//! (`remote::release_script`). `builds prune` asks each host for its job
//! worktrees and removes each one that belongs to no checkout of this Mac's
//! clone of its repo or that no job used for those days, with its build root
//! on the host, as it removes a free side worktree.
//!
//! A job claims its worktree with the folder `<worktree>.job` (job_claim.rs).
//! prune keeps a claimed worktree while the `builds` process on this Mac that
//! made the claim runs, and removes the worktree of a claim whose process is
//! gone. prune takes the claim itself while it removes the worktree, so no
//! job starts there.

use crate::checkout::{file_name, worktrees_of};
use crate::fail::Result;
use crate::host::{self, Host, Ssh, clone_path, sh_quote};
use crate::job_claim::{Holder, Holders, RELEASE_GONE};
use crate::output::note;
use crate::places::Places;
use crate::prune::Run;
use crate::remote::{JOB_WORKTREE_PREFIX, Transport, root_script};

/// Who holds a job worktree's claim.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Claim {
    /// No job claims it.
    Free,
    /// The job with this id claims it.
    Job(String),
    /// A claim folder holds no id: a job is claiming it now.
    Starting,
}

/// A job worktree on a host, as `list_script` printed it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct HostWorktree {
    repo: String,
    name: String,
    claim: Claim,
    /// When its last job ended, in seconds since 1970: the worktree folder's
    /// modified time. None when the host could not read it.
    ended: Option<i64>,
}

/// The age past which prune removes a free job worktree: <days> days before
/// <now>, in seconds since 1970 (`BUILDS_UNUSED_DAYS`).
#[derive(Clone, Copy, Debug)]
pub struct Idle {
    pub now: i64,
    pub days: u64,
}

impl Idle {
    /// The whole days since <ended> when they are more than the idle days.
    fn days_past(self, ended: i64) -> Option<i64> {
        let ago = self.now - ended;
        (ago > self.days as i64 * 86400).then_some(ago / 86400)
    }
}

/// Runs on a host to print one `worktree <repo> <name> <claim> <ended>` line
/// for each job worktree there, where <claim> is `-` for none, `?` for a
/// claim folder with no id yet, and the job's id otherwise, and <ended> is the
/// worktree folder's modified time in seconds since 1970, or `-` when `stat`
/// cannot read it. GNU stat (Linux) takes `-c %Y`, and BSD stat (macOS)
/// takes `-f %m` and refuses `-c`; GNU stat reads `-f` as its file-system
/// flag, so `-c` goes first.
const LIST_SCRIPT: &str = r#"for wts in "$HOME"/dev/*-worktrees; do
  [ -d "$wts" ] || continue
  repo=$(basename "$wts" -worktrees)
  for wt in "$wts"/remote-*; do
    [ -e "$wt/.git" ] || continue
    claim=-
    if [ -d "$wt.job" ]; then
      claim=$(cat "$wt.job/id" 2>/dev/null | tr -d ' \n')
      [ -n "$claim" ] || claim='?'
    fi
    ended=$(stat -c %Y "$wt" 2>/dev/null || stat -f %m "$wt" 2>/dev/null) || ended=-
    echo "worktree $repo $(basename "$wt") $claim $ended"
  done
done"#;

/// Reads what `LIST_SCRIPT` printed, skipping lines that are no worktree
/// line; fails with the first worktree line it cannot read.
fn parse_list(text: &str) -> std::result::Result<Vec<HostWorktree>, String> {
    let mut listed = Vec::new();
    for line in text.lines() {
        let Some(rest) = line.strip_prefix("worktree ") else {
            continue;
        };
        let words: Vec<&str> = rest.split(' ').collect();
        let [repo, name, claim, ended] = words[..] else {
            return Err(format!("{line:?} has no repo, name, claim and time"));
        };
        let ended = match ended {
            "-" => None,
            seconds => match seconds.parse() {
                Ok(seconds) => Some(seconds),
                Err(_) => return Err(format!("{line:?} gives no time in seconds")),
            },
        };
        listed.push(HostWorktree {
            repo: repo.to_string(),
            name: name.to_string(),
            claim: match claim {
                "-" => Claim::Free,
                "?" => Claim::Starting,
                id => Claim::Job(id.to_string()),
            },
            ended,
        });
    }
    Ok(listed)
}

/// Does the job worktree <name> belong to one of <checkouts> (the folder
/// names of the checkouts of its repo on this Mac): is it
/// `remote-<checkout>` or `remote-<checkout>.<n>`?
fn belongs(name: &str, checkouts: &[String]) -> bool {
    let Some(rest) = name.strip_prefix(JOB_WORKTREE_PREFIX) else {
        return false;
    };
    checkouts.iter().any(|checkout| {
        rest == checkout
            || rest
                .strip_prefix(checkout.as_str())
                .and_then(|after| after.strip_prefix('.'))
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    })
}

/// What prune does with a job worktree.
#[derive(Debug, PartialEq, Eq)]
enum Judged {
    /// A checkout here used it within the idle days, or a job claims it.
    Used,
    /// No job uses it again, for this reason, and prune removes it.
    Unused(String),
    /// prune keeps it, for this reason, which it says: its claim names a job
    /// whose pid builds cannot read, or the host could not read when its
    /// last job ended.
    Kept(String),
}

/// What prune does with <worktree>: it removes the worktree when it belongs
/// to no checkout among <checkouts>, or its last job ended longer ago than
/// <idle> allows, and no running job claims it, by <holder>, which says
/// whether the process that made a claim runs.
fn judge(
    worktree: &HostWorktree,
    checkouts: &[String],
    idle: Idle,
    holder: impl Fn(&str) -> Option<Holder>,
) -> Judged {
    let why = if belongs(&worktree.name, checkouts) {
        let Some(ended) = worktree.ended else {
            return Judged::Kept(
                "the host could not read its modified time, which says when its last job ended"
                    .to_string(),
            );
        };
        match idle.days_past(ended) {
            Some(days) => format!("no job has used it for {days} days"),
            None => return Judged::Used,
        }
    } else {
        let checkout = worktree
            .name
            .strip_prefix(JOB_WORKTREE_PREFIX)
            .unwrap_or(&worktree.name);
        format!("no checkout of {} here is named {checkout}", worktree.repo)
    };
    match &worktree.claim {
        Claim::Free => Judged::Unused(why),
        Claim::Starting => Judged::Used,
        Claim::Job(id) => match holder(id) {
            Some(Holder::Runs) => Judged::Used,
            Some(Holder::Gone) => Judged::Unused(format!(
                "{why}, and the process of job {id}, which claimed it, is gone"
            )),
            None => Judged::Kept(format!(
                "{why}, but the job id {id:?} in its claim names no pid builds can check"
            )),
        },
    }
}

/// Removes <worktree> on the host and its build root there: takes its claim
/// as a job does, after removing the claim of the gone job <worktree> names,
/// so the removal fails when a job claimed it since the listing.
fn remove_script(host: &Host, worktree: &HostWorktree) -> String {
    let stale = match &worktree.claim {
        Claim::Job(id) => format!("release_gone \"$wt.job\" {}\n", sh_quote(id)),
        Claim::Free | Claim::Starting => String::new(),
    };
    format!(
        r#"{root}{RELEASE_GONE}wt="$HOME/dev/"{repo}-worktrees/{name}
{stale}if ! mkdir "$wt.job" 2>/dev/null; then echo "a job claimed $wt" >&2; exit 94; fi
git -C "$HOME/"{clone} worktree remove --force "$wt" && rm -rf "$BUILDS_ROOT"/{repo}/{name}
status=$?
rm -rf "$wt.job"
exit $status"#,
        root = root_script(host),
        repo = sh_quote(&worktree.repo),
        name = sh_quote(&worktree.name),
        clone = sh_quote(&clone_path(&worktree.repo)),
    )
}

/// The folder names of the checkouts of <repo> on this Mac, the worktrees of
/// its clone `~/dev/<repo>`, or None when this Mac has no such clone.
fn checkouts_here(places: &Places, repo: &str) -> Result<Option<Vec<String>>> {
    let clone = places.home.join(clone_path(repo));
    if !clone.join(".git").exists() {
        return Ok(None);
    }
    Ok(Some(
        worktrees_of(&clone)?
            .iter()
            .map(|path| file_name(path))
            .collect(),
    ))
}

/// Removes the job worktrees on every recorded host that no checkout's jobs
/// use or that are idle past <idle> (or with <run> dry, says which it would
/// remove). When a host does not answer or a removal fails there, prune notes
/// it and moves on to the next one.
pub fn prune(places: &Places, ssh: &Ssh, run: Run, idle: Idle) -> Result<()> {
    let holders = Holders::read()?;
    for host in host::read_remote(places)? {
        prune_host(places, ssh, &host, (&holders, idle), run)?;
    }
    Ok(())
}

fn prune_host(
    places: &Places,
    ssh: &Ssh,
    host: &Host,
    (holders, idle): (&Holders, Idle),
    run: Run,
) -> Result<()> {
    let transport = Transport { places, ssh, host };
    let listed = match transport.ask(LIST_SCRIPT, "listing the job worktrees")? {
        Ok(listed) => match parse_list(&listed) {
            Ok(listed) => listed,
            Err(said) => {
                note(format!(
                    "kept host {}'s job worktrees: its listing has a line builds cannot read: {said}",
                    host.name
                ));
                return Ok(());
            }
        },
        Err(said) => {
            note(format!("kept host {}'s job worktrees: {said}", host.name));
            return Ok(());
        }
    };
    let mut checkouts = std::collections::BTreeMap::new();
    for worktree in listed {
        let repo = &worktree.repo;
        if !checkouts.contains_key(repo) {
            checkouts.insert(repo.clone(), checkouts_here(places, repo)?);
        }
        let shown = format!(
            "host {}'s worktree ~/dev/{repo}-worktrees/{}",
            host.name, worktree.name
        );
        let Some(here) = &checkouts[repo] else {
            note(format!(
                "kept {shown}: this Mac has no clone of {repo} at ~/{} to tell which checkouts it has",
                clone_path(repo)
            ));
            continue;
        };
        let why = match judge(&worktree, here, idle, |id| holders.holder(id)) {
            Judged::Used => continue,
            Judged::Unused(why) => why,
            Judged::Kept(said) => {
                note(format!("kept {shown}: {said}"));
                continue;
            }
        };
        if run.dry() {
            note(format!("would remove {shown} and its build root ({why})"));
            continue;
        }
        match transport.ask(&remove_script(host, &worktree), "removing a job worktree")? {
            Ok(_) => note(format!("removed {shown} and its build root ({why})")),
            Err(said) => note(format!("kept {shown}: {said}")),
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "remote_worktrees_tests.rs"]
mod tests;
