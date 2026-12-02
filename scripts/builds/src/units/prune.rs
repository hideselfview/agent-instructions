//! Deleting the build copies no build used for days, the copies a newer copy
//! of the same thing replaced, the incremental folders only they used or
//! nothing wrote to for hours, and the object files nothing reads.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use serde_json::Value;

use super::objects::dead_objects;
use super::record::{
    GONE, Record, UNREADABLE, VERSION_FILE, fingerprint_values, recorded, unread_note,
};
use super::unit::{Unit, Units, units_in};
use super::{
    Guard, INCREMENTAL_DEPTH, OpenFiles, holds_any, is_folder, lock_guard, lock_profile, lstat,
    names_if_present, names_in, newest_mtime, profile_dirs, remove, stat,
};
use crate::fail;
use crate::fail::{Result, gone};
use crate::output::note;
use crate::prune::Run;
use crate::roots::Changed;
use crate::text::{counted, human_bytes};
use crate::usage::{Seen, bytes_with, freeable};

/// The ages the rules go by, as cutoffs from one moment.
#[derive(Clone, Debug)]
pub struct Ages {
    pub days: u64,
    /// 0 deletes every incremental folder (`builds units prune` with 0
    /// hours).
    pub idle_hours: u64,
    /// No build used a unit since this: it goes.
    pub cutoff: f64,
    /// An incremental folder nothing wrote to since this goes.
    pub idle_cutoff: f64,
    /// The moment these cutoffs count from, in seconds since 1970.
    now: f64,
    /// When the volume is under its free-space floor: the copies beyond the
    /// newest few of each thing that nothing used for hours go too.
    pub cramped: Option<Cramped>,
}

/// The rule the free-space floor adds to a prune (`Ages::cramped`): of the
/// copies of one thing (`Copies`), those beyond the <keep> most recently used
/// that no build used since <cutoff> go, and so does a unit with no
/// fingerprint record (nothing says it is current) that no build used since
/// <cutoff>.
#[derive(Clone, Copy, Debug)]
pub struct Cramped {
    pub keep: usize,
    pub hours: u64,
    pub cutoff: f64,
}

impl Ages {
    pub fn new(days: u64, idle_hours: u64) -> Ages {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("the clock is after 1970")
            .as_secs_f64();
        Ages {
            days,
            idle_hours,
            cutoff: now - (days * 86400) as f64,
            idle_cutoff: if idle_hours == 0 {
                f64::INFINITY
            } else {
                now - (idle_hours * 3600) as f64
            },
            now,
            cramped: None,
        }
    }

    /// These ages with the floor's rule: keep the <keep> newest copies of each
    /// thing, and delete older ones that nothing used for <hours> hours.
    pub fn cramped(mut self, keep: usize, hours: u64) -> Ages {
        self.cramped = Some(Cramped {
            keep,
            hours,
            cutoff: self.now - (hours * 3600) as f64,
        });
        self
    }

    /// Why an incremental folder the idle rule picks goes.
    fn idle_why(&self) -> String {
        if self.idle_hours == 0 {
            "because the call passed 0 incremental hours".to_string()
        } else {
            format!("nothing wrote to in {} hours", self.idle_hours)
        }
    }
}

/// Each folder in <profile>/incremental with the hashes of the units whose
/// output files are hard links to its files (none: no unit's).
fn incremental_dirs(profile: &Path, units: &Units) -> Result<Vec<(PathBuf, BTreeSet<String>)>> {
    let incremental = profile.join("incremental");
    let mut crate_dirs: Vec<PathBuf> = Vec::new();
    for name in names_if_present(&incremental)? {
        let path = incremental.join(name);
        if is_folder(&path)? {
            crate_dirs.push(path);
        }
    }
    if crate_dirs.is_empty() {
        return Ok(Vec::new());
    }
    let mut owner: HashMap<(u64, u64), String> = HashMap::new();
    for found in &units.list {
        for path in &found.outputs {
            if let Some(meta) = lstat(path)?
                && meta.nlink() > 1
            {
                owner.insert((meta.dev(), meta.ino()), found.hash.clone());
            }
        }
    }
    let mut result = Vec::new();
    for crate_dir in crate_dirs {
        let owners = std::sync::Mutex::new(BTreeSet::new());
        let Some(dev) = lstat(&crate_dir)?.map(|meta| meta.dev()) else {
            continue;
        };
        crate::usage::walk(&crate_dir, dev, 1, &|_, meta| {
            if !meta.is_dir()
                && meta.nlink() > 1
                && let Some(hash) = owner.get(&(meta.dev(), meta.ino()))
            {
                owners
                    .lock()
                    .expect("no panic holding it")
                    .insert(hash.clone());
            }
        })?;
        result.push((crate_dir, owners.into_inner().expect("no panic holding it")));
    }
    Ok(result)
}

/// A unit across the profile folders one prune reads.
type Key = (usize, String);

