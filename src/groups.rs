//! Group fabrication files by manifest and board name, without opening artwork.

use crate::{
    Error, SetBudget, SetReader, SourceBytes, SourceFile,
    layers::{
        NAME_SEPARATORS as SEP, altium_layer, from_words, is_board_image_extension,
        is_drill_extension, is_gerber_extension, is_job_extension, is_netlist_extension,
    },
    source::{Lent, with_file},
};
use ecad_model::files::{Loaded, SourceFiles, Tracked};
use ecad_model::{Design, Diagnostic, Layer};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// One board's ordered fabrication sources, relative to the workspace root. [`group_files`]
/// makes them; give one to [`open_group`], or load [`GerberGroup::documents`] in order and give
/// them to [`read_group_bytes`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GerberGroup {
    /// Manifest or first loose layer.
    pub path: String,
    /// Board stem, or folder for mixed generic layer names.
    pub name: String,
    /// The manifest, if present, followed by artwork and drills.
    pub documents: Vec<String>,
}

fn folder(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(dir, _)| dir)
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
fn valid_path(path: &str) -> bool {
    !path.contains([':', '\\', '\0'])
        && !path.split('/').any(|part| matches!(part, "" | "." | ".."))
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
fn board_names(path: &str) -> Vec<&str> {
    let first = board_name_of_layer(path);
    let mut names = vec![first];
    if is_drill_like(path) {
        let mut name = first;
        loop {
            let pair = strip_layer_pair(name);
            let shorter = if pair == name {
                strip_drill_word(name)
            } else {
                pair
            };
            if shorter == name {
                break;
            }
            names.push(shorter);
            name = shorter;
        }
    }
    names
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
    board_names(path).pop().unwrap_or_default()
}

/// The board names of artwork (not drill files or maps) by folder, lowercase.
fn artwork_names<'a>(paths: impl Iterator<Item = &'a str>) -> BTreeSet<(&'a str, String)> {
    paths
        .filter(|p| valid_path(p) && is_gerber_extension(ext(p)) && !is_drill_like(p))
        .map(|p| (folder(p), board_name(p).to_lowercase()))
        .collect()
}

/// The first of a file's [`board_names`] that `known` accepts, given in lower case, else the
/// shortest.
fn matched_name(path: &str, known: impl Fn(&str) -> bool) -> &str {
    let names = board_names(path);
    names
        .iter()
        .copied()
        .find(|n| known(&n.to_lowercase()))
        .or(names.last().copied())
        .unwrap_or_default()
}

/// The file name without the last part that names a layer; empty when the whole name does.
// KiCad exports both canonical layer names and newer display names.
fn board_name_of_layer(path: &str) -> &str {
    const REPORT: &str = "Fabrication Testpoint Report for ";
    let file = file_name(path);
    let stem = file.rsplit_once('.').map_or(file, |(s, _)| s);
    if ext(path).eq_ignore_ascii_case("gbr")
        && let Some((board, _)) = altium_layer(stem)
    {
        return board;
    }
    if is_netlist(path)
        && let Some((prefix, board)) = stem.split_at_checked(REPORT.len())
        && prefix.eq_ignore_ascii_case(REPORT)
        && !board.is_empty()
    {
        return board;
    }
    let is_layer = !is_job(path) && !is_netlist(path);
    if is_layer && from_words(stem).is_some() {
        return "";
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
        return if is_layer && generic && !is_board_image_extension(ext(path)) {
            ""
        } else {
            stem
        };
    };
    let last = last.to_ascii_lowercase();
    if is_job(path) {
        return if last == "job" { head } else { stem };
    }
    if is_layer && let Some(board) = strip_side_and_kind(head, &last) {
        return board;
    }
    if last == "drl" {
        // KiCad's Gerber drill files: `<board>-PTH-drl`, `<board>-NPTH-drl`, or a layer pair.
        return head
            .rsplit_once(SEP)
            .filter(|(s, k)| {
                !s.is_empty() && (k.eq_ignore_ascii_case("pth") || k.eq_ignore_ascii_case("npth"))
            })
            .map_or(head, |(s, _)| s);
    }
    if matches!(
        last.as_str(),
        "margin" | "outline" | "profile" | "top" | "bottom" | "bot"
    ) {
        return head;
    }
    let shorter = strip_drill_word(stem);
    if shorter != stem {
        return shorter;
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
        | ("user", "drawings" | "comments" | "eco1" | "eco2")
        | ("dwgs" | "cmts" | "eco1" | "eco2", "user") => base,
        ("user", n) if digits(n) => base,
        ("drl", "map") => base
            .rsplit_once(SEP)
            .filter(|(s, k)| {
                !s.is_empty() && (k.eq_ignore_ascii_case("pth") || k.eq_ignore_ascii_case("npth"))
            })
            .map_or(base, |(s, _)| s),
        _ => stem,
    }
}

