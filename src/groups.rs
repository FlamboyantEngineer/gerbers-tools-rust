//! Group fabrication files by manifest and board name, without opening artwork.

use crate::{
    Error, InputFile, JobProblem, SetOptions, SetRead, SetReader, SourceBytes, counted,
    job::{self, Job, JobFile},
    layers::{
        NAME_SEPARATORS as SEP, altium_layer, is_board_image_extension, is_drill_extension,
        is_gerber_extension, is_job_extension, is_netlist_extension, split_words,
    },
    source::with_file,
};
use ecad_model::files::{Loaded, SourceFiles, Tracked};
use ecad_model::{Design, Diagnostic};
#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};

/// One board's ordered fabrication sources, with their paths as the caller spells them.
/// [`group_files`] makes them; give one to [`open_group`], or load [`GerberGroup::documents`] in
/// order and give them to [`read_group`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct GerberGroup {
    /// Manifest or first loose layer.
    pub path: String,
    /// Board stem, or folder for mixed generic layer names.
    pub name: String,
    /// The manifest, if present, followed by artwork and drills.
    pub documents: Vec<String>,
}

fn folder(path: &str) -> &str {
    match path.rsplit_once('/') {
        Some(("", _)) => "/",
        Some((dir, _)) => dir,
        None => "",
    }
}
fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}
fn ext(path: &str) -> &str {
    file_name(path).rsplit_once('.').map_or("", |(_, e)| e)
}
fn is_job(path: &str) -> bool {
    is_job_extension(ext(path))
}
fn is_netlist(path: &str) -> bool {
    is_netlist_extension(ext(path))
}

/// Files that can form a group without a job or any neighbouring artwork.
fn is_fabrication(path: &str) -> bool {
    let e = ext(path);
    !e.eq_ignore_ascii_case("txt")
        && (is_gerber_extension(e) || is_netlist_extension(e) || is_drill_extension(e))
}

fn parts(path: &str) -> impl DoubleEndedIterator<Item = &str> {
    path.split(['/', '\\']).filter(|p| !matches!(*p, "" | "."))
}

/// A path with `/` between its folders and without empty and `.` parts, so that every spelling of
/// it is the same.
fn plain(path: &str) -> Cow<'_, str> {
    let relative = path.strip_prefix('/').unwrap_or(path);
    if !path.contains('\\') && relative.split('/').all(|p| !matches!(p, "" | ".")) {
        return Cow::Borrowed(path);
    }
    let mut name = String::with_capacity(path.len());
    if path.starts_with(['/', '\\']) {
        name.push('/');
    }
    let mut parts = parts(path);
    if let Some(first) = parts.next() {
        name.push_str(first);
        for part in parts {
            name.push('/');
            name.push_str(part);
        }
    }
    Cow::Owned(name)
}

fn digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

/// `name` without a trailing layer-pair suffix of a blind or buried drill file: KiCad's
/// `-front-in1`, `-in1-in2`, `-in2-back` (or `-front-back`), or Allegro's `-1-2`.
fn strip_layer_pair(name: &str) -> &str {
    let pair_token = |t: &str| {
        let t = t.to_ascii_lowercase();
        matches!(t.as_str(), "front" | "back")
            || digits(&t)
            || t.strip_prefix("in").is_some_and(digits)
    };
    name.rsplit_once(SEP)
        .filter(|(_, b)| pair_token(b))
        .and_then(|(head, _)| head.rsplit_once(SEP))
        .filter(|(base, a)| !base.is_empty() && pair_token(a))
        .map_or(name, |(base, _)| base)
}

/// `stem` without the end that KiCad gives the files about closed vias: `-filling-front-back`,
/// `-capping-in1-in2`, `-plugging-front`, `-covering-back` or `-tenting-front`. `None` when it
/// has no such end.
fn strip_via_work(stem: &str) -> Option<&str> {
    let works = |name: &str, known: &[&str]| -> Option<usize> {
        let (head, last) = name.rsplit_once(SEP).unwrap_or(("", name));
        known
            .iter()
            .any(|k| last.eq_ignore_ascii_case(k))
            .then_some(head.len())
    };
    let pair = strip_layer_pair(stem);
    let end = if pair.len() < stem.len() {
        works(pair, &["filling", "capping"])
    } else {
        None
    };
    let end = end.or_else(|| {
        let (name, side) = stem.rsplit_once(SEP)?;
        let sided = side.eq_ignore_ascii_case("front") || side.eq_ignore_ascii_case("back");
        works(name, &["plugging", "covering", "tenting"]).filter(|_| sided)
    })?;
    stem.get(..end)
}

