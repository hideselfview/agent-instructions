//! The shots the harnesses declare at a commit: `builds shots take` and
//! `picture` refuse a prefix or scene with no declared shot, which no run
//! could take, and a landing reads the names of the shots a board edit needs.
//! The declared shots come from the harnesses' source at the commit (the
//! `shots-declared` lines of its `.shots`, read by the shots checker), so
//! reading them runs no test and builds no app.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::rc::Rc;

use crate::fail;
use crate::fail::{Fail, Result};
use crate::lane::Lane;
use crate::output::note;

/// How many nearest prefixes a refusal names.
const NEAREST: usize = 6;

/// Fails when the harness for <lane> declares no shot that <prefix> selects at
/// <commit> of the repo at <top>.
pub fn refuse_unselecting_prefix(top: &Path, commit: &str, lane: Lane, prefix: &str) -> Result<()> {
    let declared = declared_names_in_lane(top, commit, lane)?;
    if declared.iter().any(|name| shots::selects(prefix, name)) {
        return Ok(());
    }
    let hint = hint(&declared, prefix);
    fail!("the repo declares no shot that {prefix} selects at {commit}. {hint}");
}

/// Fails when the harness for <lane> declares no shot named exactly <scene>
/// at <commit> of the repo at <top>: no run can take that scene's pictures,
/// even when the name starts other shots.
pub fn refuse_undeclared_scene(top: &Path, commit: &str, lane: Lane, scene: &str) -> Result<()> {
    let declared = declared_names_in_lane(top, commit, lane)?;
    if declared.iter().any(|name| name == scene) {
        return Ok(());
    }
    let hint = hint(&declared, scene);
    fail!(
        "the repo declares no shot named {scene} at {commit}, so no take can make its board or shot picture. {hint}"
    );
}

/// What a refusal of <prefix> says of the declared prefixes near it.
fn hint(declared: &[String], prefix: &str) -> String {
    let near = nearest(declared, prefix);
    if near.is_empty() {
        "The repo declares no shot on that platform.".to_string()
    } else {
        format!("The nearest declared prefixes are {}.", near.join(", "))
    }
}

/// The names of the shots the harness for <lane> declares at <commit> of the
/// repo at <top>, empty when the commit has no `.shots` or its `.shots`
/// names no harness for that lane.
pub fn declared_names_in_lane(top: &Path, commit: &str, lane: Lane) -> Result<Vec<String>> {
    Ok(declared_at(top, commit, lane)?
        .into_iter()
        .map(|scene| scene.name.to_string())
        .collect())
}

pub type ShotNames = Rc<HashSet<String>>;

/// Reads each lane's declarations once for the commits a coverage check needs.
pub struct ShotDeclarations<'a> {
    top: &'a Path,
    names: HashMap<(Lane, String), Option<ShotNames>>,
}

impl<'a> ShotDeclarations<'a> {
    pub fn new(top: &'a Path) -> Self {
        Self {
            top,
            names: HashMap::new(),
        }
    }

    pub fn names(&mut self, lane: Lane, commit: &str) -> Option<ShotNames> {
        self.names
            .entry((lane, commit.to_string()))
            .or_insert_with(|| match declared_names_in_lane(self.top, commit, lane) {
                Ok(names) => Some(Rc::new(names.into_iter().collect())),
                Err(error) => {
                    note(format!(
                        "Builds could not read the {} shots declared at {commit}: {}",
                        lane.word(),
                        error.text()
                    ));
                    None
                }
            })
            .clone()
    }
}

/// The shots the commit's `.shots` declares for <lane>; none when the commit
/// has no `.shots`.
fn declared_at(top: &Path, commit: &str, lane: Lane) -> Result<Vec<shots::Declared>> {
    let Some(config) = crate::shots_config::text_at(top, commit)? else {
        return Ok(Vec::new());
    };
    let app = lane.app();
    let Some(folder) = boards::app_build::declared_folder(&config, &app.name)
        .map_err(|error| Fail::Message(error.text()))?
    else {
        return Ok(Vec::new());
    };
    let folders = vec![(app, folder)];
    let paths: Vec<String> = folders.iter().map(|(_, folder)| folder.clone()).collect();
    let scratch = std::env::temp_dir();
    crate::evict::in_temp_dir(&scratch, ".builds-declared.", |root| {
        boards::export(top, commit, &paths, root, "the declared shots")?;
        shots::declared_scenes(root, &folders).map_err(Fail::Message)
    })
}

/// The declared prefixes closest to <prefix>: drop its last words until some
/// declared name starts with what is left, then list the next word of each
/// name that does, with the dot when the name goes on. Prefixes that share
/// the most with <prefix> come first.
fn nearest(declared: &[String], prefix: &str) -> Vec<String> {
    let mut stem = prefix;
    let stem = loop {
        let Some(dot) = stem.trim_end_matches('.').rfind('.') else {
            return Vec::new();
        };
        stem = &stem[..=dot];
        if declared.iter().any(|name| name.starts_with(stem)) {
            break stem;
        }
    };
    let mut found: Vec<String> = declared
        .iter()
        .filter_map(|name| name.strip_prefix(stem))
        .map(|rest| match rest.find('.') {
            Some(dot) => rest[..=dot].to_string(),
            None => rest.to_string(),
        })
        .map(|rest| format!("{stem}{rest}"))
        .collect();
    found.sort();
    found.dedup();
    let shared = |candidate: &String| {
        candidate
            .bytes()
            .zip(prefix.bytes())
            .take_while(|(a, b)| a == b)
            .count()
    };
    found.sort_by_key(|candidate| std::cmp::Reverse(shared(candidate)));
    found.truncate(NEAREST);
    found
}

#[cfg(test)]
#[path = "shots_declared_tests.rs"]
mod tests;
