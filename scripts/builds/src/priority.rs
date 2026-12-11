//! The priority of a build: the person's, then that of a worktree whose
//! running item is placed first in the queue, then every other one.

use crate::fail;
use crate::fail::Result;
use crate::places::Places;

/// Which actions NativeLink runs first (bazel.rs `priority_number`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Priority {
    /// The person's own builds: those with no owner, run from a main checkout,
    /// and those that carry `--person`.
    Person,
    /// The builds of items placed first in the queue (`--priority first`).
    First,
    /// Every other build.
    Normal,
}

impl Priority {
    pub const ALL: [Priority; 3] = [Priority::Person, Priority::First, Priority::Normal];

    pub fn word(self) -> &'static str {
        match self {
            Priority::Person => "person",
            Priority::First => "first",
            Priority::Normal => "normal",
        }
    }
}

/// The priority of a build that runs in <checkout>: the person's for a main
/// checkout, the first for a worktree an item placed first runs in, and the
/// normal one for any other. Fails when the work lists cannot be read, since
/// its actions would otherwise run at the wrong priority without a word.
pub fn priority_of(
    places: &Places,
    checkout: Option<&crate::checkout::Checkout>,
) -> Result<Priority> {
    let Some(checkout) = checkout else {
        return Ok(Priority::Normal);
    };
    if checkout.is_main() {
        return Ok(Priority::Person);
    }
    priority_in(places, &checkout.top.display().to_string())
}

/// The priority of a build of the side worktree <worktree>: the first when an
/// item placed first runs there, else the normal one. Fails when a project's
/// lists cannot be read.
pub fn priority_in(places: &Places, worktree: &str) -> Result<Priority> {
    let loaded = match crate::lists::store::load_all(places) {
        Ok(loaded) => loaded,
        Err(why) => fail!("reading the work lists to give a build its priority: {why}"),
    };
    for project in loaded {
        let lists = match project.lists {
            Ok(lists) => lists,
            Err(why) => fail!(
                "reading project {}'s work lists to give a build its priority: {why}",
                project.project
            ),
        };
        let first = crate::lists::running::running_in(&lists, worktree)
            .iter()
            .any(|item| {
                item.priority
                    .as_ref()
                    .is_some_and(|priority| priority.level == crate::lists::item::Level::First)
            });
        if first {
            return Ok(Priority::First);
        }
    }
    Ok(Priority::Normal)
}