/// Whether `path` is a drill file or a drill map: an Excellon extension, or Gerber artwork
/// named like KiCad's Gerber drill files (`-drl.gbr`) and drill maps (`-drl_map.gbr`).
fn is_drill_like(path: &str) -> bool {
    if is_drill_extension(ext(path)) {
        return true;
    }
    let file = file_name(path).to_ascii_lowercase();
    let stem = file.rsplit_once('.').map_or(file.as_str(), |(s, _)| s);
    is_gerber_extension(ext(path))
        && (file.contains("drl_map")
            || file.contains("drl-map")
            || stem.rsplit_once(SEP).is_some_and(|(_, last)| last == "drl"))
}

/// Whether `path` is a drill file: an Excellon extension, or a KiCad Gerber drill file
/// (`<board>-PTH-drl.gbr`).
fn is_drill_file(path: &str) -> bool {
    is_drill_extension(ext(path))
        || is_drill_like(path) && {
            let file = file_name(path).to_ascii_lowercase();
            !(file.contains("drl_map") || file.contains("drl-map"))
        }
}

/// The names a file may have its board under, the longest first and never none. A drill file
/// can end in several words that are no part of the name (`amp-PTH-1-2`,
/// `amp-RoundHoles-Plated`), or in digits that are (`amp_1_2`): the artwork beside it decides.
/// The name is empty when nothing but a layer is named (`copper_top`, `drill_1_16`).
fn board_names(path: &str) -> impl Iterator<Item = &str> {
    const REPORT: &str = "Fabrication Testpoint Report for ";
    let file = file_name(path);
    let (stem, extension) = file.rsplit_once('.').unwrap_or((file, ""));
    let netlist = is_netlist_extension(extension);
    let report = stem
        .split_at_checked(REPORT.len())
        .and_then(|(prefix, board)| {
            (netlist && prefix.eq_ignore_ascii_case(REPORT) && !board.is_empty()).then_some(board)
        });
    let first = report.unwrap_or_else(|| board_name_of_layer(stem, extension, netlist));
    // A suffix such as -PTH may be part of the board name itself. A test
    // report already gives the full board name after its prefix.
    let exact = (stem != first && report.is_none() && (netlist || is_drill_extension(extension)))
        .then_some(stem);
    let drill = is_drill_like(path);
    let shorter = std::iter::successors(Some(first), move |&name| {
        if !drill {
            return None;
        }
        let pair = strip_layer_pair(name);
        let next = if pair == name {
            strip_drill_word(name)
        } else {
            pair
        };
        (next != name).then_some(next)
    });
    exact.into_iter().chain(shorter)
}

/// `name` without a last word that says what a drill file holds.
fn strip_drill_word(name: &str) -> &str {
    let (head, last) = name.rsplit_once(SEP).unwrap_or(("", name));
    let last = last.to_ascii_lowercase();
    match last.as_str() {
        // `non-plated`, `NON-PTH`.
        "pth" | "plated" | "platedholes" => match head.rsplit_once(SEP) {
            Some((s, k)) if k.eq_ignore_ascii_case("non") => s,
            _ if head.eq_ignore_ascii_case("non") => "",
            _ => head,
        },
        "npth" | "nonplated" | "unplated" | "nonplatedholes" | "drl" | "drill" | "drills"
        | "holes" | "roundholes" | "slotholes" => head,
        _ => name,
    }
}

/// The board name of a file that is not matched against artwork.
fn board_name(path: &str) -> &str {
    board_names(path).last().unwrap_or_default()
}

/// The board names of artwork (not drill files or maps) by folder, lowercase.
fn artwork_names<'a>(paths: impl Iterator<Item = &'a str>) -> BTreeSet<(&'a str, String)> {
    paths
        .filter(|p| is_gerber_extension(ext(p)) && !is_drill_like(p))
        .map(|p| (folder(p), board_name(p).to_lowercase()))
        .collect()
}

/// The first of a file's [`board_names`] that `known` accepts, given in lower case, else the
/// shortest.
fn matched_name(path: &str, known: impl Fn(&str) -> bool) -> &str {
    let mut names = board_names(path);
    let mut name = names.next().unwrap_or_default();
    for shorter in names {
        if known(&name.to_lowercase()) {
            break;
        }
        name = shorter;
    }
    name
}

