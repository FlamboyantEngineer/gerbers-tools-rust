//! Group fabrication files by manifest and board name, without opening artwork.

use crate::{
    Error, SourceFile,
    layers::{
        altium_layer, is_drill_extension, is_gerber_extension, is_job_extension,
        is_netlist_extension,
    },
};
use ecad_model::Design;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// One board's ordered fabrication sources, relative to the workspace root. [`group_files`]
/// makes them; load [`GerberGroup::documents`] in order and give them to [`read_group`].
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

const SEP: [char; 4] = ['-', '_', '.', ' '];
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

/// The board name of a file, with the layer pair of a blind or buried drill file stripped.
/// Digits also end ordinary board names (`amp_1_2`), so [`group_name`] keeps the unstripped
/// name where artwork has it.
// KiCad exports both canonical layer names and newer display names.
fn board_name(path: &str) -> &str {
    let name = board_name_of_layer(path);
    if is_drill_like(path) {
        strip_layer_pair(name)
    } else {
        name
    }
}

/// The board names of artwork (not drill files or maps) by folder, lowercase.
fn artwork_names<'a>(paths: impl Iterator<Item = &'a str>) -> BTreeSet<(&'a str, String)> {
    paths
        .filter(|p| valid_path(p) && is_gerber_extension(ext(p)) && !is_drill_like(p))
        .map(|p| (folder(p), board_name(p).to_lowercase()))
        .collect()
}

/// The board a file belongs to: the unstripped name of a drill file when artwork in its
/// folder has that name, else [`board_name`].
fn group_name<'a>(path: &'a str, artwork: &BTreeSet<(&str, String)>) -> &'a str {
    let whole = board_name_of_layer(path);
    if is_drill_like(path) && artwork.contains(&(folder(path), whole.to_lowercase())) {
        whole
    } else {
        board_name(path)
    }
}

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
    let Some((head, last)) = stem.rsplit_once(SEP).filter(|(s, _)| !s.is_empty()) else {
        return stem;
    };
    let last = last.to_ascii_lowercase();
    if is_job(path) {
        return if last == "job" { head } else { stem };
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
        "margin"
            | "pth"
            | "npth"
            | "drill"
            | "outline"
            | "profile"
            | "top"
            | "bottom"
            | "roundholes"
            | "slotholes"
            | "plated"
            | "nonplated"
    ) {
        return head;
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

// Never open arbitrary manifest references. Resolve against supplied files,
// accepting a case-insensitive match only when unambiguous.
#[derive(Default)]
struct Sources<'a> {
    artwork: BTreeSet<(&'a str, String)>,
    paths: BTreeSet<&'a str>,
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
            let name = board_name(path).to_lowercase();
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
                        || artwork.contains(&(folder(p), group_name(p, &artwork).to_lowercase())))
        };
        for path in paths.filter(|p| valid_path(p) && is_source(p)) {
            if sources.paths.insert(path) {
                sources
                    .folded
                    .entry(path.to_lowercase())
                    .and_modify(|p| *p = None)
                    .or_insert(Some(path));
            }
        }
        sources.artwork = artwork;
        sources
    }
    /// Altium's matched siblings participate in job discovery and loading
    /// exactly like companion files inside the Gerber directory.
    fn directory(&self, path: &'a str) -> &'a str {
        self.companion_dirs
            .get(path)
            .copied()
            .unwrap_or_else(|| folder(path))
    }
    fn resolve(&self, job: &str, reference: &str) -> Option<&'a str> {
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
        self.paths
            .get(path.as_str())
            .copied()
            .or_else(|| self.folded.get(&path.to_lowercase()).copied().flatten())
    }
}

struct Manifest<'a> {
    paths: Vec<&'a str>,
    functions: BTreeMap<&'a str, crate::JobEntry>,
    specs: crate::JobSpecs,
}

fn manifest<'a>(job: &str, bytes: &[u8], sources: &Sources<'a>) -> Result<Manifest<'a>, Error> {
    let value: Value = serde_json::from_slice(crate::warning::strip_bom(bytes))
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
        let Some(path) = item
            .get("Path")
            .and_then(Value::as_str)
            .and_then(|p| sources.resolve(job, p))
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

// KiCad commonly leaves drills out of FilesAttributes. Only add matching
// drill files in the job's own directory.
fn matching_drills<'a>(
    sources: &Sources<'a>,
    job: &str,
    layers: &[&str],
    candidates: impl Iterator<Item = &'a str>,
) -> Vec<&'a str> {
    let names: BTreeSet<_> = std::iter::once(job)
        .chain(layers.iter().copied())
        .map(|path| board_name(path).to_lowercase())
        .collect();
    // An exact artwork stem wins over a possible layer pair suffix. A
    // drill for amp_1_2 must not also get attached to amp.
    candidates
        .filter(|p| {
            sources.directory(p) == folder(job)
                && is_drill_file(p)
                && (names.contains(&board_name_of_layer(p).to_lowercase())
                    || names.contains(&group_name(p, &sources.artwork).to_lowercase()))
        })
        .collect()
}

