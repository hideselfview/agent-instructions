//! `builds shots picture <repo> <ref> <scene> board|shot [--project P]`: the
//! picture of a scene's board or shot at a commit. An agent never runs the board drawer or
//! the shots program itself, so it asks builds, which hands back the picture
//! from the pictures of any cached run of that commit that took the scene
//! (shots_cache.rs). builds runs no app build, so a scene that no cached run
//! took has no picture.

use crate::daemon::component_shots::{Side, picture_file};
use crate::fail;
use crate::fail::Result;
use crate::lane::Lane;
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
    let (top, commit, _) = crate::app_config::commit_and_config(&tool.places, repo, git_ref)?;
    let find = || picture_file(&tool.places, repo, &commit, lane, scene, side);
    let picture = match find()? {
        Some(picture) => picture,
        None => {
            crate::shots_declared::refuse_undeclared_scene(&top, &commit, lane, scene)?;
            fail!(
                "no cached run of {git_ref} holds the {} of {scene}, and builds runs no app build to take one",
                side.word()
            );
        }
    };
    crate::output::answer_line(picture.display());
    Ok(())
}

#[cfg(test)]
#[path = "shots_picture_tests.rs"]
mod tests;
