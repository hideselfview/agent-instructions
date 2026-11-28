//! A design system's components as its Design System page shows them: each
//! component's folder under `design/system/components` holds a
//! `preview.html`, whose first line
//! (`<!-- @dsCard section="..." group="..." height=N -->`) names the group the
//! component belongs to, within its section, and gives the height of the card
//! the page draws it in. A preview page is a bare script that draws with
//! React and the design system's components, so whoever draws one loads the
//! design system and React ahead of it, right after its `<head>`
//! (`with_loads`).
//!
//! `design/system/groups.json` lists the components by what they are for:
//! the sections in order (such as what every platform shares, then one per
//! platform), each with a line that introduces it and its groups in order,
//! each with a line, the components it holds and its subgroups, each with a
//! line and components of its own (`contents`). A group is known by its
//! section and its name, since two sections may each have a group of one
//! name.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::Deserialize;

use crate::source::{Source, exists_in, in_scratch};
use crate::{Context, Result, fail};

/// The folder of the design system's components.
pub const COMPONENTS: &str = "design/system/components";

/// The file that lists the design system's components by section and group.
pub const GROUPS: &str = "design/system/groups.json";

/// A section of `GROUPS` as the file holds it.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ListedSection {
    name: String,
    about: String,
    groups: Vec<ListedGroup>,
}

/// A group of a section of `GROUPS` as the file holds it.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ListedGroup {
    name: String,
    about: String,
    #[serde(default)]
    components: Vec<String>,
    #[serde(default)]
    subgroups: Vec<ListedSubgroup>,
}

/// A subgroup of a group of `GROUPS` as the file holds it.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ListedSubgroup {
    name: String,
    about: String,
    components: Vec<String>,
}

/// A section of the design system's components: its name, the line that
/// introduces it, and its groups.
#[derive(Debug, PartialEq, Eq)]
pub struct Section {
    pub name: String,
    pub about: String,
    pub groups: Vec<Group>,
}

/// A group of a section: its name, the line that introduces it, the cards
/// of the components it holds itself, and its subgroups.
#[derive(Debug, PartialEq, Eq)]
pub struct Group {
    pub name: String,
    pub about: String,
    pub cards: Vec<Card>,
    pub subgroups: Vec<Subgroup>,
}

/// A subgroup of a group: its name, the line that introduces it, and the
/// cards of its components.
#[derive(Debug, PartialEq, Eq)]
pub struct Subgroup {
    pub name: String,
    pub about: String,
    pub cards: Vec<Card>,
}

/// The design system's components by section and group, in the order
/// `GROUPS` lists them, and each way `GROUPS` and the components' folders
/// disagree, as a sentence: a component that no group lists, or that two
/// list; a name that no component's folder has; a section with no groups,
/// or a group or subgroup with no components; a section listed twice, or a
/// group listed twice in one section; a preview whose first line names
/// another group than the one that lists its component.
#[derive(Debug, PartialEq, Eq)]
pub struct Contents {
    pub sections: Vec<Section>,
    pub problems: Vec<String>,
}

/// A group as the design system knows it: its section's name and its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupName {
    pub section: String,
    pub group: String,
}

/// A component's card: its folder's name, and its preview's first line as
/// the card reads it, or why the card can't read it.
#[derive(Debug, PartialEq, Eq)]
pub struct Card {
    pub name: String,
    pub line: std::result::Result<CardLine, String>,
}

/// What a preview's first line gives its card: the card's height or why it
/// gives none, and the group the line names; None when it names no section
/// and no group.
#[derive(Debug, PartialEq, Eq)]
pub struct CardLine {
    pub height: std::result::Result<u64, String>,
    pub group: Option<GroupName>,
}

impl Card {
    /// The card's height, or why it has none.
    pub fn height(&self) -> std::result::Result<u64, String> {
        match &self.line {
            Ok(line) => line.height.clone(),
            Err(why) => Err(why.clone()),
        }
    }
}

/// The path in the repo of component <name>'s preview page.
pub fn preview_path(name: &str) -> String {
    format!("{COMPONENTS}/{name}/preview.html")
}