/// The file name without the last part that names a layer; empty when the whole name does.
// KiCad exports both canonical layer names and newer display names.
fn board_name_of_layer<'a>(stem: &'a str, extension: &str, netlist: bool) -> &'a str {
    if extension.eq_ignore_ascii_case("gbr")
        && let Some((board, _)) = altium_layer(stem)
    {
        return board;
    }
    let is_layer = !is_job_extension(extension) && !netlist;
    if is_layer && let Some((board, _)) = split_words(stem) {
        return board;
    }
    if is_layer && let Some(board) = strip_via_work(stem) {
        return board;
    }
    let Some((head, last)) = stem.rsplit_once(SEP).filter(|(s, _)| !s.is_empty()) else {
        let generic = matches!(
            stem.to_ascii_lowercase().as_str(),
            "outline" | "profile" | "margin"
        );
        // Beside `profile.gbr`, a board can be called so (`profile.gtl`).
        return if is_layer && generic && !is_board_image_extension(extension) {
            ""
        } else {
            stem
        };
    };
    let last = last.to_ascii_lowercase();
    if is_job_extension(extension) {
        return if last == "job" { head } else { stem };
    }
    if last == "drl" {
        // KiCad's Gerber drill files: `<board>-PTH-drl`, `<board>-NPTH-drl`, or a layer pair.
        return head;
    }
    if matches!(
        last.as_str(),
        "margin" | "outline" | "profile" | "top" | "bottom" | "bot"
    ) {
        return head;
    }
    let shorter = strip_drill_word(stem);
    if shorter != stem {
        // A copper or mask extension already tells us what layer this is.
        return if is_board_image_extension(extension) {
            stem
        } else {
            shorter
        };
    }
    let Some((base, prev)) = head.rsplit_once(SEP).filter(|(s, _)| !s.is_empty()) else {
        return stem;
    };
    let prev = prev.to_ascii_lowercase();
    let layer = matches!(prev.as_str(), "f" | "b") || prev.strip_prefix("in").is_some_and(digits);
    match (prev.as_str(), last.as_str()) {
        (
            _,
            "cu" | "mask" | "paste" | "silk" | "silks" | "silkscreen" | "fab" | "crtyd"
            | "courtyard" | "adhes" | "adhesive",
        ) if layer => base,
        ("edge", "cuts")
        | ("drl", "map")
        | ("user", "drawings" | "comments" | "eco1" | "eco2")
        | ("dwgs" | "cmts" | "eco1" | "eco2", "user") => base,
        ("user", n) if digits(n) => base,
        _ => stem,
    }
}