/// The sources a unit and everything it was built against came from: the
/// compiler (cargo's hash of `rustc -vV`); and by package, each source file
/// cargo compiled (cargo's hash of its path, which a registry version's
/// folder or a git revision's checkout is part of) and each version
/// (`record::VERSION_FILE`), which tells a workspace crate's new version
/// from its old one in the same folder. A unit that no `builds cargo` run
/// used has no version here.
#[derive(Default)]
struct Sources {
    rustc: BTreeSet<u64>,
    paths: BTreeMap<usize, BTreeSet<u64>>,
    versions: BTreeMap<usize, BTreeSet<String>>,
}

impl Sources {
    /// Were the two built from other sources: another compiler, or, of a
    /// package both were built against, a source file or version on each
    /// side that the other lacks? A side that has all the other has, and
    /// more, built a further version beside it, as a feature that pulls one
    /// in does. Two distinct units alone show nothing: cargo gives builds of
    /// the same sources a unit each for what their records here do not hold,
    /// such as the debug info a build script's run is for.
    fn conflict(&self, other: &Sources) -> bool {
        fn differ<V: Ord>(
            mine: &BTreeMap<usize, BTreeSet<V>>,
            theirs: &BTreeMap<usize, BTreeSet<V>>,
        ) -> bool {
            mine.iter().any(|(package, values)| {
                theirs
                    .get(package)
                    .is_some_and(|other| !values.is_subset(other) && !other.is_subset(values))
            })
        }
        self.rustc != other.rustc
            || differ(&self.paths, &other.paths)
            || differ(&self.versions, &other.versions)
    }

    fn extend(&mut self, other: &Sources) {
        self.rustc.extend(other.rustc.iter().copied());
        for (package, paths) in &other.paths {
            self.paths
                .entry(*package)
                .or_default()
                .extend(paths.iter().copied());
        }
        for (package, versions) in &other.versions {
            self.versions
                .entry(*package)
                .or_default()
                .extend(versions.iter().cloned());
        }
    }
}

/// What a unit's own records say it was built from.
struct OwnSources {
    package: usize,
    paths: Vec<u64>,
    rustc: Vec<u64>,
    version: Option<String>,
}

/// Which units are copies of the same thing, and what each was built from
/// and against, read from the fingerprint JSON of every unit that has one.
///
/// Copies of one thing are builds of the same package and target, mode,
/// features, profile settings, rustflags and target triple, in the same
/// profile folder (`thing`). A newer copy replaced an older one when it was
/// built from other sources (`Sources::conflict`): a dependency's version or
/// git revision, or the compiler, which can also change a dependency's
/// features (a new coven asking zeroize for another feature). Copies built
/// from the same sources differ in what the package selection decides, such
/// as their dependencies' features (`-p x` against the workspace); those are
/// kept side by side, as builds use them in turn. Units cargo puts in one
/// fingerprint folder (a library's check and its documentation) count as
/// one.
struct Copies {
    /// The units with a fingerprint record that holds no JSON: nothing tells
    /// what they are copies of, so they stay.
    unreadable: HashSet<Key>,
    /// Each fingerprint value cargo records, by the unit it is of: a
    /// dependent's JSON names each dependency by the value it had when the
    /// dependent was built.
    unit_of: HashMap<u64, Key>,
    thing: HashMap<Key, String>,
    own_sources: HashMap<Key, OwnSources>,
    /// The fingerprint value of each dependency.
    deps: HashMap<Key, Vec<u64>>,
    packages: HashMap<String, usize>,
    sources: HashMap<Key, Rc<Sources>>,
}