/// The board in a name such as `amp_copper_top`, `amp_top_copper`, `amp_solder_mask_top` or
/// `amp-TopSilk`, split at its last word: what is left of the longest generic layer name at its
/// end. `None` when it ends in none.
fn strip_side_and_kind<'a>(head: &'a str, last: &str) -> Option<&'a str> {
    let mut tail = last.to_owned();
    let mut rest = head;
    // `board_outline` is not looked for: `my_board` may be the name before `outline`.
    let names_side = |tail: &str| from_words(tail).is_some_and(|l| l != Layer::BoardOutline);
    let mut found = names_side(&tail).then_some(rest);
    for _ in 0..2 {
        let Some((before, word)) = rest.rsplit_once(SEP).filter(|(s, _)| !s.is_empty()) else {
            break;
        };
        tail.insert_str(0, word);
        rest = before;
        if names_side(&tail) {
            found = Some(rest);
        }
    }
    found
}

// Never open arbitrary manifest references. Resolve against supplied files,
// accepting a case-insensitive match only when unambiguous.
#[derive(Default)]
struct Sources<'a> {
    artwork: BTreeSet<(&'a str, String)>,
    paths: BTreeSet<&'a str>,
    /// Every file that is not a job file, whatever its extension: a job may say what it is.
    all: BTreeSet<&'a str>,
    folded: BTreeMap<String, Option<&'a str>>,
    // Altium puts the drill and test report beside the Gerber directory.
    companion_dirs: BTreeMap<&'a str, &'a str>,
}
impl<'a> Sources<'a> {
    fn new(paths: impl Iterator<Item = &'a str> + Clone) -> Self {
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
        for path in paths.clone().filter(|p| valid_path(p)) {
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
            is_gerber_extension(e)
                || is_netlist(p)
                || is_drill_extension(e)
                    && (!e.eq_ignore_ascii_case("txt")
                        || sources.companion_dirs.contains_key(p)
                        || board_names(p)
                            .iter()
                            .any(|n| artwork.contains(&(folder(p), n.to_lowercase()))))
        };
        for path in paths.filter(|p| valid_path(p) && !is_job(p)) {
            if sources.all.insert(path) {
                sources
                    .folded
                    .entry(path.to_lowercase())
                    .and_modify(|p| *p = None)
                    .or_insert(Some(path));
                if is_source(path) {
                    sources.paths.insert(path);
                }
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
    /// The file a job names. One that is `described` (by a file function) may have any
    /// extension; else it must be one of a fabrication file.
    fn resolve(&self, job: &str, reference: &str, described: bool) -> Option<&'a str> {
        if reference.starts_with(['/', '\\']) || reference.contains([':', '\0']) {
            return None;
        }
        let mut parts = Vec::new();
        for part in folder(job).split('/').chain(reference.split(['/', '\\'])) {
            match part {
                "" | "." => (),
                ".." => {
                    parts.pop()?;
                }
                _ => parts.push(part),
            }
        }
        let path = parts.join("/");
        self.all
            .get(path.as_str())
            .copied()
            .or_else(|| self.folded.get(&path.to_lowercase()).copied().flatten())
            .filter(|p| described || self.paths.contains(p))
    }
}

struct Manifest<'a> {
    paths: Vec<&'a str>,
    functions: BTreeMap<&'a str, crate::JobEntry>,
    specs: crate::JobSpecs,
}

fn manifest<'a>(job: &str, bytes: &[u8], sources: &Sources<'a>) -> Result<Manifest<'a>, Error> {
    let value: Value = serde_json::from_str(&crate::warning::decode(bytes))
        .map_err(|_| Error::Manifest(format!("{job} must contain valid JSON")))?;
    let entries = value
        .get("FilesAttributes")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            Error::Manifest(format!(
                "{job} must list its fabrication layers in FilesAttributes"
            ))
        })?;
    let mut paths = Vec::new();
    let mut functions = BTreeMap::new();
    for item in entries {
        let described = item.get("FileFunction").is_some();
        let Some(path) = item
            .get("Path")
            .and_then(Value::as_str)
            .and_then(|p| sources.resolve(job, p, described))
        else {
            continue;
        };
        let polarity = item
            .get("FilePolarity")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let function = match item.get("FileFunction") {
            Some(Value::String(v)) => Some(v.clone()),
            Some(Value::Array(v)) => v
                .iter()
                .map(Value::as_str)
                .collect::<Option<Vec<_>>>()
                .map(|tokens| tokens.join(",")),
            _ => None,
        };
        if functions
            .insert(path, crate::JobEntry { function, polarity })
            .is_none()
        {
            paths.push(path);
        }
    }
    if paths.is_empty() {
        return Err(Error::Manifest(format!(
            "{job} has no available fabrication layers"
        )));
    }
    let general = value.get("GeneralSpecs");
    let specs = crate::JobSpecs {
        layer_count: general
            .and_then(|g| g.get("LayerNumber"))
            .and_then(Value::as_u64)
            .and_then(|n| u8::try_from(n).ok()),
        thickness: general
            .and_then(|g| g.get("BoardThickness"))
            .and_then(Value::as_f64)
            .filter(|t| t.is_finite() && *t > 0.0 && *t < 1000.0)
            .map(|t| (t * 1_000_000.0).round() as i64),
        finish: general
            .and_then(|g| g.get("Finish"))
            .and_then(Value::as_str)
            .filter(|f| !f.is_empty())
            .map(str::to_owned),
    };
    Ok(Manifest {
        paths,
        functions,
        specs,
    })
}