// Never open arbitrary manifest references. Resolve against supplied files,
// accepting a case-insensitive match only when unambiguous.
#[derive(Default)]
struct Sources<'a> {
    artwork: BTreeSet<(&'a str, String)>,
    paths: BTreeSet<&'a str>,
    /// A job can name any extension. Remember the first spelling's position for opening it.
    all: BTreeMap<&'a str, usize>,
    folded: BTreeMap<String, Option<&'a str>>,
    // Altium puts the drill and test report beside the Gerber directory.
    companion_dirs: BTreeMap<&'a str, &'a str>,
}
impl<'a> Sources<'a> {
    fn new(
        paths: impl Iterator<Item = &'a str> + Clone,
        with_jobs: bool,
        allow_text_drill: impl Fn(&str) -> bool,
    ) -> Self {
        let mut sources = Self::default();
        let artwork = artwork_names(paths.clone());
        let mut gerbers = BTreeMap::new();
        for &(dir, ref name) in &artwork {
            if file_name(dir).eq_ignore_ascii_case("Gerber") {
                gerbers
                    .entry((folder(dir), name.as_str()))
                    .and_modify(|d| *d = None)
                    .or_insert(Some(dir));
            }
        }
        for path in paths.clone() {
            let dir = folder(path);
            let sub = file_name(dir);
            let drill = sub.eq_ignore_ascii_case("NC Drill") && is_drill_extension(ext(path));
            let report = sub.eq_ignore_ascii_case("Test Points") && is_netlist(path);
            if !drill && !report {
                continue;
            }
            let beside = |name: &str| gerbers.contains_key(&(folder(dir), name));
            let name = matched_name(path, beside).to_lowercase();
            if let Some(&Some(dest)) = gerbers.get(&(folder(dir), name.as_str()))
                && !artwork.contains(&(dir, name))
            {
                sources.companion_dirs.insert(path, dest);
            }
        }
        let is_source = |p: &str| {
            let e = ext(p);
            is_fabrication(p)
                || e.eq_ignore_ascii_case("txt")
                    && (sources.companion_dirs.contains_key(p)
                        || board_names(p).any(|n| artwork.contains(&(folder(p), n.to_lowercase()))))
                    && allow_text_drill(p)
        };
        for (at, path) in paths.enumerate().filter(|(_, p)| !is_job(p)) {
            if with_jobs && let Entry::Vacant(place) = sources.all.entry(path) {
                place.insert(at);
                sources
                    .folded
                    .entry(path.to_lowercase())
                    .and_modify(|p| *p = None)
                    .or_insert(Some(path));
            }
            if is_source(path) {
                sources.paths.insert(path);
            }
        }
        sources.artwork = artwork;
        sources
    }
    /// The board a file belongs to, in lower case: for a drill file the longest of its names
    /// that artwork in its folder has.
    fn key(&self, path: &'a str) -> String {
        self.name(path).to_lowercase()
    }
    fn name(&self, path: &'a str) -> &'a str {
        let dir = self.directory(path);
        matched_name(path, |n| self.artwork.contains(&(dir, n.to_owned())))
    }
    /// Altium's matched siblings participate in job discovery and loading
    /// exactly like companion files inside the Gerber directory.
    fn directory(&self, path: &'a str) -> &'a str {
        self.companion_dirs
            .get(path)
            .copied()
            .unwrap_or_else(|| folder(path))
    }
    /// The file at a path that a job names. One that is `described` (by a file function) may have
    /// any extension; else it must be one of a fabrication file.
    fn find(&self, path: &str, described: bool) -> Option<&'a str> {
        self.all
            .get_key_value(path)
            .map(|(&p, _)| p)
            .or_else(|| self.folded.get(&path.to_lowercase()).copied().flatten())
            .filter(|p| described || self.paths.contains(p))
    }
}

/// The path that `reference` leads to from the folder of `job`; `None` when it is absolute or
/// leaves the root.
fn locate(job: &str, reference: &str) -> Option<String> {
    if reference.starts_with(['/', '\\']) || reference.contains([':', '\0']) {
        return None;
    }
    let root = if job.starts_with('/') { "/" } else { "" };
    let mut parts: Vec<&str> = folder(job).split('/').filter(|p| !p.is_empty()).collect();
    for part in reference.split(['/', '\\']) {
        match part {
            "" | "." => (),
            ".." => {
                // Neither a drive nor a folder above the root has one that is known.
                parts.pop().filter(|p| *p != ".." && !p.ends_with(':'))?;
            }
            _ => parts.push(part),
        }
    }
    Some(format!("{root}{}", parts.join("/")))
}

/// A file that a job lists and that is not there.
struct Missing {
    /// Where it should be; `None` when the job may not name a file there.
    path: Option<String>,
    /// The path in the job file.
    reference: String,
    function: Option<String>,
}

struct Manifest<'a> {
    paths: Vec<&'a str>,
    entries: BTreeMap<&'a str, JobFile>,
    missing: Vec<Missing>,
    job: Job,
}

fn manifest<'a>(path: &str, bytes: &[u8], sources: &Sources<'a>) -> Result<Manifest<'a>, Error> {
    let problem = |problem| Error::Manifest {
        path: path.to_owned(),
        problem,
    };
    let mut job = job::read(bytes).map_err(problem)?;
    let mut paths = Vec::new();
    let mut entries = BTreeMap::new();
    let mut missing = Vec::new();
    let mut named = BTreeSet::new();
    for entry in std::mem::take(&mut job.files) {
        let described = entry.function.is_some();
        let place = locate(path, &entry.path);
        let found = place.as_ref().and_then(|p| sources.find(p, described));
        if let Some(found) = found {
            if entries.insert(found, entry).is_none() {
                paths.push(found);
            }
            continue;
        }
        // Another document that the job lists, such as a readme, is not looked for.
        if !is_job(&entry.path) && (described || is_fabrication(&entry.path)) {
            let key = place.clone().unwrap_or_else(|| entry.path.clone());
            if named.insert(key) {
                missing.push(Missing {
                    path: place,
                    reference: entry.path,
                    function: entry.function,
                });
            }
        }
    }
    if paths.is_empty() {
        return Err(problem(JobProblem::NoFilesPresent));
    }
    Ok(Manifest {
        paths,
        entries,
        missing,
        job,
    })
}