/// The netlists in the job's folder that belong to it: those named like the job or its
/// layers, else the only netlist in the folder when the job is unambiguous.
fn matching_netlists<'a>(
    sources: &Sources<'a>,
    job: &str,
    layers: &[&str],
    candidates: impl Iterator<Item = &'a str>,
    allow_unnamed: bool,
) -> Vec<&'a str> {
    let names: BTreeSet<_> = std::iter::once(job)
        .chain(layers.iter().copied())
        .map(|path| board_name(path).to_lowercase())
        .collect();
    let here: Vec<&str> = candidates
        .filter(|p| sources.directory(p) == folder(job) && is_netlist(p))
        .collect();
    let named: Vec<&str> = here
        .iter()
        .copied()
        .filter(|p| names.contains(&board_name(p).to_lowercase()))
        .collect();
    if allow_unnamed && named.is_empty() && here.len() == 1 {
        here
    } else {
        named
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
    let artwork = &sources.artwork;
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
    for (job, mut layers) in jobs {
        if !layers.is_empty()
            && let Some(files) = folders.get(folder(job))
        {
            let drills = matching_drills(&sources, job, &layers, files.iter().copied());
            claimed.extend(drills.iter().copied());
            layers.extend(drills);
            // A fallback must never take a later job's named netlist or
            // one belonging to loose artwork in the same folder.
            let only_job = jobs_per_folder[folder(job)] == 1
                && !files
                    .iter()
                    .any(|p| is_gerber_extension(ext(p)) && !is_drill_like(p));
            let netlists =
                matching_netlists(&sources, job, &layers, files.iter().copied(), only_job);
            claimed.extend(netlists.iter().copied());
            layers.extend(netlists);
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
            stems
                .entry(group_name(path, artwork).to_lowercase())
                .or_default()
                .push(path);
        }
        // Generic names like top.gtl and bottom.gbl share a view until
        // the exports identify more than one multi-file board.
        let split = stems.values().filter(|g| g.len() > 1).count() > 1;
        let mixed = stems.len() > 1 && !split;
        let mut sets: Vec<Vec<&str>> = if split {
            stems.into_values().collect()
        } else {
            vec![loose]
        };
        for n in netlists {
            let name = board_name(n).to_lowercase();
            let set = sets
                .iter()
                .position(|s| {
                    s.iter()
                        .any(|p| group_name(p, artwork).to_lowercase() == name)
                })
                .or((sets.len() == 1 && !jobs_per_folder.contains_key(dir)).then_some(0));
            match set {
                Some(i) => sets[i].push(n),
                None => sets.push(vec![n]),
            }
        }
        for files in sets {
            let name = if mixed {
                if dir.is_empty() {
                    "Gerbers"
                } else {
                    file_name(dir)
                }
            } else {
                group_name(files[0], artwork)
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
    read_group_into(files, None)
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
    let design = read_group_into(files, Some(&mut points))?;
    Ok((design, points))
}

fn read_group_into(
    files: &[SourceFile<'_>],
    points: Option<&mut Vec<crate::ipc356::TestPoint>>,
) -> Result<Design, Error> {
    let Some(first) = files.first() else {
        return Err(Error::NoFiles);
    };
    if files[1..].iter().any(|f| is_job(f.name)) {
        return Err(Error::MisplacedJob);
    }
    let name = file_name(first.name);
    if !is_job(first.name) {
        let layers = files.iter().map(|f| {
            (
                SourceFile {
                    name: file_name(f.name),
                    text: f.text,
                },
                None,
            )
        });
        return Ok(crate::read_layers(
            name,
            layers,
            &crate::JobSpecs::default(),
            points,
        ));
    }
    let sources = Sources::new(files.iter().map(|f| f.name));
    let mut job = manifest(first.name, first.text.as_bytes(), &sources)?;
    let drills = matching_drills(
        &sources,
        first.name,
        &job.paths,
        sources
            .paths
            .iter()
            .copied()
            .filter(|p| !job.functions.contains_key(p)),
    );
    job.paths.extend(drills);
    let netlists = matching_netlists(
        &sources,
        first.name,
        &job.paths,
        sources
            .paths
            .iter()
            .copied()
            .filter(|p| !job.functions.contains_key(p) && !job.paths.contains(p)),
        true,
    );
    job.paths.extend(netlists);
    let texts: BTreeMap<_, _> = files.iter().map(|f| (f.name, f.text)).collect();
    let base = first.name.strip_suffix(name).unwrap_or("");
    let layers = job.paths.into_iter().map(|path| {
        let layer = SourceFile {
            name: path.strip_prefix(base).unwrap_or(path),
            text: texts[path],
        };
        (layer, job.functions.get(path))
    });
    Ok(crate::read_layers(name, layers, &job.specs, points))
}
