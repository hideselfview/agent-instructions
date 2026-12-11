//! No build runs only to measure: `builds bazel` refuses what reruns cached
//! work or skips the cache. That is `clean` and `expunge`, the flags of
//! `refused_flag`, and an agent's build, test or run of a commit other than
//! the checkout's own, which is a detached HEAD: an agent checks out a base
//! or another commit to compare by detaching HEAD.

use std::path::Path;

use crate::ack::agent::{Caller, Session};
use crate::bazel::Verb;
use crate::checkout::Checkout;
use crate::command::Command;
use crate::fail;
use crate::fail::Result;

/// The rule, in the words of the instructions every agent reads
/// (instructions-agent.md).
const RULE: &str = "Never run a build or test only to measure it. Measure from NativeLink's action logs and from the builds the work runs anyway.";

/// The refusal of <what>, which states the rule.
pub fn refusal(what: &str) -> String {
    format!("builds bazel refuses {what}. {RULE}")
}

/// Fails when a word of <args> before a `--` is a flag that reruns cached work
/// or skips the cache. The words after a `--` are targets, or the program's
/// arguments of a run, which Bazel reads no flag from.
pub fn require_cached(args: &[String]) -> Result<()> {
    match args
        .iter()
        .take_while(|word| *word != "--")
        .find(|word| refused_flag(word))
    {
        Some(word) => fail!("{}", refusal(word)),
        None => Ok(()),
    }
}

/// Does <word> rerun cached work or skip the cache, in any spelling Bazel
/// takes: `--noX`, `--X=` and a false value, or `-t-` for
/// `--nocache_test_results`?
fn refused_flag(word: &str) -> bool {
    let (name, value) = match word.split_once('=') {
        Some((name, value)) => (name, Some(value.to_ascii_lowercase())),
        None => (word, None),
    };
    let off = value.is_some_and(|value| ["false", "f", "no", "n", "0"].contains(&value.as_str()));
    match name {
        "--noremote_accept_cached"
        | "--noremote_upload_local_results"
        | "--nocache_test_results"
        | "-t-"
        | "--runs_per_test"
        | "--nocache" => true,
        "--remote_accept_cached"
        | "--remote_upload_local_results"
        | "--cache_test_results"
        | "-t" => off,
        _ => false,
    }
}

/// Fails when an agent's `builds bazel` of <words> would build, test or run a
/// detached HEAD. A rebase, cherry-pick or revert in progress passes, and so
/// does a command that another builds command started (<nested>, as in
/// claimed_branch.rs). It runs before the claimed-branch check, which would
/// refuse a claimed worktree's detached HEAD without stating the rule.
pub fn gate(command: Command, nested: bool, words: &[String], session: &Session) -> Result<()> {
    if command != Command::Bazel || nested {
        return Ok(());
    }
    // A word that names no verb builds nothing: `cmd_bazel` refuses it.
    match words.first().map(|word| Verb::of(word)) {
        Some(Ok(verb)) if verb.executes() => {
            require_own_commit(&crate::args::current_dir()?, || session.caller())
        }
        _ => Ok(()),
    }
}

/// Fails when <dir> is in a checkout with a detached HEAD and an agent runs
/// the command. <caller> reads that agent, and runs only on a detached HEAD.
fn require_own_commit(dir: &Path, caller: impl FnOnce() -> Result<Option<Caller>>) -> Result<()> {
    let Some(checkout) = Checkout::at_keeping_env(dir)? else {
        return Ok(());
    };
    if checkout.detaching_operation().is_some() || checkout.branch()?.is_some() {
        return Ok(());
    }
    if caller()?.is_none() {
        return Ok(());
    }
    fail!(
        "{}",
        refusal(&format!(
            "to build the detached HEAD of {}, a commit other than the checkout's own: switch back to your branch",
            checkout.top.display()
        ))
    )
}

#[cfg(test)]
#[path = "measuring_tests.rs"]
mod tests;
