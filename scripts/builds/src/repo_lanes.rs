//! The lanes of a repo: the apps its `.app-build` names. A command that has a
//! commit reads them from that commit's config (`Config::lanes`); a command
//! with only the repo reads them from the `.app-build` that origin/main has in
//! the repo's local source (`of`).

use std::path::Path;

use crate::app_config::{CONFIG, config_in};
use crate::app_remote::local_source;
use crate::fail::Result;
use crate::lane::Lane;
use crate::places::Places;

/// The lanes <repo> has at origin/main, in the platforms' order. Fails when
/// the repo has no checkout or clone here to read them from.
pub fn of(places: &Places, repo: &str) -> Result<Vec<Lane>> {
    in_source(&local_source(places, repo)?)
}

/// The lanes at origin/main of the repo whose checkout or clone is at
/// <source>; none when origin/main has no `.app-build`, so no app builds.
pub fn in_source(source: &Path) -> Result<Vec<Lane>> {
    if !boards::exists_in(source, "origin/main", CONFIG)
        .map_err(|error| crate::fail::Fail::Message(error.to_string()))?
    {
        return Ok(Vec::new());
    }
    Ok(config_in(source, "origin/main")?.lanes)
}

/// The lane that <word> names for a repo whose apps are <lanes>: the app
/// named for a platform, which needs no line, else the app of <lanes> so
/// named; fails naming the apps there are.
pub fn parse_among(lanes: &[Lane], word: &str) -> Result<Lane> {
    match Lane::named_for(word) {
        Some(lane) => Ok(lane),
        None => Lane::parse_in_or_fail(lanes, word),
    }
}

/// `parse_among`, reading <repo>'s apps from its local source when <word>
/// needs them.
pub fn parse(places: &Places, repo: &str, word: &str) -> Result<Lane> {
    match Lane::named_for(word) {
        Some(lane) => Ok(lane),
        None => parse_among(&of(places, repo)?, word),
    }
}