/// The jobs in one folder, indexed by board name, and the extra files of each.
#[derive(Default)]
struct Companions<'a> {
    jobs: usize,
    listed_netlist: bool,
    owners: BTreeMap<String, BTreeSet<&'a str>>,
    drills: BTreeMap<&'a str, Vec<&'a str>>,
    netlists: BTreeMap<&'a str, Vec<&'a str>>,
    /// The sole netlist, when no other job or loose artwork could own it.
    fallback: Option<&'a str>,
}

impl<'a> Companions<'a> {
    /// A job can name its board even when the layers live in another folder.
    /// Collect every job's names before matching a drill or netlist.
    fn register(&mut self, sources: &Sources<'a>, job: &'a str, listed: Option<&Manifest<'a>>) {
        self.jobs += 1;
        let Some(listed) = listed else {
            return;
        };
        self.listed_netlist |= listed.paths.iter().any(|p| is_netlist(p))
            || listed.missing.iter().any(|m| is_netlist(&m.reference));
        let name = board_name(job).to_lowercase();
        for name in std::iter::once(name).chain(listed.paths.iter().map(|p| sources.key(p))) {
            self.owners.entry(name).or_default().insert(job);
        }
    }

    /// Assign each unlisted file to the jobs matching its longest known
    /// name. The input is in path order within each folder.
    fn index(&mut self, sources: &Sources<'a>, files: impl Iterator<Item = &'a str>) {
        let mut sole = self.jobs == 1 && !self.listed_netlist;
        for path in files {
            let netlist = is_netlist(path);
            let list = if netlist {
                sole &= self.fallback.is_none();
                self.fallback = Some(path);
                &mut self.netlists
            } else if is_drill_file(path) {
                &mut self.drills
            } else {
                if is_gerber_extension(ext(path)) && !is_drill_like(path) {
                    sole = false;
                }
                continue;
            };
            let dir = sources.directory(path);
            let name = matched_name(path, |n| {
                self.owners.contains_key(n) || sources.artwork.contains(&(dir, n.to_owned()))
            });
            if let Some(jobs) = self.owners.get(&name.to_lowercase()) {
                for &job in jobs {
                    list.entry(job).or_default().push(path);
                }
            } else if !netlist {
                // A loose drill set could own the stray netlist too.
                sole = false;
            }
        }
        if !sole {
            self.fallback = None;
        }
    }

    fn take(&mut self, job: &str) -> Vec<&'a str> {
        let mut found = self.drills.remove(job).unwrap_or_default();
        if let Some(netlists) = self.netlists.remove(job) {
            found.extend(netlists);
        } else {
            found.extend(self.fallback);
        }
        found
    }
}

/// Discovers jobs and loose sets among paths, which may be relative or absolute and have `/` or `\\`
/// between folders. The groups give them back as they were spelled. Of the files, only job files
/// are read, from `source`. Broken jobs are kept individually, so [`open_group`] reports their
/// errors. Jobs can share artwork.
///
/// ```
/// use gerber_tools::group_files;
///
/// let paths = ["out/amp-F_Cu.gbr", "out/amp-PTH.drl", "out/psu-F_Cu.gbr", "out/psu-B_Cu.gbr"];
/// let groups = group_files(&paths, &mut |job: &str| std::fs::read(job).map(Some));
/// assert_eq!(groups[0].name, "amp");
/// assert_eq!(groups[0].documents, ["out/amp-F_Cu.gbr", "out/amp-PTH.drl"]);
/// assert_eq!(groups[1].name, "psu");
/// ```
pub fn group_files<P: AsRef<str>>(paths: &[P], source: &mut dyn SourceFiles) -> Vec<GerberGroup> {
    group_files_with(paths, source, |_| true)
}

