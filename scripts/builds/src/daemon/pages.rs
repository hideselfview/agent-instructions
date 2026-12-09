//! What the page's routes read their answers from, so that one set of routes
//! (http.rs) serves the daemon's live data and, for a shot, a fixture:
//!
//! - `Model` answers from the checkouts and the stores as they are now.
//! - `Fixture` answers from a file that holds the state, the lists, the hooks
//!   and the Designs data of one shot. `builds dashboard stage` serves it
//!   (stage.rs).
//!
//! A fixture also states the time its page shows (`now`), which stands still
//! in the staged page (stage_clock.js), so the ages and times it words do not
//! change from one shot to the next.
//!
//! A fixture reads each answer into the type the daemon sends, so a fixture
//! that no longer fits its type fails when it loads, not as a page the daemon
//! would never send.

use std::path::Path;
use std::sync::Arc;

use serde::Deserialize;

use super::designs::{DesignsData, fill_page};
use super::http::{DesignsRoute, PAGE};
use super::lists::Served;
use super::model::{Model, Page};
use crate::fail;
use crate::fail::{Context, Result};
use crate::hook_stats::Hooks;

/// The data behind the routes `/`, `/api/state`, `/api/lists`, `/api/hooks`,
/// `/events` and `/designs/...`.
pub trait Pages: Send + Sync {
    /// The dashboard's page, which `/` answers.
    fn page(&self) -> &str;
    /// The state the page shows, with the version that `wait_change` waits
    /// past.
    fn state(&self) -> Result<Page>;
    /// The lists JSON. The same `Arc` comes back until the lists change.
    fn lists(&self) -> Result<Arc<String>>;
    /// The app build figures' JSON. The same `Arc` comes back until the runs change.
    fn hooks(&self) -> Arc<String>;
    /// The page or frame that a `/designs/...` route names, drawn now, for an
    /// asker that is <here> on this Mac or not; None when it names nothing.
    fn designs(&self, route: &DesignsRoute, here: bool) -> Option<Result<String>>;
    /// Blocks until the state moves past <seen>, and returns its new version.
    fn wait_change(&self, seen: u64) -> u64;
    /// Tells the data that a page watches (<watching>) or stopped watching,
    /// so a live daemon samples faster while a page is open.
    fn watch(&self, watching: bool);
}

impl Pages for Model {
    fn page(&self) -> &str {
        &PAGE
    }

    fn state(&self) -> Result<Page> {
        self.page()
    }

    fn lists(&self) -> Result<Arc<String>> {
        self.lists_json()
    }

    fn hooks(&self) -> Arc<String> {
        self.hooks_json()
    }

    fn designs(&self, route: &DesignsRoute, here: bool) -> Option<Result<String>> {
        match *route {
            DesignsRoute::Page(project) => self.designs_page(project, here),
            DesignsRoute::Board(project, commit, name) => self.designs_board(project, commit, name),
            DesignsRoute::Component(project, commit, name) => {
                self.designs_preview(project, commit, name)
            }
            DesignsRoute::Colors(project, commit, n) => self.designs_colors(project, commit, n),
            DesignsRoute::ColorsComparison(project, commit) => {
                self.designs_colors_comparison(project, commit)
            }
            DesignsRoute::ComponentShots(project, name) => {
                self.component_shots_page(project, name, here)
            }
            DesignsRoute::Picture(..) => unreachable!("the live routes answer pictures first"),
        }
    }

    fn wait_change(&self, seen: u64) -> u64 {
        Model::wait_change(self, seen)
    }

    fn watch(&self, watching: bool) {
        Model::watch(self, watching)
    }
}

/// A fixture file `<shot>.json`. Its `capture` part is the shots program's
/// (when the page is ready and how to reach the shot's view), and the stage
/// reads only its `stage` part, the answers. A `stage` with a `from` names
/// another fixture, which has no `from`, and gives only what differs from that
/// fixture's answers: an object's keys replace the base's one by one, and any
/// other value replaces the base's whole.
#[derive(Deserialize)]
struct FixtureFile {
    stage: serde_json::Value,
}

/// The answers of one staged page, each in the type the daemon sends.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Answers {
    /// The time the page shows, in seconds since 1970.
    now: i64,
    state: Page,
    lists: Served,
    hooks: Hooks,
    /// The Designs page's data; a fixture of a page with no Designs page
    /// gives none.
    designs: Option<DesignsData>,
}

/// One shot's answers. The page's state, lists and hooks are the typed
/// answers, held as the text the page gets, because the routes send them
/// again on every request.
pub struct Fixture {
    now: i64,
    page: String,
    state: String,
    lists: Arc<String>,
    hooks: Arc<String>,
    designs: Option<DesignsData>,
}