/// The files of one folder that a job may take besides those it lists, by board name in lower
/// case.
#[derive(Default)]
struct Companions<'a> {
    /// Drill files under each name they may have.
    drills: BTreeMap<String, Vec<&'a str>>,
    netlists: BTreeMap<String, Vec<&'a str>>,
    /// The netlist, when there is only one.
    only_netlist: Option<&'a str>,
    /// Artwork that no job lists.
    has_loose_artwork: bool,
}

impl<'a> Companions<'a> {
    /// `files` are those in the folder that no job lists.
    fn new(files: impl Iterator<Item = &'a str>) -> Self {
        let mut found = Self::default();
        let mut netlists = 0;
        for path in files {
            if is_netlist(path) {
                netlists += 1;
                found.only_netlist = (netlists == 1).then_some(path);
                found
                    .netlists
                    .entry(board_name(path).to_lowercase())
                    .or_default()
                    .push(path);
            }
            if is_drill_file(path) {
                for name in board_names(path) {
                    let list = found.drills.entry(name.to_lowercase()).or_default();
                    if list.last() != Some(&path) {
                        list.push(path);
                    }
                }
            }
            found.has_loose_artwork |= is_gerber_extension(ext(path)) && !is_drill_like(path);
        }
        found
    }

    /// The drill files, then the netlists of a job with these layers. KiCad commonly leaves
    /// drills out of `FilesAttributes`. Without a netlist of its name it takes the only one, if
    /// nothing else in the folder can own it (`only_job`).
    fn of_job(
        &self,
        sources: &Sources<'a>,
        job: &str,
        layers: &[&'a str],
        only_job: bool,
    ) -> Vec<&'a str> {
        let mut names: BTreeSet<String> = layers.iter().map(|p| sources.key(p)).collect();
        names.insert(board_name(job).to_lowercase());
        let dir = folder(job);
        // The longest name that is known here decides: a drill for amp_1_2 must not also get
        // attached to amp.
        let belongs = |path: &str| {
            let known =
                |n: &str| names.contains(n) || sources.artwork.contains(&(dir, n.to_owned()));
            names.contains(&matched_name(path, known).to_lowercase())
        };
        let drills: BTreeSet<&str> = names
            .iter()
            .filter_map(|n| self.drills.get(n))
            .flatten()
            .copied()
            .filter(|p| belongs(p))
            .collect();
        let netlists: BTreeSet<&str> = names
            .iter()
            .filter_map(|n| self.netlists.get(n))
            .flatten()
            .copied()
            .collect();
        let fallback = self
            .only_netlist
            .filter(|_| only_job && netlists.is_empty());
        drills.into_iter().chain(netlists).chain(fallback).collect()
    }
}