impl Copies {
    fn new(every: &[(PathBuf, Units)]) -> Result<Copies> {
        let mut copies = Copies {
            unit_of: HashMap::new(),
            thing: HashMap::new(),
            unreadable: HashSet::new(),
            own_sources: HashMap::new(),
            deps: HashMap::new(),
            packages: HashMap::new(),
            sources: HashMap::new(),
        };
        for (at, (profile, units)) in every.iter().enumerate() {
            for found in &units.list {
                let Some(fingerprint) = &found.fingerprint else {
                    continue;
                };
                let key = (at, found.hash.clone());
                let mut names: Vec<String> = match names_in(fingerprint) {
                    Ok(names) => names
                        .into_iter()
                        .filter(|name| name.ends_with(".json"))
                        .collect(),
                    Err(_) if stat(fingerprint)?.is_none() => continue,
                    Err(error) => return Err(error),
                };
                names.sort();
                let mut records: Vec<(String, Value)> = Vec::new();
                let mut whole = true;
                for name in &names {
                    match recorded(fingerprint, &name[..name.len() - ".json".len()])? {
                        Record::Json(record) => records.push((name.clone(), record)),
                        Record::Gone(path) => {
                            note(unread_note(
                                "left a build copy out of the replaced check",
                                &path,
                                GONE,
                            ));
                            whole = false;
                        }
                        Record::Unreadable(path) => {
                            note(unread_note("kept a build copy", &path, UNREADABLE));
                            copies.unreadable.insert(key.clone());
                            whole = false;
                        }
                    }
                }
                if !whole || records.is_empty() || !records.iter().all(|(_, record)| truthy(record))
                {
                    continue;
                }
                let shape: Vec<Value> = records
                    .iter()
                    .map(|(name, record)| {
                        Value::Array(vec![
                            Value::String(name.clone()),
                            record.get("features").cloned().unwrap_or(Value::Null),
                            record.get("profile").cloned().unwrap_or(Value::Null),
                            record.get("compile_kind").cloned().unwrap_or(Value::Null),
                            Value::String(
                                record
                                    .get("rustflags")
                                    .cloned()
                                    .unwrap_or(Value::Null)
                                    .to_string(),
                            ),
                            record.get("config").cloned().unwrap_or(Value::Null),
                        ])
                    })
                    .collect();
                let package = found.name.clone().unwrap_or_default();
                copies.thing.insert(
                    key.clone(),
                    Value::Array(vec![
                        Value::String(profile.display().to_string()),
                        Value::String(package.clone()),
                        Value::Array(shape),
                    ])
                    .to_string(),
                );
                let next = copies.packages.len();
                let package = *copies.packages.entry(package).or_insert(next);
                let field = |name: &str| -> Vec<u64> {
                    records
                        .iter()
                        .filter_map(|(_, record)| record.get(name).and_then(Value::as_u64))
                        .collect()
                };
                copies.own_sources.insert(
                    key.clone(),
                    OwnSources {
                        package,
                        paths: field("path"),
                        rustc: field("rustc"),
                        version: package_version_of(fingerprint)?,
                    },
                );
                let listed = records
                    .iter()
                    .filter_map(|(_, record)| record.get("deps").and_then(Value::as_array))
                    .flatten()
                    // [package id hash, crate name, public, fingerprint]
                    .filter_map(|dep| dep.as_array()?.last()?.as_u64())
                    .collect();
                copies.deps.insert(key.clone(), listed);
                for value in fingerprint_values(fingerprint)? {
                    copies.unit_of.insert(value, key.clone());
                }
            }
        }
        Ok(copies)
    }

    /// The units <key> was built against that are still here. A dependency
    /// cargo has since rebuilt in place is named by a fingerprint no unit
    /// has now.
    fn dependencies(&self, key: &Key) -> Vec<Key> {
        self.deps
            .get(key)
            .into_iter()
            .flatten()
            .filter_map(|value| self.unit_of.get(value))
            .filter(|dependency| *dependency != key)
            .cloned()
            .collect()
    }

    /// The sources of <key> and of everything it was built against that is
    /// still here.
    fn sources_of(&mut self, key: &Key) -> Rc<Sources> {
        if let Some(known) = self.sources.get(key) {
            return known.clone();
        }
        // A placeholder, should the fingerprints ever name a cycle.
        self.sources
            .insert(key.clone(), Rc::new(Sources::default()));
        let mut sources = Sources::default();
        if let Some(own) = self.own_sources.get(key) {
            sources.rustc.extend(own.rustc.iter().copied());
            sources
                .paths
                .entry(own.package)
                .or_default()
                .extend(own.paths.iter().copied());
            if let Some(version) = &own.version {
                sources
                    .versions
                    .entry(own.package)
                    .or_default()
                    .insert(version.clone());
            }
        }
        for dependency in self.dependencies(key) {
            let theirs = self.sources_of(&dependency);
            sources.extend(&theirs);
        }
        let sources = Rc::new(sources);
        self.sources.insert(key.clone(), sources.clone());
        sources
    }

    /// Did one of <members>, copies of <key>'s thing, replace it: built from
    /// other sources and used by a build that began after <key>'s last use?
    fn replaced_by_any(
        &mut self,
        key: &Key,
        members: &[Key],
        times: &HashMap<Key, (f64, f64)>,
    ) -> bool {
        let used = times[key].0;
        let mine = self.sources_of(key);
        members
            .iter()
            .any(|other| times[other].1 > used && self.sources_of(other).conflict(&mine))
    }
}

/// The package version builds kept in <fingerprint>; None for a unit no
/// `builds cargo` run used.
fn package_version_of(fingerprint: &Path) -> Result<Option<String>> {
    let path = fingerprint.join(VERSION_FILE);
    match std::fs::read_to_string(&path) {
        Ok(version) => Ok(Some(version)),
        Err(error) if gone(&error) => Ok(None),
        Err(error) => fail!("reading {}: {error}", path.display()),
    }
}

/// A JSON value Python counts as true: a record that read as something.
fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Object(map) => !map.is_empty(),
        Value::Array(list) => !list.is_empty(),
        Value::String(text) => !text.is_empty(),
        Value::Number(n) => n.as_f64() != Some(0.0),
    }
}

/// The units in the profile folders <free> of <every> that are out of date,
/// when no unit that stays was built against them: another copy of the same
/// thing, built from other sources, was used by a build that began after
/// their last use; or they were built against a unit that a unit of their
/// package used by such a build was built against another copy of (a test
/// binary no build rebuilt since the library beside it moved to a new
/// dependency). A unit there unused since <cutoff> goes anyway and keeps
/// nothing.
///
/// Two versions of one crate in one build (thiserror 1 and 2) look like two
/// copies of one thing built from other sources, but that build began before
/// either's last use, so neither replaced the other; and a unit that stays
/// keeps both.
/// Which units of the profile folders a prune reads go and which stay
/// whatever their age.
struct Judged {
    /// Out of date: a newer copy replaced them (`superseded`), or, under the
    /// floor's rule, they are beyond the newest copies of their thing and
    /// nothing used them for hours (`crowded`, a subset).
    replaced: HashSet<Key>,
    /// The part of `replaced` that only the floor's rule picked.
    crowded: HashSet<Key>,
    /// A fingerprint record of theirs holds no JSON, so nothing can tell
    /// what they are; they stay.
    unreadable: HashSet<Key>,
}

