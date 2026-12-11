//! `builds shots picture <repo> <ref> <scene> board|shot [--project P]`: the
//! picture of a scene's board or shot at a commit. An agent never runs the board drawer or
//! the shots program itself, so it asks builds, which hands back the picture
//! from the pictures of any cached run of that commit that took the scene
//! (shots_cache.rs). When no cached run took it, builds takes the scene's
//! shots first (shots_take.rs), which records nothing of the branch.

use crate::daemon::component_shots::{Side, picture_file};
use crate::fail;
use crate::fail::Result;
use crate::lane::Lane;
use crate::shots_take::Asked;
use crate::tool::Tool;

/// The lane of <repo> that takes the shots of <scene>, named by the app its
/// name starts with: a mac, ios, android or web app.
fn lane_of(places: &crate::places::Places, repo: &str, scene: &str) -> Result<Lane> {
    shots::Prefix::parse(scene).map_err(|error| crate::fail::Fail::Message(error.to_string()))?;
    let (app, _) = scene.split_once('.').expect("a parsed scene holds a dot");
    crate::repo_lanes::parse(places, repo, app)
}

/// `builds shots picture`, given the arguments after `picture`.
pub fn cmd(tool: &Tool, args: &crate::args::Args) -> Result<()> {
    let [repo, git_ref, scene, side] = args.positional() else {
        fail!(
            "{}",
            crate::command::Command::Shots(crate::command::shots::Picture).usage_text()
        );
    };
    let Some(side) = Side::parse(side) else {
        fail!(
            "{side:?} is not a side of a scene (board | shot); {usage}",
            usage = crate::command::Command::Shots(crate::command::shots::Picture).usage_text()
        );
    };
    let lane = lane_of(&tool.places, repo, scene)?;
    let top = crate::checkout::fetched_local_source(&tool.places, repo)?;
    let commit = crate::git::resolve(&top, git_ref)?;
    let find = || picture_file(&tool.places, repo, &commit, lane, scene, side);
    let picture = match find()? {
        Some(picture) => picture,
        None => {
            crate::shots_declared::refuse_undeclared_scene(&top, &commit, lane, scene)?;
            let asked = Asked {
                prefixes: vec![scene.to_string()],
                for_picture: true,
                ..Asked::default()
            };
            crate::shots_take::take(tool, repo, &commit, &asked)?;
            match find()? {
                Some(picture) => picture,
                None => fail!(
                    "the take of {scene} at {git_ref} made no {} picture of it",
                    side.word()
                ),
            }
        }
    };
    crate::output::answer_line(picture.display());
    Ok(())
}

#[cfg(test)]
#[path = "shots_picture_tests.rs"]
mod tests;