/// Like [`group_files`], letting the caller rule out a known non-drill file
/// when a `.txt` name matches artwork. The predicate sees the original path.
/// An explicit file function in a job still takes precedence.
pub fn group_files_with<P: AsRef<str>>(
    paths: &[P],
    source: &mut dyn SourceFiles,
    allow_text_drill: impl Fn(&str) -> bool,
) -> Vec<GerberGroup> {
    // A manifest may name any file. Without one, leave unrelated paths out of the indexes.
    let names = || {
        paths
            .iter()
            .map(AsRef::as_ref)
            .map(|p| (p, parts(p).next_back().unwrap_or_default()))
    };
    let with_jobs = names().any(|(_, name)| is_job(name));
    let mut spelled: BTreeMap<Cow<'_, str>, &str> = BTreeMap::new();
    for (path, _) in names().filter(|(_, name)| with_jobs || is_fabrication(name)) {
        spelled.entry(plain(path)).or_insert(path);
    }
    if spelled.is_empty() {
        return Vec::new();
    }
    // Only artwork can make a loose .txt file a drill file.
    if !with_jobs && spelled.keys().any(|p| is_gerber_extension(ext(p))) {
        for (path, _) in names().filter(|(_, name)| ext(name).eq_ignore_ascii_case("txt")) {
            spelled.entry(plain(path)).or_insert(path);
        }
    }
    let sources = Sources::new(spelled.keys().map(AsRef::as_ref), with_jobs, |p| {
        allow_text_drill(spelled[p])
    });
    let mut groups = Vec::new();
    let mut claimed = BTreeSet::new();
    let mut jobs = Vec::new();
    let mut companions: BTreeMap<&str, Companions<'_>> = BTreeMap::new();
    for (path, original) in spelled.iter().filter(|(p, _)| is_job(p)) {
        let path = path.as_ref();
        // Why a job cannot be read is told when it is opened.
        let listed = with_file(source, original, |bytes| manifest(path, bytes, &sources))
            .ok()
            .and_then(Result::ok);
        companions
            .entry(folder(path))
            .or_default()
            .register(&sources, path, listed.as_ref());
        let layers = listed.map_or_else(Vec::new, |m| m.paths);
        claimed.extend(layers.iter().copied());
        jobs.push((path, layers));
    }
    let mut folders: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for &path in sources.paths.difference(&claimed) {
        let dir = sources.directory(path);
        folders.entry(dir).or_default().push(path);
    }
    for (&dir, files) in &mut companions {
        if let Some(loose) = folders.get(dir) {
            files.index(&sources, loose.iter().copied());
        }
    }
    for (job, mut layers) in jobs {
        if !layers.is_empty()
            && let Some(files) = companions.get_mut(folder(job))
        {
            let found = files.take(job);
            claimed.extend(found.iter().copied());
            layers.extend(found);
        }
        groups.push(GerberGroup {
            path: job.to_owned(),
            name: board_name(job).to_owned(),
            documents: std::iter::once(job)
                .chain(layers)
                .map(str::to_owned)
                .collect(),
        });
    }
    for (dir, mut loose) in folders {
        loose.retain(|p| !claimed.contains(p));
        if loose.is_empty() {
            continue;
        }
        // Netlists join the set of the same name, or the only set in the folder.
        let (mut netlists, mut loose): (Vec<&str>, Vec<&str>) =
            loose.into_iter().partition(|p| is_netlist(p));
        if loose.is_empty() {
            // With no artwork the netlists form groups of their own.
            std::mem::swap(&mut loose, &mut netlists);
        }
        let mut stems: BTreeMap<String, Vec<&str>> = BTreeMap::new();
        for &path in &loose {
            stems.entry(sources.key(path)).or_default().push(path);
        }
        // Files named after their layer only (top.gtl, copper_top.gbr) are of no board in
        // particular. They share a view with the rest until the exports identify more than one
        // multi-file board.
        let boards = stems.iter().filter(|(n, _)| !n.is_empty());
        let split = boards.filter(|(_, g)| g.len() > 1).count() > 1;
        // Where the set of each name is, for the netlists.
        let mut set_of: BTreeMap<String, usize> = BTreeMap::new();
        let mut sets: Vec<(bool, Vec<&str>)> = Vec::new();
        if split {
            for (name, files) in stems {
                let mixed = name.is_empty() && files.len() > 1;
                set_of.insert(name, sets.len());
                sets.push((mixed, files));
            }
        } else {
            let nameless = stems.get("").is_some_and(|g| g.len() > 1);
            sets.push((stems.len() > 1 || nameless, loose));
            set_of.extend(stems.into_keys().map(|name| (name, 0)));
        }
        for n in netlists {
            let name = sources.key(n);
            let set = set_of
                .get(&name)
                .copied()
                .or((sets.len() == 1 && !companions.contains_key(dir)).then_some(0));
            let set = set.unwrap_or(sets.len());
            if set == sets.len() {
                sets.push((false, Vec::new()));
            }
            sets[set].1.push(n);
            set_of.entry(name).or_insert(set);
        }
        for (mixed, files) in sets {
            let name = match sources.name(files[0]) {
                _ if mixed && matches!(dir, "" | "/") => "Gerbers",
                _ if mixed => file_name(dir),
                "" => file_name(files[0])
                    .rsplit_once('.')
                    .map_or(file_name(files[0]), |(stem, _)| stem),
                name => name,
            };
            groups.push(GerberGroup {
                path: files[0].to_owned(),
                name: name.to_owned(),
                documents: files.into_iter().map(str::to_owned).collect(),
            });
        }
    }
    for group in &mut groups {
        for path in std::iter::once(&mut group.path).chain(&mut group.documents) {
            if let Some(original) = spelled.get(path.as_str()) {
                (*original).clone_into(path);
            }
        }
    }
    groups.sort_by(|a, b| a.path.cmp(&b.path));
    groups
}

