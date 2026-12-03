//! `builds design render | tokens-css | publish-find | publish-files |
//! publish-last | listen | publish take | publish done | publish failed`: what
//! reads a board's files from a worktree or a commit and what publishes the
//! boards to claude.ai. No command here keeps a record of a board edit.

use std::collections::BTreeMap;
use std::path::Path;

use crate::args::Args;
use crate::command::design::Design as Subcommand;
use crate::fail;
use crate::fail::{Context, Result};
use crate::inbox::Destinations;
use crate::tool::Tool;

pub fn cmd_design(tool: &Tool, command: Subcommand, args: &Args) -> Result<()> {
    crate::output::answer(run_with(tool, command, args, || {
        Destinations::for_session(&tool.session)
    })?);
    Ok(())
}

/// `builds design <words>`, as a test runs it, by the session whose inbox
/// <session> reads, if any: only `listen` keeps the inbox as the session to
/// tell, so no other command depends on the environment.
#[cfg(test)]
pub fn run_in_session(
    tool: &Tool,
    words: &[String],
    session: impl FnOnce() -> Result<Option<crate::inbox::Messaging>>,
) -> Result<String> {
    let (crate::command::Command::Design(command), args) =
        crate::command::parse_line("design", words)?
    else {
        fail!("{words:?} is no design command");
    };
    run_with(tool, command, &args, || {
        Ok(session()?.map(Destinations::Shared))
    })
}

pub(super) fn run_with(
    tool: &Tool,
    command: Subcommand,
    args: &Args,
    destinations: impl FnOnce() -> Result<Option<Destinations>>,
) -> Result<String> {
    let cwd = std::env::current_dir().context(|| "reading the current directory".to_string())?;
    match command {
        Subcommand::Render => render(tool, args),
        Subcommand::TokensCss => tokens_css(args),
        Subcommand::PublishFind => publish_find(args),
        Subcommand::PublishFiles => publish_files(tool, args),
        Subcommand::PublishLast => publish_last(tool, args),
        Subcommand::Listen => {
            let inbox = destinations()?.map(|to| to.this_thread());
            super::publish_command::listen(tool, args, &cwd, inbox.as_ref())
        }
        Subcommand::PublishTake => super::publish_command::take(tool, args, &cwd),
        Subcommand::PublishDone => super::publish_command::done(tool, args, &cwd),
        Subcommand::PublishFailed => super::publish_command::failed(tool, args, &cwd),
    }
}

/// The theme `--theme` names: dark unless it says light.
fn theme_of(args: &Args) -> Result<crate::design_render::Theme> {
    match args.value("theme")? {
        None => Ok(crate::design_render::Theme::Dark),
        Some(word) => crate::design_render::Theme::of_word(word),
    }
}

/// `render DIR BOARD [--theme light|dark] [--now | --at REV]`: the board as one
/// page of HTML, drawn with the design system it is drawn from. BOARD is the
/// board's name (`mac.welcome.open-failed`) or its path
/// (`design/mocks/<name>.dc.html`). It reads the board's file in worktree DIR
/// as it is; `--now` reads it as it stands on origin/main, and `--at REV` as
/// it is at commit or branch REV (a change's branch, to look at its proposed
/// board with nothing checked out).
fn render(tool: &Tool, args: &Args) -> Result<String> {
    let [dir, board] = args.exactly(2)? else {
        unreachable!("exactly two")
    };
    let theme = theme_of(args)?;
    let dir = Path::new(dir);
    let source = match (args.switch("now"), args.value("at")?) {
        (true, Some(_)) => fail!("--now and --at both say which drawing: give one"),
        (true, None) => boards::Source::Commit {
            repo: dir,
            rev: crate::design_render::NOW,
        },
        (false, Some(rev)) => boards::Source::Commit { repo: dir, rev },
        (false, None) => boards::Source::Dir(dir),
    };
    crate::design_render::render_board(source, board, theme, &tool.places.design_dirs())
}

/// `tokens-css DIR`: writes DIR's design/system/tokens.css from its
/// tokens.json, as builds draws boards with it.
fn tokens_css(args: &Args) -> Result<String> {
    let [dir] = args.exactly(1)? else {
        unreachable!("exactly one")
    };
    let dir = Path::new(dir);
    let css = boards::Source::Dir(dir).tokens_css()?;
    let to = dir.join(boards::TOKENS_CSS);
    std::fs::write(&to, css).context(|| format!("writing {}", to.display()))?;
    Ok(format!("wrote {}\n", to.display()))
}

