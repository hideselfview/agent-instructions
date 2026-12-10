//! A repo's `.shots`: the shots checker's settings, which the checker reads
//! whole (scripts/shots/src/settings.rs). builds reads from it the apps that
//! take shots: those its `app` lines name, and each app named for a platform
//! that a `shots-declared` line names.

use std::path::Path;

use boards::app_build::Apps;

use crate::fail;
use crate::fail::{Fail, Result};
use crate::lane::Lane;

pub const FILE: &str = ".shots";

/// The text of `.shots` at <rev> of the repository at <top>; None when <rev>
/// has none.
pub fn text_at(top: &Path, rev: &str) -> Result<Option<String>> {
    if !boards::exists_in(top, rev, FILE).map_err(|error| Fail::Message(error.to_string()))? {
        return Ok(None);
    }
    crate::git::text(top, &["show", &format!("{rev}:{FILE}")]).map(Some)
}

/// The apps that <text>, a `.shots` file, gives shots, in the platforms'
/// order.
pub fn lanes(text: &str) -> Result<Vec<Lane>> {
    let apps = Apps::read(text).map_err(|error| Fail::Message(error.text()))?;
    let mut lanes: Vec<Lane> = apps.named().map(|app| Lane::of(&app)).collect();
    let declared =
        boards::app_build::declared_in(text, &apps).map_err(|error| Fail::Message(error.text()))?;
    lanes.extend(declared.iter().map(|(app, _)| Lane::of(app)));
    lanes.sort();
    lanes.dedup();
    Ok(lanes)
}

/// The apps of <repo>'s `.shots` at <rev> of the repository at <top>; fails
/// when <rev> has no `.shots`.
pub fn lanes_at(top: &Path, rev: &str) -> Result<Vec<Lane>> {
    match text_at(top, rev)? {
        Some(text) => lanes(&text),
        None => fail!("{rev} has no {FILE}, so it declares no shots"),
    }
}

/// The app of <lanes> that the shots prefix <prefix> starts with.
pub fn lane_of(lanes: &[Lane], prefix: &str) -> Result<Lane> {
    shots::Prefix::parse(prefix).map_err(|error| Fail::Message(error.to_string()))?;
    let first = prefix.split('.').next().unwrap_or_default();
    Lane::parse_in_or_fail(lanes, first)
}

/// The device types that <text>'s `simulator <app> <device type id>` lines
/// name, each once.
pub fn simulator_types(text: &str) -> Result<Vec<String>> {
    let mut types = std::collections::BTreeSet::new();
    for line in text.lines() {
        let words: Vec<&str> = line.split_whitespace().collect();
        match words[..] {
            ["simulator", _, device_type]
                if device_type.starts_with(crate::simulator::DEVICE_TYPE_PREFIX) =>
            {
                types.insert(device_type.to_string());
            }
            ["simulator", ..] => fail!(
                "{FILE}: {line:?}: a simulator line names its app and one device type id, {}<type>",
                crate::simulator::DEVICE_TYPE_PREFIX
            ),
            _ => {}
        }
    }
    Ok(types.into_iter().collect())
}

#[cfg(test)]
#[path = "shots_config_tests.rs"]
mod tests;