/// Is <name> a component's name: letters and digits, as a folder of
/// `COMPONENTS` that a page can be asked for?
pub fn is_component_name(name: &str) -> bool {
    !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// The cards of the components of <from>, by name: each folder of
/// `COMPONENTS` that holds a `preview.html`. A folder whose name is no
/// component name gets a card of that problem. A commit's folder is read from
/// an export into a scratch folder in <cache>. A source with no `COMPONENTS`
/// has no cards.
pub fn cards(from: &Source, cache: &Path) -> Result<Vec<Card>> {
    match from {
        Source::Dir(dir) => cards_in(dir),
        Source::Commit { repo, rev } => {
            if !exists_in(repo, rev, COMPONENTS)? {
                return Ok(Vec::new());
            }
            in_scratch(cache, |work| {
                from.copy_out(&[COMPONENTS.to_string()], work)?;
                cards_in(work)
            })
        }
    }
}

/// The components of <from> by section and group, as `GROUPS` lists them. A source
/// with no components needs no `GROUPS`; one with components fails when its
/// `GROUPS` is not there or cannot be read. A commit's components are read
/// as `cards` reads them, in <cache>.
pub fn contents(from: &Source, cache: &Path) -> Result<Contents> {
    let cards = cards(from, cache)?;
    if cards.is_empty() {
        return Ok(Contents {
            sections: Vec::new(),
            problems: Vec::new(),
        });
    }
    let text = from.read(
        GROUPS,
        "the list of the design system's sections and groups",
    )?;
    let listed: Vec<ListedSection> = serde_json::from_str(&text)
        .map_err(|error| crate::Error::new(format!("{}: {error}", from.label(GROUPS))))?;
    Ok(place(listed, cards))
}

/// <cards> in the sections, groups and subgroups of <listed>, with each
/// problem.
fn place(listed: Vec<ListedSection>, cards: Vec<Card>) -> Contents {
    let mut left: BTreeMap<String, Card> = cards
        .into_iter()
        .map(|card| (card.name.clone(), card))
        .collect();
    let mut problems = Vec::new();
    let mut seen: BTreeMap<String, String> = BTreeMap::new();
    // The cards of <names>, which <GROUPS> lists in <place>, a part of the
    // group <owner>.
    let mut take = |names: Vec<String>,
                    place: &str,
                    owner: &GroupName,
                    problems: &mut Vec<String>|
     -> Vec<Card> {
        if names.is_empty() {
            problems.push(format!("{GROUPS} lists no components in {place}."));
        }
        let mut taken = Vec::new();
        for name in names {
            if let Some(first) = seen.get(&name) {
                problems.push(format!(
                    "{GROUPS} lists {name} in {first} and again in {place}."
                ));
            } else if let Some(card) = left.remove(&name) {
                // A card whose line can't be read shows why on its own.
                if let Ok(line) = &card.line
                    && line.group.as_ref() != Some(owner)
                {
                    let given = match &line.group {
                        Some(named) => format!(
                            "gives section=\"{}\" group=\"{}\"",
                            named.section, named.group
                        ),
                        None => "gives no section and group".to_string(),
                    };
                    problems.push(format!(
                        "The first line of {} {given}, and {GROUPS} lists {name} in {place}.",
                        preview_path(&name)
                    ));
                }
                seen.insert(name, place.to_string());
                taken.push(card);
            } else {
                problems.push(format!(
                    "{GROUPS} lists {name} in {place}, and no folder of {COMPONENTS} holds a preview of that name."
                ));
            }
        }
        taken
    };
    let mut named_sections = BTreeSet::new();
    let mut sections = Vec::new();
    for section in listed {
        if !named_sections.insert(section.name.clone()) {
            problems.push(format!(
                "{GROUPS} lists the section {} twice.",
                section.name
            ));
        }
        if section.groups.is_empty() {
            problems.push(format!(
                "{GROUPS} lists no groups in the section {}.",
                section.name
            ));
        }
        let mut named_groups = BTreeSet::new();
        let mut groups = Vec::new();
        for group in section.groups {
            if !named_groups.insert(group.name.clone()) {
                problems.push(format!(
                    "{GROUPS} lists the group {} twice in the section {}.",
                    group.name, section.name
                ));
            }
            let owner = GroupName {
                section: section.name.clone(),
                group: group.name.clone(),
            };
            let at = format!("the group {} of the section {}", group.name, section.name);
            let own = if group.components.is_empty() && !group.subgroups.is_empty() {
                Vec::new()
            } else {
                take(group.components, &at, &owner, &mut problems)
            };
            let subgroups = group
                .subgroups
                .into_iter()
                .map(|sub| Subgroup {
                    cards: take(
                        sub.components,
                        &format!("the subgroup {} of {at}", sub.name),
                        &owner,
                        &mut problems,
                    ),
                    name: sub.name,
                    about: sub.about,
                })
                .collect();
            groups.push(Group {
                name: group.name,
                about: group.about,
                cards: own,
                subgroups,
            });
        }
        sections.push(Section {
            name: section.name,
            about: section.about,
            groups,
        });
    }
    if !left.is_empty() {
        let names: Vec<&str> = left.keys().map(String::as_str).collect();
        problems.push(format!("{GROUPS} lists no group for {}.", names.join(", ")));
    }
    Contents { sections, problems }
}

/// The names of the folders of `COMPONENTS` that hold a `preview.html`, in
/// <top>, a folder that holds `COMPONENTS` at its path in the repo, in name
/// order, whether or not each name is a component name. A <top> with no
/// `COMPONENTS` has none; a folder whose name is not UTF-8 fails.
pub fn preview_folders(top: &Path) -> Result<Vec<String>> {
    let folder = top.join(COMPONENTS);
    let entries = match std::fs::read_dir(&folder) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => fail!("listing {}: {error}", folder.display()),
    };
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry.context(|| format!("listing {}", folder.display()))?;
        let preview = entry.path().join("preview.html");
        match std::fs::metadata(&preview) {
            Ok(found) if found.is_file() => {}
            Ok(_) => continue,
            // A file of the folder, such as a types file, holds no preview.
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) =>
            {
                continue;
            }
            Err(error) => fail!("reading {}: {error}", preview.display()),
        }
        let name = entry.file_name().into_string().map_err(|name| {
            crate::Error::new(format!(
                "{}: the name {name:?} of a folder that holds a preview.html is not UTF-8",
                folder.display()
            ))
        })?;
        names.push(name);
    }
    names.sort();
    Ok(names)
}