/// Reads one [`GerberGroup`] whose documents are in memory, in their order.
/// A job file must come first. X2 attributes take precedence over manifest file functions.
///
/// ```
/// use gerber_tools::{SourceFile, read_group};
///
/// let job = r#"{"GeneralSpecs": {"BoardThickness": 0.8}, "FilesAttributes": [
///     {"Path": "top.gbr", "FileFunction": "Copper,L1,Top"}]}"#;
/// let design = read_group(&[
///     SourceFile { name: "amp.gbrjob", text: job },
///     SourceFile { name: "top.gbr", text: "%FSLAX46Y46*%%MOMM*%M02*" },
/// ])?;
/// assert_eq!(design.board.unwrap().thickness, 800_000);
/// # Ok::<(), gerber_tools::Error>(())
/// ```
///
/// # Errors
///
/// Returns an error for no files, a second job, malformed JSON, or a job none of whose layers
/// is among the files.
pub fn read_group<'a, F>(files: &[F]) -> Result<Design, Error>
where
    F: Copy + Into<SourceBytes<'a>>,
{
    // A job can list its layers in any order. The plan already has their
    // original indices, including the first spelling of an aliased file.
    let files: Vec<SourceBytes<'_>> = files.iter().copied().map(Into::into).collect();
    let paths: Vec<_> = files.iter().map(|f| plain(f.name)).collect();
    let first = files.first().map(|f| f.data).unwrap_or_default();
    let plan = plan(&paths, first)?;
    let options = SetOptions::default();
    let mut set = SetReader::new(plan.name, &options);
    for file in &plan.files {
        let source = files[file.at];
        file.add(&mut set, source.name, source.data);
    }
    Ok(plan.finish(set).design)
}

/// Reads one [`GerberGroup`] from a source of files. Its documents are read one after another,
/// and none is kept, so a large set takes no more memory than its largest file.
///
/// A document that is missing or cannot be read is left out with an error diagnostic, and a file
/// that only the job file names with a warning.
///
/// ```
/// use std::collections::BTreeMap;
/// use gerber_tools::{group_files, open_group};
///
/// let mut files = BTreeMap::from([
///     ("fab/amp.gtl".to_owned(), b"%FSLAX46Y46*%%MOMM*%M02*".to_vec()),
///     ("fab/amp.gbl".to_owned(), b"%FSLAX46Y46*%%MOMM*%M02*".to_vec()),
/// ]);
/// let paths: Vec<String> = files.keys().cloned().collect();
/// let groups = group_files(&paths, &mut files);
/// let opened = open_group(&groups[0], &mut files)?;
/// assert_eq!(opened.read, paths);
/// assert_eq!(opened.design.board.unwrap().copper_layer_count, 2);
/// # Ok::<(), gerber_tools::Error>(())
/// ```
///
/// # Errors
///
/// As [`read_group`], and when the job file or every document is missing or cannot be read.
pub fn open_group(group: &GerberGroup, source: &mut dyn SourceFiles) -> Result<Loaded, Error> {
    open_group_with(group, source, &SetOptions::default()).map(Loaded::from)
}