/// The Artifact tool's listings of the account's artifacts that `--artifacts`
/// names: a file, or `-` for standard input.
fn artifacts_listing(args: &Args) -> Result<String> {
    let Some(listing) = args.value("artifacts")? else {
        fail!(
            "give the Artifact tool's listings of the account's artifacts of the Design and Design System types with --artifacts FILE, or - for standard input"
        )
    };
    crate::args::read_input(listing)
}

/// `publish-find DIR --artifacts FILE [--at REV]`: prints the link of each
/// artifact that the designs of DIR's repo at origin/main or REV publish to,
/// found by its title in FILE (`design_publish::locate`).
fn publish_find(args: &Args) -> Result<String> {
    let [dir] = args.exactly(1)? else {
        unreachable!("exactly one")
    };
    let listing = artifacts_listing(args)?;
    let rev = args.value("at")?.unwrap_or(crate::design_render::NOW);
    let located = crate::design_publish::locate(Path::new(dir), rev, &listing)?;
    Ok(crate::design_publish::locate_report(&located))
}

/// The design system's live index that `--index FILE` gives, or None for
/// `--no-index`, which says the artifact has none yet. Exactly one is given.
fn live_index(args: &Args) -> Result<Option<String>> {
    match (args.value("index")?, args.switch("no-index")) {
        (Some(index), false) => Ok(Some(
            std::fs::read_to_string(index).context(|| format!("reading {index}"))?,
        )),
        (None, true) => Ok(None),
        (Some(_), true) => fail!("--index and --no-index say opposite things: give one"),
        (None, false) => fail!(
            "give the design system's index, as the session read it from the artifact, with --index FILE, or --no-index when the artifact has none yet"
        ),
    }
}

/// `publish-files DIR OUT --artifacts FILE (--index FILE | --no-index) [--at
/// REV]`: writes into folder OUT the files of every artifact the designs of
/// DIR's repo publish to, each canvas and the design system, all from the
/// one commit that origin/main or REV names, to the link of each on the
/// account that the listings in --artifacts show, with the uploads of each
/// asset whose bytes the design system's live index records none of, and
/// prints each artifact's folder and calls (`design_publish::write_all`).
fn publish_files(tool: &Tool, args: &Args) -> Result<String> {
    let [dir, out] = args.exactly(2)? else {
        unreachable!("exactly two")
    };
    let listing = artifacts_listing(args)?;
    let index = live_index(args)?;
    let rev = args.value("at")?.unwrap_or(crate::design_render::NOW);
    let publish = crate::design_publish::write_all(
        Path::new(dir),
        rev,
        Path::new(out),
        &tool.places.design_system_cache(),
        crate::design_publish::Account {
            listing: &listing,
            index: index.as_deref(),
        },
        &crate::text::utc_second(tool.now)?,
    )?;
    Ok(crate::design_publish::report(&publish))
}

/// `publish-last FOLDER --listing FILE [(--index FILE | --no-index) --by
/// WHO [--uploaded FILE]]`: writes the last calls of the artifact whose folder
/// `publish-files` wrote, from the artifact's listing (FILE, or `-` for
/// standard input) and, for the design system, its live index and the id
/// each upload got, a JSON object of each upload's path on the artifact and
/// the url or id the Artifact tool gave for it (`design_publish::write_last`).
fn publish_last(tool: &Tool, args: &Args) -> Result<String> {
    let [folder] = args.exactly(1)? else {
        unreachable!("exactly one")
    };
    let Some(listing) = args.value("listing")? else {
        fail!("give the artifact's listing with --listing FILE, or - for standard input")
    };
    let listing = crate::args::read_input(listing)?;
    let uploaded = match args.value("uploaded")? {
        None => BTreeMap::new(),
        Some(file) => {
            let given: BTreeMap<String, String> = crate::args::read_request(file)?;
            let mut ids = BTreeMap::new();
            for (path, url) in given {
                ids.insert(path, crate::design_system_assets::upload_id(&url)?);
            }
            ids
        }
    };
    let given = args.value("index")?.is_some() || args.switch("no-index");
    let index = match (given, args.value("by")?) {
        (false, None) if uploaded.is_empty() => None,
        (false, None) => fail!("--uploaded goes with the design system's --index and --by"),
        (true, Some(by)) => Some((live_index(args)?, by.to_string())),
        _ => fail!(
            "--index (or --no-index) and --by go together: the index to send, and who publishes it"
        ),
    };
    let root = Path::new(folder);
    let last = crate::design_publish::write_last(
        root,
        &listing,
        index
            .as_ref()
            .map(|(text, by)| crate::design_publish::SystemLast {
                index: text.as_deref(),
                by,
                uploaded,
            }),
        &crate::text::utc_second(tool.now)?,
    )?;
    Ok(crate::design_publish::last_report(root, &last))
}