/// The script that holds a staged page's clock.
const STAGE_CLOCK: &str = include_str!("stage_clock.js");

/// The page that a frame of the Designs page loads: nothing, so that what a
/// board or a component draws never differs between a shot and its board.
const EMPTY_FRAME: &str =
    "<!doctype html><html><head><meta charset=\"utf-8\"></head><body></body></html>\n";

impl Fixture {
    /// The path of the page that the fixture's shot takes: the Designs page
    /// of its project when it holds that page's data, else the dashboard.
    pub fn path(&self) -> String {
        match &self.designs {
            Some(designs) => format!("/designs/{}", designs.project),
            None => "/".to_string(),
        }
    }

    /// Reads fixture <name> of <folder> (`<folder>/<name>.json`). Fails when
    /// the file can't be read or an answer does not fit its type.
    pub fn load(folder: &Path, name: &str) -> Result<Fixture> {
        let answers = serde_json::from_value(read_stage(folder, name, false)?)
            .context(|| format!("reading the fixture {name}.json as the daemon's answers"))?;
        let Answers {
            now,
            state,
            lists,
            hooks,
            designs,
        } = answers;
        Ok(Fixture {
            now,
            page: at_time(&PAGE, now),
            state: serde_json::to_string(&state).expect("the state serializes"),
            lists: Arc::new(serde_json::to_string(&lists).expect("the lists serialize")),
            hooks: Arc::new(serde_json::to_string(&hooks).expect("the hooks serialize")),
            designs,
        })
    }
}

/// The `stage` of fixture <name> of <folder>, with the answers of the fixture
/// its `from` names under it. A <based> fixture is itself a base, which has
/// no `from`.
fn read_stage(folder: &Path, name: &str, based: bool) -> Result<serde_json::Value> {
    let path = folder.join(format!("{name}.json"));
    let text = std::fs::read_to_string(&path)
        .context(|| format!("reading the fixture {}", path.display()))?;
    let FixtureFile { mut stage } = serde_json::from_str(&text)
        .context(|| format!("reading the fixture {}", path.display()))?;
    let Some(from) = stage.as_object_mut().and_then(|keys| keys.remove("from")) else {
        return Ok(stage);
    };
    let Some(from) = from.as_str().filter(|_| !based) else {
        fail!("the fixture {name} gives a `from` that is no base fixture's name")
    };
    let mut answers = read_stage(folder, from, true)?;
    lay_over(&mut answers, stage);
    Ok(answers)
}

/// Replaces <base>'s answers with <over>'s: an object's keys one by one, any
/// other value whole.
fn lay_over(base: &mut serde_json::Value, over: serde_json::Value) {
    match (base, over) {
        (serde_json::Value::Object(base), serde_json::Value::Object(over)) => {
            for (key, value) in over {
                match base.get_mut(&key) {
                    Some(held) => lay_over(held, value),
                    None => {
                        base.insert(key, value);
                    }
                }
            }
        }
        (base, over) => *base = over,
    }
}

/// <page> with its clock standing at <now>, from before its first script.
fn at_time(page: &str, now: i64) -> String {
    const CHARSET: &str = "<meta charset=\"utf-8\">\n";
    let (head, rest) = page
        .split_once(CHARSET)
        .expect("each page of the dashboard names its charset");
    let clock = crate::design_render::fill(STAGE_CLOCK, &[("NOW", &now.to_string())]);
    format!("{head}{CHARSET}<script>\n{clock}</script>\n{rest}")
}

impl Pages for Fixture {
    fn page(&self) -> &str {
        &self.page
    }

    fn state(&self) -> Result<Page> {
        Ok(serde_json::from_str(&self.state).expect("the state read back as it was written"))
    }

    fn lists(&self) -> Result<Arc<String>> {
        Ok(self.lists.clone())
    }

    fn hooks(&self) -> Arc<String> {
        self.hooks.clone()
    }

    fn designs(&self, route: &DesignsRoute, _here: bool) -> Option<Result<String>> {
        let designs = self.designs.as_ref()?;
        match *route {
            DesignsRoute::Page(project) if project == designs.project => {
                Some(Ok(at_time(&fill_page(designs), self.now)))
            }
            DesignsRoute::Board(project, ..)
            | DesignsRoute::Component(project, ..)
            | DesignsRoute::Colors(project, ..)
            | DesignsRoute::ColorsComparison(project, ..)
                if project == designs.project =>
            {
                Some(Ok(EMPTY_FRAME.to_string()))
            }
            _ => None,
        }
    }

    /// The fixture never changes, so nothing moves past any version.
    fn wait_change(&self, _seen: u64) -> u64 {
        loop {
            std::thread::park();
        }
    }

    fn watch(&self, _watching: bool) {}
}