/// The cards of the components in <top>, a folder that holds `COMPONENTS`
/// at its path in the repo.
fn cards_in(top: &Path) -> Result<Vec<Card>> {
    let mut cards = Vec::new();
    for name in preview_folders(top)? {
        let preview = top.join(preview_path(&name));
        let line = if is_component_name(&name) {
            let text = std::fs::read_to_string(&preview)
                .context(|| format!("reading {}", preview_path(&name)))?;
            card_line(text.lines().next().unwrap_or(""))
                .map_err(|why| format!("The first line of {} {why}.", preview_path(&name)))
        } else {
            Err(format!(
                "{COMPONENTS}/{name} holds a preview.html, and its folder's name is no component name: a component's name is letters and digits."
            ))
        };
        cards.push(Card { name, line });
    }
    Ok(cards)
}

/// What <line>, a preview's first line, gives its card, or, when it is no
/// `@dsCard` comment or names a section with no group or a group with no
/// section, why, as the end of a sentence about the line.
fn card_line(line: &str) -> std::result::Result<CardLine, String> {
    let attributes = card_attributes(line)?;
    let named = |key: &str| {
        attributes
            .iter()
            .find(|(name, _)| *name == key)
            .map(|(_, value)| value.to_string())
    };
    let height = match named("height") {
        None => Err("gives its card no height, as <!-- @dsCard height=N --> does".to_string()),
        Some(value) => value
            .parse()
            .map_err(|_| format!("gives its card the height {value}, which is no whole number")),
    };
    let group = match (named("section"), named("group")) {
        (Some(section), Some(group)) => Some(GroupName { section, group }),
        (None, None) => None,
        (Some(section), None) => {
            return Err(format!(
                "gives section=\"{section}\" and no group, as <!-- @dsCard section=\"S\" group=\"G\" height=N --> does"
            ));
        }
        (None, Some(group)) => {
            return Err(format!(
                "gives group=\"{group}\" and no section, as <!-- @dsCard section=\"S\" group=\"G\" height=N --> does"
            ));
        }
    };
    Ok(CardLine { height, group })
}

/// The attributes of <line>, a preview's first line, when it is an
/// `@dsCard` comment: each `name=value` or `name="value"` in order, a quoted
/// value without its quotes. When it is no such comment, why, as the end of
/// a sentence about the line.
fn card_attributes(line: &str) -> std::result::Result<Vec<(&str, &str)>, String> {
    const FORM: &str = "<!-- @dsCard section=\"S\" group=\"G\" height=N -->";
    let rest = line
        .trim()
        .strip_prefix("<!--")
        .map(str::trim_start)
        .and_then(|marker| marker.strip_prefix("@dsCard"))
        .ok_or_else(|| format!("is no @dsCard comment, as {FORM} is"))?;
    let mut rest = rest
        .strip_suffix("-->")
        .ok_or_else(|| "opens an @dsCard comment and does not close it with -->".to_string())?;
    let mut attributes = Vec::new();
    loop {
        rest = rest.trim_start();
        if rest.is_empty() {
            return Ok(attributes);
        }
        let word_end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        let Some((name, after)) = rest
            .split_once('=')
            .filter(|(name, _)| !name.is_empty() && name.len() < word_end)
        else {
            return Err(format!(
                "gives {} with no value, as {FORM} gives each",
                &rest[..word_end]
            ));
        };
        let (value, next) = match after.strip_prefix('"') {
            Some(quoted) => quoted
                .split_once('"')
                .ok_or_else(|| format!("opens the quoted value of {name} and does not close it"))?,
            None => after.split_at(after.find(char::is_whitespace).unwrap_or(after.len())),
        };
        attributes.push((name, value));
        rest = next;
    }
}

/// <html>, a preview page, with <loads> right after its `<head>` tag, so
/// that the design system and React load before the page's own script;
/// None when the page has no `<head>`.
pub fn with_loads(html: &str, loads: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let mut from = 0;
    let end = loop {
        let start = from + lower[from..].find("<head")?;
        let after = &lower[start + "<head".len()..];
        if after.starts_with('>') || after.starts_with(char::is_whitespace) {
            break start + lower[start..].find('>')? + 1;
        }
        from = start + "<head".len();
    };
    Some(format!("{}{loads}{}", &html[..end], &html[end..]))
}

#[cfg(test)]
#[path = "preview_tests.rs"]
mod tests;