fn superseded(
    every: &[(PathBuf, Units)],
    free: &HashSet<usize>,
    cutoff: f64,
    cramped: Option<&Cramped>,
) -> Result<Judged> {
    let mut copies = Copies::new(every)?;
    // Each copy's last use, and when the last build that used it began.
    let mut times: HashMap<Key, (f64, f64)> = HashMap::new();
    let mut groups: HashMap<String, Vec<Key>> = HashMap::new();
    let mut by_package: HashMap<usize, Vec<Key>> = HashMap::new();
    for (at, (_, units)) in every.iter().enumerate() {
        for found in &units.list {
            let key = (at, found.hash.clone());
            if let Some(thing) = copies.thing.get(&key) {
                times.insert(key.clone(), (found.last_use()?, found.began()?));
                groups.entry(thing.clone()).or_default().push(key.clone());
                by_package
                    .entry(copies.own_sources[&key].package)
                    .or_default()
                    .push(key);
            }
        }
    }
    let mut replaced = HashSet::new();
    for members in groups.values() {
        if members.len() < 2 {
            continue;
        }
        for key in members {
            if free.contains(&key.0) && copies.replaced_by_any(key, members, &times) {
                replaced.insert(key.clone());
            }
        }
    }
    // A unit whose package a later build used against another copy, from
    // other sources, of something the unit was built against.
    for (key, (used, _)) in &times {
        if !free.contains(&key.0) || replaced.contains(key) {
            continue;
        }
        let mine = copies.dependencies(key);
        let package = copies.own_sources[key].package;
        let newer: Vec<&Key> = by_package[&package]
            .iter()
            .filter(|other| times[*other].1 > *used)
            .collect();
        'own: for other in newer {
            let theirs = copies.dependencies(other);
            for dependency in &mine {
                if theirs.contains(dependency) {
                    continue;
                }
                let Some(thing) = copies.thing.get(dependency).cloned() else {
                    continue;
                };
                let moved: Vec<Key> = theirs
                    .iter()
                    .filter(|theirs| copies.thing.get(*theirs) == Some(&thing))
                    .cloned()
                    .collect();
                let was = copies.sources_of(dependency);
                for now in moved {
                    if copies.sources_of(&now).conflict(&was) {
                        replaced.insert(key.clone());
                        break 'own;
                    }
                }
            }
        }
    }
    // Under the floor: of each thing's copies, the ones beyond the newest few
    // that nothing used for hours.
    let mut crowded = HashSet::new();
    if let Some(cramped) = cramped {
        for members in groups.values() {
            if members.len() <= cramped.keep {
                continue;
            }
            let mut newest: Vec<&Key> = members.iter().collect();
            newest.sort_by(|a, b| times[*b].0.total_cmp(&times[*a].0).then_with(|| a.cmp(b)));
            for key in newest.into_iter().skip(cramped.keep) {
                if free.contains(&key.0)
                    && times[key].0 < cramped.cutoff
                    && replaced.insert(key.clone())
                {
                    crowded.insert(key.clone());
                }
            }
        }
    }
    // A unit that stays keeps what it was built against.
    let mut pending = Vec::new();
    for (at, (_, units)) in every.iter().enumerate() {
        for found in &units.list {
            let key = (at, found.hash.clone());
            if !replaced.contains(&key) && (!free.contains(&at) || found.last_use()? >= cutoff) {
                pending.push(key);
            }
        }
    }
    let mut seen: HashSet<Key> = pending.iter().cloned().collect();
    while let Some(key) = pending.pop() {
        for dependency in copies.dependencies(&key) {
            replaced.remove(&dependency);
            if seen.insert(dependency.clone()) {
                pending.push(dependency);
            }
        }
    }
    Ok(Judged {
        replaced,
        crowded,
        unreadable: copies.unreadable,
    })
}

fn single_link(path: &Path) -> Result<bool> {
    Ok(lstat(path)?.is_some_and(|meta| meta.nlink() == 1))
}