/// Discovers jobs and loose sets from workspace-relative, slash-separated paths.
/// Only job manifests are fetched, with `read_job`. Broken jobs are kept individually, so
/// [`read_group`] reports their errors when opened. Jobs can share artwork.
///
/// ```
/// use gerber_tools::group_files;
///
/// let paths = ["out/amp-F_Cu.gbr", "out/amp-PTH.drl", "out/psu-F_Cu.gbr", "out/psu-B_Cu.gbr"]
///     .map(String::from);
/// let groups = group_files(&paths, |_job| None);
/// assert_eq!(groups[0].name, "amp");
/// assert_eq!(groups[0].documents, ["out/amp-F_Cu.gbr", "out/amp-PTH.drl"]);
/// assert_eq!(groups[1].name, "psu");
/// ```
pub fn group_files(
    paths: &[String],
    mut read_job: impl FnMut(&str) -> Option<Arc<Vec<u8>>>,
) -> Vec<GerberGroup> {
    let sources = Sources::new(paths.iter().map(String::as_str));
    let mut groups = Vec::new();
    let mut claimed = BTreeSet::new();
    let mut jobs = Vec::new();
    let mut jobs_per_folder = BTreeMap::new();
    for path in paths
        .iter()
        .map(String::as_str)
        .filter(|p| valid_path(p) && is_job(p))
    {
        let layers = read_job(path)
            .and_then(|b| manifest(path, &b, &sources).ok())
            .map(|m| m.paths)
            .unwrap_or_default();
        claimed.extend(layers.iter().copied());
        *jobs_per_folder.entry(folder(path)).or_insert(0usize) += 1;
        jobs.push((path, layers));
    }
    let mut folders: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for &path in sources.paths.difference(&claimed) {
        let dir = sources.directory(path);
        folders.entry(dir).or_default().push(path);
    }
    let companions: BTreeMap<&str, Companions<'_>> = folders
        .iter()
        .filter(|(dir, _)| jobs_per_folder.contains_key(*dir))
        .map(|(&dir, files)| (dir, Companions::new(files.iter().copied())))
        .collect();
    for (job, mut layers) in jobs {
        if !layers.is_empty()
            && let Some(files) = companions.get(folder(job))
        {
            // A fallback must never take a later job's named netlist or
            // one belonging to loose artwork in the same folder.
            let only_job = jobs_per_folder[folder(job)] == 1 && !files.has_loose_artwork;
            let found = files.of_job(&sources, job, &layers, only_job);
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
        let (netlists, files): (Vec<&str>, Vec<&str>) =
            loose.into_iter().partition(|p| is_netlist(p));
        let mut loose = files;
        if loose.is_empty() {
            loose = netlists.clone();
        }
        let netlists = if loose == netlists {
            Vec::new()
        } else {
            netlists
        };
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
            let name = board_name(n).to_lowercase();
            let set = set_of
                .get(&name)
                .copied()
                .or((sets.len() == 1 && !jobs_per_folder.contains_key(dir)).then_some(0));
            let set = set.unwrap_or(sets.len());
            if set == sets.len() {
                sets.push((false, Vec::new()));
            }
            sets[set].1.push(n);
            set_of.entry(name).or_insert(set);
        }
        for (mixed, files) in sets {
            let name = match sources.name(files[0]) {
                _ if mixed && dir.is_empty() => "Gerbers",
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
    groups.sort_by(|a, b| a.path.cmp(&b.path));
    groups
}

/// Reads one [`GerberGroup`] from its ordered workspace-relative documents.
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
pub fn read_group(files: &[SourceFile<'_>]) -> Result<Design, Error> {
    read_group_into(&stored(files), None)
}

/// [`read_group`] for files as they are stored, without a copy of them as text.
///
/// # Errors
///
/// As [`read_group`].
pub fn read_group_bytes(files: &[SourceBytes<'_>]) -> Result<Design, Error> {
    read_group_into(files, None)
}

fn stored<'a>(files: &[SourceFile<'a>]) -> Vec<SourceBytes<'a>> {
    files.iter().copied().map(SourceBytes::from).collect()
}

/// Reads a group and returns the IPC-D-356 test points used for this board.
/// Point positions remain in the input coordinate system. Net names include
/// both NNAME expansion and unambiguous KiCad X2 matches on the copper.
///
/// # Errors
///
/// Returns the same group and manifest errors as [`read_group`].
pub fn read_group_with_test_points(
    files: &[SourceFile<'_>],
) -> Result<(Design, Vec<crate::ipc356::TestPoint>), Error> {
    let mut points = Vec::new();
    let design = read_group_into(&stored(files), Some(&mut points))?;
    Ok((design, points))
}

/// Reads one [`GerberGroup`] from a source of files. Its documents are read one after another,
/// and none is kept, so a large set takes no more memory than its largest file.
///
/// A document that is missing or cannot be read is left out with an error diagnostic.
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
/// let groups = group_files(&paths, |_| None);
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
    let mut source = Tracked::new(Lent(source));
    let paths: Vec<&str> = group.documents.iter().map(String::as_str).collect();
    let plan = match paths.first() {
        Some(first) if is_job(first) => {
            with_file(&mut source, first, |job| plan(&paths, job)).map_err(Error::Unreadable)?
        }
        _ => plan(&paths, &[]),
    }?;
    let mut set = SetReader::new(plan.name, SetBudget::default());
    let mut failed = Vec::new();
    for file in &plan.files {
        let read = with_file(&mut source, paths[file.at], |data| {
            set.budget.allow(data.len());
            set.add(file.name, data, file.job.as_ref());
        });
        failed.extend(read.err());
    }
    if failed.len() == plan.files.len() {
        return Err(Error::Unreadable(failed.join("\n")));
    }
    let mut design = set.finish(&plan.specs, None);
    let unreadable = |text| Diagnostic::error("gerber.layers.unreadable-file", text);
    design
        .diagnostics
        .extend(failed.into_iter().map(unreadable));
    Ok(source.loaded(design))
}

/// One file of a [`Plan`].
struct Planned<'a> {
    /// The name that identifies it and stands in messages.
    name: &'a str,
    /// Its place in the group.
    at: usize,
    /// What the job file says about it.
    job: Option<crate::JobEntry>,
}

/// What of a group is read, in order.
struct Plan<'a> {
    name: &'a str,
    files: Vec<Planned<'a>>,
    specs: crate::JobSpecs,
}