/// [`open_group`] with what the caller knows about the files, by their paths in
/// [`GerberGroup::documents`]. The result also tells what each file was read as, and has the
/// records of the netlists.
///
/// # Errors
///
/// As [`open_group`].
pub fn open_group_with(
    group: &GerberGroup,
    source: &mut dyn SourceFiles,
    options: &SetOptions,
) -> Result<SetRead, Error> {
    let mut source = Tracked::new(source);
    let documents = &group.documents;
    let paths: Vec<_> = documents.iter().map(|p| plain(p)).collect();
    let plan = match paths.first() {
        Some(first) if is_job(first) => {
            with_file(&mut source, &documents[0], |job| plan(&paths, job))?
        }
        _ => plan(&paths, &[]),
    }?;
    let mut set = SetReader::new(plan.name, options);
    let mut failed = Vec::new();
    for file in &plan.files {
        let path = documents[file.at].as_str();
        let read = with_file(&mut source, path, |data| file.add(&mut set, path, data));
        failed.extend(read.err());
    }
    if failed.len() == plan.files.len() {
        return Err(Error::Unreadable(failed));
    }
    let mut set = plan.finish(set);
    set.design
        .diagnostics
        .extend(failed.into_iter().map(|fault| {
            Diagnostic::error("gerber.layers.unreadable-file", fault.to_string())
                .in_file(fault.path)
        }));
    let Loaded {
        design,
        read,
        mut missing,
        ..
    } = source.loaded(set.design);
    missing.extend(plan.missing.into_iter().filter_map(|m| m.path));
    missing.sort();
    missing.dedup();
    Ok(SetRead {
        design,
        read,
        missing,
        ..set
    })
}

/// Most files that a job lists and that are missing to name; the last one counts the rest.
const MAX_MISSING: usize = 8;

fn report_missing(diagnostics: &mut Vec<Diagnostic>, job: &str, missing: &[Missing]) {
    for (k, file) in missing.iter().take(MAX_MISSING).enumerate() {
        let mut text = format!("{job}: {}", file.reference);
        if let Some(function) = &file.function {
            text = format!("{text} ({})", crate::shown(function));
        }
        text.push_str(" is listed, but not among the files");
        let more = missing.len().saturating_sub(MAX_MISSING);
        let note = |text| {
            let path = file.path.as_ref().unwrap_or(&file.reference);
            Diagnostic::warning("gerber.layers.missing-file", text).in_file(path)
        };
        diagnostics.push(if more > 0 && k + 1 == MAX_MISSING {
            note(format!("{text}; and {more} more of this kind")).times(counted(more + 1))
        } else {
            note(text)
        });
    }
}

/// One file of a [`Plan`].
struct Planned<'a> {
    /// The name that identifies it and stands in messages.
    name: &'a str,
    /// Its place in the group.
    at: usize,
    /// What the job file says about it.
    job: Option<JobFile>,
}

impl Planned<'_> {
    fn add<'a>(&'a self, set: &mut SetReader<'a>, path: &'a str, data: &[u8]) {
        let input = InputFile {
            name: self.name,
            path,
            job: self.job.as_ref(),
        };
        set.budget.allow(data.len());
        set.add(input, data);
    }
}

/// What of a group is read, in order.
struct Plan<'a> {
    name: &'a str,
    files: Vec<Planned<'a>>,
    missing: Vec<Missing>,
    job: Job,
}

impl Plan<'_> {
    fn finish(&self, set: SetReader<'_>) -> SetRead {
        let mut result = set.finish(&self.job);
        report_missing(&mut result.design.diagnostics, self.name, &self.missing);
        result
    }
}

/// Plans the reading of the documents `paths`. `first` is what the first one holds; only a job
/// file is looked into.
fn plan<'a>(paths: &'a [Cow<'_, str>], first: &[u8]) -> Result<Plan<'a>, Error> {
    let Some(head) = paths.first() else {
        return Err(Error::NoFiles);
    };
    if paths[1..].iter().any(|p| is_job(p)) {
        return Err(Error::MisplacedJob);
    }
    let name = file_name(head);
    if !is_job(head) {
        let files = paths.iter().enumerate().map(|(at, path)| Planned {
            name: file_name(path),
            at,
            job: None,
        });
        return Ok(Plan {
            name,
            files: files.collect(),
            missing: Vec::new(),
            job: Job::default(),
        });
    }
    let sources = Sources::new(paths.iter().map(AsRef::as_ref), true, |_| true);
    let mut listed = manifest(head, first, &sources)?;
    let unlisted = sources
        .paths
        .iter()
        .copied()
        .filter(|p| !listed.entries.contains_key(p) && sources.directory(p) == folder(head));
    let mut companions = Companions::default();
    companions.register(&sources, head, Some(&listed));
    companions.index(&sources, unlisted);
    listed.paths.extend(companions.take(head));
    let base = head.strip_suffix(name).unwrap_or("");
    let files = listed.paths.iter().map(|&path| Planned {
        name: path.strip_prefix(base).unwrap_or(path),
        at: sources.all[path],
        job: listed.entries.remove(path),
    });
    Ok(Plan {
        name,
        files: files.collect(),
        missing: listed.missing,
        job: listed.job,
    })
}