/// Deletes <profile>'s <units> no build used since the cutoff, those in
/// <replaced> (superseded), the incremental folders only they used, every
/// incremental folder nothing wrote anywhere inside since the idle cutoff,
/// and the other units' dead object files, but none a process holds a file
/// of, and none in <kept>. Returns the bytes freed (or that would be).
fn prune_profile(
    profile: &Path,
    units: &Units,
    (replaced, crowded): (&HashSet<String>, Option<(Cramped, &HashSet<String>)>),
    kept: &HashSet<String>,
    ages: &Ages,
    run: Run,
    open_files: &mut OpenFiles,
) -> Result<u64> {
    let mut stale: Vec<&Unit> = Vec::new();
    for found in &units.list {
        if kept.contains(&found.hash) {
            continue;
        }
        let used = found.last_use()?;
        // Under the floor, a unit without a fingerprint record is no
        // current copy of anything: cargo builds it again before using it.
        let orphan = found.fingerprint.is_none()
            && crowded.is_some_and(|(cramped, _)| used < cramped.cutoff);
        if used < ages.cutoff || orphan {
            stale.push(found);
        }
    }
    let stale_hashes: HashSet<&str> = stale.iter().map(|u| u.hash.as_str()).collect();
    let mut older: Vec<&Unit> = units
        .list
        .iter()
        .filter(|u| replaced.contains(&u.hash) && !stale_hashes.contains(u.hash.as_str()))
        .collect();
    let every_increment = incremental_dirs(profile, units)?;
    let going = |stale: &[&Unit], older: &[&Unit], owners: &BTreeSet<String>| {
        owners
            .iter()
            .all(|hash| stale.iter().chain(older).any(|u| &u.hash == hash))
    };
    let mut increments = Vec::new();
    for (crate_dir, owners) in &every_increment {
        if (!owners.is_empty() && going(&stale, &older, owners))
            || (owners.is_empty() && newest_mtime(crate_dir, 2)? < ages.cutoff)
        {
            increments.push((crate_dir.clone(), owners.clone()));
        }
    }
    let taken: HashSet<&PathBuf> = increments.iter().map(|(dir, _)| dir).collect();
    let mut idle = Vec::new();
    for (crate_dir, _) in &every_increment {
        if !taken.contains(crate_dir)
            && newest_mtime(crate_dir, INCREMENTAL_DEPTH)? < ages.idle_cutoff
        {
            idle.push(crate_dir.clone());
        }
    }
    let remaining: Vec<&Unit> = units
        .list
        .iter()
        .filter(|u| {
            !stale_hashes.contains(u.hash.as_str()) && !older.iter().any(|o| o.hash == u.hash)
        })
        .collect();
    let mut objects = dead_objects(profile, &remaining)?;
    if stale.is_empty()
        && older.is_empty()
        && increments.is_empty()
        && idle.is_empty()
        && objects.is_empty()
    {
        return Ok(0);
    }
    let held = open_files.get()?.clone();
    let mut kept = Vec::new();
    for found in stale.iter().chain(older.iter()) {
        if holds_any(&found.paths(), &held)? {
            kept.push(found.hash.clone());
        }
    }
    stale.retain(|u| !kept.contains(&u.hash));
    older.retain(|u| !kept.contains(&u.hash));
    let mut increment_dirs = Vec::new();
    for (crate_dir, owners) in increments {
        if going(&stale, &older, &owners) && !holds_any(std::slice::from_ref(&crate_dir), &held)? {
            increment_dirs.push(crate_dir);
        }
    }
    let mut idle_dirs = Vec::new();
    for crate_dir in idle {
        if !holds_any(std::slice::from_ref(&crate_dir), &held)? {
            idle_dirs.push(crate_dir);
        }
    }
    let mut unheld = Vec::new();
    for path in objects.drain(..) {
        if !holds_any(std::slice::from_ref(&path), &held)? {
            unheld.push(path);
        }
    }
    let objects = unheld;
    let seen = Seen::default();
    let mut freed = 0;
    let (replaced_older, crowded_older, why_crowded): (Vec<&Unit>, Vec<&Unit>, Option<String>) =
        match crowded {
            Some((cramped, crowded)) => {
                let (crowded_older, replaced_older) = older
                    .iter()
                    .copied()
                    .partition(|u| crowded.contains(&u.hash));
                let why = format!(
                    "no build used in {} hours, beyond the {} newest copies of the same thing, while the volume is under its free-space floor",
                    cramped.hours, cramped.keep
                );
                (replaced_older, crowded_older, Some(why))
            }
            None => (older.clone(), Vec::new(), None),
        };
    let mut groups = vec![
        (&stale, format!("no build used in {} days", ages.days)),
        (
            &replaced_older,
            "a later build from other sources replaced".to_string(),
        ),
    ];
    if let Some(why) = why_crowded {
        groups.push((&crowded_older, why));
    }
    for (group, why) in groups {
        if group.is_empty() {
            continue;
        }
        let mut size = 0;
        let mut by_name: Vec<(String, usize, u64)> = Vec::new();
        for found in group.iter() {
            let mut unit_size = 0;
            for path in found.paths() {
                unit_size += bytes_with(&seen, &path)?;
            }
            size += unit_size;
            let name = found.name.clone().unwrap_or_default();
            match by_name.iter_mut().find(|(n, _, _)| *n == name) {
                Some(entry) => {
                    entry.1 += 1;
                    entry.2 += unit_size;
                }
                None => by_name.push((name, 1, unit_size)),
            }
            if !run.dry() {
                found.delete()?;
            }
        }
        freed += size;
        by_name.sort_by_key(|entry| std::cmp::Reverse(entry.2));
        let most: Vec<String> = by_name
            .iter()
            .take(3)
            .map(|(name, count, total)| format!("{name} x{count} {}", human_bytes(*total)))
            .collect();
        note(format!(
            "{} {} {why} from {} ({}; most: {})",
            run.deleted(),
            counted(group.len(), "build copy", "build copies"),
            profile.display(),
            human_bytes(size),
            most.join(", ")
        ));
    }
    if !increment_dirs.is_empty() {
        let mut size = 0;
        for crate_dir in &increment_dirs {
            size += bytes_with(&seen, crate_dir)?;
        }
        freed += size;
        if !run.dry() {
            for crate_dir in &increment_dirs {
                remove(crate_dir)?;
            }
        }
        note(format!(
            "{} {} no build copy left uses from {} ({})",
            run.deleted(),
            counted(
                increment_dirs.len(),
                "incremental folder",
                "incremental folders"
            ),
            profile.display(),
            human_bytes(size)
        ));
    }
    if !idle_dirs.is_empty() {
        // Not what deleting frees: rustc hard-links a unit's output files
        // into these folders, and those stay with the unit.
        let mut sizes = Vec::new();
        for crate_dir in &idle_dirs {
            sizes.push(freeable(crate_dir)?);
        }
        let size: u64 = sizes.iter().sum();
        freed += size;
        if !run.dry() {
            for crate_dir in &idle_dirs {
                remove(crate_dir)?;
            }
        }
        let mut order: Vec<usize> = (0..idle_dirs.len()).collect();
        order.sort_by(|a, b| sizes[*b].cmp(&sizes[*a]));
        let most: Vec<String> = order
            .iter()
            .take(3)
            .map(|at| {
                let name = idle_dirs[*at]
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                format!("{name} {}", human_bytes(sizes[*at]))
            })
            .collect();
        note(format!(
            "{} {} {} from {} ({}; most: {})",
            run.deleted(),
            counted(idle_dirs.len(), "incremental folder", "incremental folders"),
            ages.idle_why(),
            profile.display(),
            human_bytes(size),
            most.join(", ")
        ));
    }
    if !objects.is_empty() {
        // A file the incremental folder also links stays on disk.
        let mut size = 0;
        for path in &objects {
            if single_link(path)? {
                size += bytes_with(&seen, path)?;
            }
        }
        freed += size;
        if !run.dry() {
            for path in &objects {
                remove(path)?;
            }
        }
        note(format!(
            "{} {} no build or debugger reads from {} ({})",
            run.deleted(),
            counted(objects.len(), "object file", "object files"),
            profile.display(),
            human_bytes(size)
        ));
    }
    if !kept.is_empty() {
        note(format!(
            "kept {} in {}: a process holds their files",
            counted(kept.len(), "build copy", "build copies"),
            profile.display()
        ));
    }
    Ok(freed)
}