/// Plans the reading of the documents `paths`. `first` is what the first one holds; only a job
/// file is looked into.
fn plan<'a>(paths: &[&'a str], first: &[u8]) -> Result<Plan<'a>, Error> {
    let Some(&head) = paths.first() else {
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
            specs: crate::JobSpecs::default(),
        });
    }
    let sources = Sources::new(paths.iter().copied());
    let mut job = manifest(head, first, &sources)?;
    let unlisted = sources
        .paths
        .iter()
        .copied()
        .filter(|p| !job.functions.contains_key(p) && sources.directory(p) == folder(head));
    let found = Companions::new(unlisted).of_job(&sources, head, &job.paths, true);
    job.paths.extend(found);
    let places: BTreeMap<_, _> = paths.iter().enumerate().map(|(at, &p)| (p, at)).collect();
    let base = head.strip_suffix(name).unwrap_or("");
    let files = job.paths.iter().map(|&path| Planned {
        name: path.strip_prefix(base).unwrap_or(path),
        at: places[path],
        job: job.functions.remove(path),
    });
    Ok(Plan {
        name,
        files: files.collect(),
        specs: job.specs,
    })
}

fn read_group_into(
    files: &[SourceBytes<'_>],
    points: Option<&mut Vec<crate::ipc356::TestPoint>>,
) -> Result<Design, Error> {
    let paths: Vec<&str> = files.iter().map(|f| f.name).collect();
    let plan = plan(&paths, files.first().map_or(&[], |f| f.data))?;
    let layers = plan.files.iter().map(|file| {
        let layer = SourceBytes {
            name: file.name,
            data: files[file.at].data,
        };
        (layer, file.job.as_ref())
    });
    Ok(crate::read_layers(plan.name, layers, &plan.specs, points))
}
