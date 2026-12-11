//! The shots prefixes of a design branch, picked from what it changes.
//!
//! `builds shots take <repo> <ref> --design` takes the shots of each board
//! and each component the branch changes, so an agent lists no prefix by
//! hand, and `builds land` requires the same shots of the boards a branch
//! edits. A board's shot is named for the board (`mac.welcome.add-code` is
//! design/mocks/mac.welcome.add-code.dc.html). A component's shots are its
//! preview's rows, named `<platform>.component.<thing>.<state>`
//! (`boards::component_key`), on its own platform, or on every app that
//! declares them for a component every platform shares. A change that names no
//! declared shot gets no pick, and the command says which and why.

use crate::fail::Result;
use crate::lane::Lane;
use crate::lists::design_paths::{Globs, PlaceKind, board_scene, changes_no_drawing, classify};
use crate::shots_declared::ShotNames;
use boards::app_build::Platform;
use boards::component_key::ComponentKey;

/// The prefixes a branch's changes pick, and what the picks leave out.
#[derive(Debug, PartialEq, Eq)]
pub struct Picked {
    /// Sorted, without repeats.
    pub prefixes: Vec<String>,
    /// Each change that picked no shot, said in a line.
    pub left_out: Vec<String>,
}

/// The prefixes the design files among <changed>, by <globs>, pick, given
/// the shot names each lane declares; fails when <declared> cannot read them.
pub fn picked(
    globs: &Globs,
    changed: &[String],
    lanes: &[Lane],
    declared: &mut dyn FnMut(Lane) -> Result<ShotNames>,
) -> Result<Picked> {
    let drawn: Vec<String> = changed
        .iter()
        .filter(|path| !changes_no_drawing(path))
        .cloned()
        .collect();
    let changes = classify(globs, &drawn);
    let mut prefixes = Vec::new();
    let mut left_out = Vec::new();
    let mut declares = |lane: Lane, start: &str| -> Result<bool> {
        Ok(declared(lane)?.iter().any(|name| name.starts_with(start)))
    };
    for place in &changes.places {
        match PlaceKind::of(place) {
            PlaceKind::Board => {
                let scene = board_scene(place);
                let lane = scene.and_then(|scene| {
                    let first = scene.split('.').next()?;
                    lanes.iter().copied().find(|lane| lane.word() == first)
                });
                match (scene, lane) {
                    (Some(scene), Some(lane)) if declares(lane, scene)? => {
                        prefixes.push(scene.to_string());
                    }
                    _ => left_out.push(format!("the board {place} has no declared shot")),
                }
            }
            PlaceKind::Component => {
                let name = place.trim_end_matches('/').rsplit('/').next().unwrap_or("");
                let Some(key) = ComponentKey::of(name) else {
                    left_out.push(format!("{place} is no component's folder"));
                    continue;
                };
                let lanes: Vec<Lane> = lanes
                    .iter()
                    .copied()
                    .filter(|lane| key.platform.is_none_or(|own| own == lane.platform().word()))
                    .collect();
                let before = prefixes.len();
                for lane in lanes {
                    let prefix = key.prefix(lane.word());
                    if declares(lane, &prefix)? {
                        prefixes.push(prefix);
                    }
                }
                if prefixes.len() == before {
                    left_out.push(format!("the component {name} has no declared shot"));
                }
            }
            PlaceKind::CanvasIndex | PlaceKind::Spec => {}
        }
    }
    if !changes.sources.is_empty() {
        left_out.push(
            "a shared design-system source changed, and it can change any component's drawing: name the shots of the components it affects"
                .to_string(),
        );
    }
    prefixes.sort();
    prefixes.dedup();
    Ok(Picked { prefixes, left_out })
}

/// What `picked_in_apps` picks: each prefix with its app, and each change
/// that picked no shot, said in a line.
pub struct AppPicks {
    pub shots: Vec<(Lane, String)>,
    pub left_out: Vec<String>,
}

/// `picked` for a caller that has a repo's lists and a commit's shot
/// declarations: the picks with each one's app, and the changes that picked
/// no shot. <who> names the caller in the failure to read an app's
/// declarations at <commit>.
pub fn picked_in_apps(
    lists: &[crate::lists::Lists],
    repo: &str,
    changed: &[String],
    lanes: &[Lane],
    (declarations, commit): (&mut crate::shots_declared::ShotDeclarations<'_>, &str),
    who: &str,
) -> Result<AppPicks> {
    let globs = Globs::of_each(lists, repo);
    let found = picked(&globs, changed, lanes, &mut |lane| {
        declarations.names(lane, commit).ok_or_else(|| {
            crate::fail::Fail::Message(format!(
                "{who} could not read the {} shots declared at {commit}",
                lane.word()
            ))
        })
    })?;
    let mut shots = Vec::new();
    let mut left_out = found.left_out;
    for prefix in found.prefixes {
        let lane = crate::shots_config::lane_of(lanes, &prefix)?;
        // builds takes no web shots (shots_environment.rs).
        if lane.platform() == Platform::Web {
            left_out.push(format!(
                "{prefix} is a web shot, and a web app has no shots test"
            ));
        } else {
            shots.push((lane, prefix));
        }
    }
    Ok(AppPicks { shots, left_out })
}

#[cfg(test)]
#[path = "shots_design_tests.rs"]
mod tests;