/// Prunes each build folder's profile folders, while holding its checkout's
/// guard and each profile folder's cargo lock (a dry run takes none and
/// deletes nothing). A folder whose guard a `builds cargo` build holds is
/// left whole; a profile folder whose lock a build holds keeps its units.
/// Returns the KiB freed per folder; notes go to stderr. <system>'s lsof
/// says which files processes hold. A real run adds to <changed> the build
/// root of each folder whose profile folders it may delete in.
pub fn prune(
    system: &crate::system::System,
    ages: &Ages,
    run: Run,
    folders: &[PathBuf],
    changed: &Changed,
) -> Result<Vec<(PathBuf, u64)>> {
    let mut result = Vec::new();
    for folder in folders {
        let root = match std::fs::canonicalize(folder) {
            Ok(root) => root,
            Err(error) if gone(&error) => folder.clone(),
            Err(error) => fail!("reading {}: {error}", folder.display()),
        };
        // Held until this folder's units are done with.
        let guard = if run.dry() {
            Guard::Absent
        } else {
            lock_guard(&root)?
        };
        if let Guard::Busy = guard {
            note(format!(
                "kept the build copies in {}: a build is running in its checkout",
                folder.display()
            ));
            result.push((folder.clone(), 0));
            continue;
        }
        let profiles = profile_dirs(&root)?;
        let mut locks = Vec::new();
        let mut free = HashSet::new();
        for (at, profile) in profiles.iter().enumerate() {
            if run.dry() {
                free.insert(at);
            } else if let Some(lock) = lock_profile(profile)? {
                locks.push(lock);
                free.insert(at);
            }
        }
        // Read without the locks of folders a build holds, only to keep what
        // they were built against and to say what waits.
        let mut every = Vec::new();
        for profile in &profiles {
            every.push((profile.clone(), units_in(profile)?));
        }
        let judged = superseded(&every, &free, ages.cutoff, ages.cramped.as_ref())?;
        for (at, (profile, units)) in every.iter().enumerate() {
            if free.contains(&at) {
                continue;
            }
            let mut waiting = 0;
            for found in &units.list {
                if found.last_use()? < ages.cutoff {
                    waiting += 1;
                }
            }
            if waiting > 0 {
                note(format!(
                    "kept {} in {}: a build holds its lock",
                    counted(waiting, "unused build copy", "unused build copies"),
                    profile.display()
                ));
            }
            let incremental = profile.join("incremental");
            let mut idle = 0;
            for name in names_if_present(&incremental)? {
                if newest_mtime(&incremental.join(name), INCREMENTAL_DEPTH)? < ages.idle_cutoff {
                    idle += 1;
                }
            }
            if idle > 0 {
                note(format!(
                    "kept {} in {} ({}): a build holds its lock",
                    counted(idle, "incremental folder", "incremental folders"),
                    profile.display(),
                    ages.idle_why()
                ));
            }
        }
        // Before the first deletion, so that a deletion that fails partway
        // still has the root measured when the command ends.
        if !run.dry() && !free.is_empty() {
            changed.add_holding(folder)?;
        }
        let mut open_files = OpenFiles::new(system, std::slice::from_ref(&root));
        let mut freed = 0;
        for (at, (profile, units)) in every.iter().enumerate() {
            if !free.contains(&at) {
                continue;
            }
            let here = |keys: &HashSet<Key>| -> HashSet<String> {
                keys.iter()
                    .filter(|(p, _)| *p == at)
                    .map(|(_, hash)| hash.clone())
                    .collect()
            };
            let crowded_here = here(&judged.crowded);
            freed += prune_profile(
                profile,
                units,
                (
                    &here(&judged.replaced),
                    ages.cramped.map(|cramped| (cramped, &crowded_here)),
                ),
                &here(&judged.unreadable),
                ages,
                run,
                &mut open_files,
            )?;
        }
        drop(locks);
        result.push((folder.clone(), freed / 1024));
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A unit whose fingerprint record holds no JSON stays, however long no
    /// build used it, beside one that goes.
    #[test]
    fn a_unit_whose_record_holds_no_json_stays() {
        let scratch = crate::testing::Scratch::new("prune-no-json");
        let target = scratch.dir.join("target");
        let unit = |hash: &str, json: &str| {
            let folder = target.join("debug/build/dep").join(hash);
            std::fs::create_dir_all(folder.join("fingerprint")).unwrap();
            std::fs::write(folder.join("fingerprint/lib-dep"), "0000000000000000").unwrap();
            std::fs::write(folder.join("fingerprint/lib-dep.json"), json).unwrap();
            crate::testing::fill(&folder.join(format!("out/libdep-{hash}.rlib")), 1);
            folder
        };
        let unreadable = unit("aaaaaaaaaaaaaaaa", "{\"rustc\":");
        let unused = unit("bbbbbbbbbbbbbbbb", "{\"rustc\": 1}");
        let long_ago = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000);
        for folder in [&unreadable, &unused] {
            for path in [
                folder.join("fingerprint/lib-dep"),
                folder.join("fingerprint/lib-dep.json"),
                folder.join("fingerprint"),
            ] {
                std::fs::File::options()
                    .read(true)
                    .open(&path)
                    .unwrap()
                    .set_modified(long_ago)
                    .unwrap();
            }
        }
        prune(
            &scratch.with_lsof(),
            &Ages::new(3, 100_000),
            Run::Real,
            std::slice::from_ref(&target),
            &Changed::default(),
        )
        .unwrap();
        assert!(
            unreadable.exists(),
            "pruning deleted a unit whose record holds no JSON"
        );
        assert!(
            !unused.exists(),
            "pruning kept a unit no build used in days"
        );
    }

    /// Sets the modification time of the fingerprint folder of <folder>'s
    /// unit `lib-<name>`, and of the files in it, to <hours> hours ago.
    fn used_hours_ago(folder: &Path, name: &str, hours: u64) {
        let used = std::time::SystemTime::now() - std::time::Duration::from_secs(hours * 3600);
        for path in [
            folder.join(format!("fingerprint/lib-{name}")),
            folder.join(format!("fingerprint/lib-{name}.json")),
            folder.join("fingerprint"),
        ] {
            std::fs::File::options()
                .read(true)
                .open(&path)
                .unwrap()
                .set_modified(used)
                .unwrap();
        }
    }

    /// Makes copy <hash> of the build script crate `dep` in <target>'s debug
    /// profile, whose fingerprint says it has <features>, last used <hours>
    /// hours ago; returns its folder.
    fn copy_used(target: &Path, hash: &str, features: &str, hours: u64) -> PathBuf {
        let folder = target.join("debug/build/dep").join(hash);
        std::fs::create_dir_all(folder.join("fingerprint")).unwrap();
        std::fs::write(folder.join("fingerprint/lib-dep"), "0000000000000000").unwrap();
        std::fs::write(
            folder.join("fingerprint/lib-dep.json"),
            format!("{{\"rustc\": 1, \"features\": \"{features}\"}}"),
        )
        .unwrap();
        crate::testing::fill(&folder.join(format!("out/libdep-{hash}.rlib")), 1);
        used_hours_ago(&folder, "dep", hours);
        folder
    }

    fn prune_with(scratch: &crate::testing::Scratch, target: &Path, ages: &Ages) {
        prune(
            &scratch.with_lsof(),
            ages,
            Run::Real,
            std::slice::from_ref(&target.to_path_buf()),
            &Changed::default(),
        )
        .unwrap();
    }

    /// Under the floor's rule, the copies of one thing beyond the two most
    /// recently used go once no build used them for the rule's hours; the two
    /// newest stay however old, and copies of another thing (other features)
    /// are counted apart. Without the rule none of them goes, since none is
    /// days old.
    #[test]
    fn the_floors_rule_deletes_the_older_copies_beyond_the_newest_two() {
        let scratch = crate::testing::Scratch::new("prune-cramped");
        let target = scratch.dir.join("target");
        let a = copy_used(&target, "aaaaaaaaaaaaaaaa", "x", 10);
        let b = copy_used(&target, "bbbbbbbbbbbbbbbb", "x", 9);
        let c = copy_used(&target, "cccccccccccccccc", "x", 5);
        let d = copy_used(&target, "dddddddddddddddd", "x", 1);
        let other = copy_used(&target, "eeeeeeeeeeeeeeee", "y", 20);
        prune_with(&scratch, &target, &Ages::new(3, 100_000));
        for folder in [&a, &b, &c, &d, &other] {
            assert!(folder.exists(), "{} went with no rule", folder.display());
        }
        prune_with(&scratch, &target, &Ages::new(3, 100_000).cramped(2, 3));
        assert!(!a.exists() && !b.exists(), "the older copies stay");
        assert!(c.exists(), "the second newest copy goes");
        assert!(d.exists(), "the newest copy goes");
        assert!(other.exists(), "the only copy of its thing goes");
    }

    /// A copy used inside the rule's hours stays whatever its rank, and a
    /// file in deps that no fingerprint names goes once nothing wrote it for
    /// the rule's hours.
    #[test]
    fn the_floors_rule_keeps_recent_copies_and_deletes_orphans() {
        let scratch = crate::testing::Scratch::new("prune-cramped-recent");
        let target = scratch.dir.join("target");
        let kept: Vec<PathBuf> = ["a", "b", "c", "d"]
            .iter()
            .map(|h| copy_used(&target, &h.repeat(16), "x", 1))
            .collect();
        // A profile folder with a .fingerprint folder is in the shared layout,
        // whose deps folder holds each unit's files.
        std::fs::create_dir_all(target.join("debug/.fingerprint")).unwrap();
        let deps = target.join("debug/deps");
        let old = deps.join("libgone-ffffffffffffffff.rlib");
        let new = deps.join("libfresh-0123456789abcdef.rlib");
        for file in [&old, &new] {
            crate::testing::fill(file, 1);
        }
        std::fs::File::options()
            .read(true)
            .open(&old)
            .unwrap()
            .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(5 * 3600))
            .unwrap();
        prune_with(&scratch, &target, &Ages::new(3, 100_000).cramped(2, 3));
        for folder in &kept {
            assert!(folder.exists(), "{} went", folder.display());
        }
        assert!(!old.exists(), "a file no fingerprint names stays");
        assert!(new.exists(), "a file written lately goes");
    }

    /// A copy the floor's rule would delete for its age and rank stays when a
    /// unit that stays, built against it, names its fingerprint: the old
    /// output is the current one.
    #[test]
    fn the_floors_rule_keeps_an_old_copy_that_a_unit_that_stays_was_built_against() {
        let scratch = crate::testing::Scratch::new("prune-cramped-dependency");
        let target = scratch.dir.join("target");
        let old = copy_used(&target, "aaaaaaaaaaaaaaaa", "x", 10);
        let beyond = copy_used(&target, "bbbbbbbbbbbbbbbb", "x", 9);
        copy_used(&target, "cccccccccccccccc", "x", 2);
        copy_used(&target, "dddddddddddddddd", "x", 1);
        // The oldest copy's fingerprint is the number 2, and a library used an
        // hour ago was built against it.
        std::fs::write(old.join("fingerprint/lib-dep"), "0200000000000000").unwrap();
        let library = target.join("debug/build/app/eeeeeeeeeeeeeeee");
        std::fs::create_dir_all(library.join("fingerprint")).unwrap();
        std::fs::write(library.join("fingerprint/lib-app"), "0300000000000000").unwrap();
        std::fs::write(
            library.join("fingerprint/lib-app.json"),
            "{\"rustc\": 1, \"features\": \"z\", \"deps\": [[1, \"dep\", false, 2]]}",
        )
        .unwrap();
        crate::testing::fill(&library.join("out/libapp-eeeeeeeeeeeeeeee.rlib"), 1);
        used_hours_ago(&library, "app", 1);
        // Ten hours ago is the oldest of the thing's four copies, so the rule
        // alone would delete it: rewriting its fingerprint above changed its
        // time.
        used_hours_ago(&old, "dep", 10);
        prune_with(&scratch, &target, &Ages::new(3, 100_000).cramped(2, 3));
        assert!(
            old.exists(),
            "a copy a unit that stays was built against went"
        );
        assert!(!beyond.exists(), "a copy nothing was built against stays");
    }

    #[test]
    fn truthiness() {
        assert!(!truthy(&Value::Object(Default::default())));
        assert!(truthy(&serde_json::json!({"a": 1})));
    }
}
