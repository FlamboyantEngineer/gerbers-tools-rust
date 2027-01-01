//! Telling what a fabrication file is, and which board layer it draws.
//!
//! [`identify`] decides from the contents, and for the layer from the X2 `FileFunction`
//! attribute, then the file name as KiCad, Altium, Protel, Eagle and `OrCAD` write it. The
//! `is_…_extension` functions, and [`role_of_name`] over all of them, only help choose which
//! files to load.

use ecad_model::board::Ipc4761;
use ecad_model::fabrication::{HoleFunction, LandDefinition, LandFunction};
use ecad_model::layer::{Layer, LayerSpan, Side};

use crate::excellon;
#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

/// What a file is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
pub enum FileKind {
    /// A Gerber file for this layer, when it can be told.
    Gerber(Option<Layer>),
    /// An Excellon drill file; `plated` when the name or attributes say.
    Drill {
        /// Whether the holes are plated.
        plated: Option<bool>,
    },
    /// An IPC-D-356 netlist: the nets of the copper (see [`crate::ipc356`]).
    Netlist,
    /// None of these.
    Unknown,
}

/// What the name of a file says it is for, before it is opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
pub enum FileRole {
    /// Gerber artwork ([`is_gerber_extension`]).
    Artwork,
    /// An Excellon drill file ([`is_drill_extension`]).
    Drill,
    /// An IPC-D-356 netlist ([`is_netlist_extension`]).
    Netlist,
    /// A Gerber job file ([`is_job_extension`]).
    Job,
    /// An archive that may hold an ODB++ job, or a Gerber set
    /// ([`odb::is_archive_name`](crate::odb::is_archive_name)).
    Archive,
    /// The matrix of an unpacked ODB++ job ([`odb::is_odb_tree`](crate::odb::is_odb_tree)).
    OdbMatrix,
}

/// Tells from its name what a file of a fabrication set is for; `None` for a name that no
/// reader of this crate goes by. That includes `txt`, which Altium uses for drill files and
/// everyone else for text: the [groups](crate::group_files) say which of these are drill files.
///
/// ```
/// use gerber_tools::{FileRole, role_of_name};
///
/// assert_eq!(role_of_name("fab/amp-F_Cu.gbr"), Some(FileRole::Artwork));
/// assert_eq!(role_of_name("fab/amp-PTH.DRL"), Some(FileRole::Drill));
/// assert_eq!(role_of_name("fab/readme.txt"), None);
/// ```
pub fn role_of_name(path: &str) -> Option<FileRole> {
    if crate::odb::is_odb_tree([path]) {
        return Some(FileRole::OdbMatrix);
    }
    if crate::odb::is_archive_name(path) {
        return Some(FileRole::Archive);
    }
    let file = path.rsplit(['/', '\\']).next().unwrap_or(path);
    match file.rsplit_once('.')?.1 {
        e if e.eq_ignore_ascii_case("txt") => None,
        e if is_gerber_extension(e) => Some(FileRole::Artwork),
        e if is_drill_extension(e) => Some(FileRole::Drill),
        e if is_netlist_extension(e) => Some(FileRole::Netlist),
        e if is_job_extension(e) => Some(FileRole::Job),
        _ => None,
    }
}

/// Whether an extension (without its leading dot) identifies Gerber artwork.
/// This includes legacy Protel, Eagle and KiCad exports. Excellon drills and
/// job manifests are not artwork.
pub fn is_gerber_extension(extension: &str) -> bool {
    let ext = extension.to_ascii_lowercase();
    let from_one = |prefix| numbered(&ext, prefix).is_some_and(|n| !n.starts_with('0'));
    matches!(
        ext.as_str(),
        "gbr"
            | "ger"
            | "gerber"
            | "grb"
            | "pho"
            | "art"
            | "gtl"
            | "gbl"
            | "gto"
            | "gbo"
            | "gts"
            | "gbs"
            | "gtp"
            | "gbp"
            | "gta"
            | "gba"
            | "gko"
            | "gml"
            | "gmb"
            | "gm"
            | "dim"
            | "top"
            | "bot"
            | "smt"
            | "smb"
            | "sst"
            | "ssb"
            | "spt"
            | "spb"
            | "ast"
            | "asb"
            | "cmp"
            | "sol"
            | "stc"
            | "sts"
            | "plc"
            | "pls"
            | "crc"
            | "crs"
            | "gpt"
            | "gpb"
            | "gbx"
    ) || numbered(&ext, "gm").is_some()
        || ["gd", "gg", "gp", "g"].into_iter().any(from_one)
}

/// The digits of an extension that is `prefix` and a number (`gm12`).
fn numbered<'a>(ext: &'a str, prefix: &str) -> Option<&'a str> {
    ext.strip_prefix(prefix)
        .filter(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))
}

/// Whether an extension (without its leading dot) is one that Excellon drill files use, as
/// gerbview lists them. That includes `txt` (Altium NC drill), a generic extension:
/// [`crate::group_files`] only takes such a file beside artwork of the same board.
pub fn is_drill_extension(extension: &str) -> bool {
    matches!(
        extension.to_ascii_lowercase().as_str(),
        "drl" | "xln" | "exc" | "drd" | "txt" | "txt_drl" | "nc" | "tap" | "xnc"
    )
}

/// Whether an extension (without its leading dot) is one of an IPC-D-356 netlist: KiCad's
/// `d356`, Altium's `ipc`, and the generic ones.
pub fn is_netlist_extension(extension: &str) -> bool {
    matches!(
        extension.to_ascii_lowercase().as_str(),
        "ipc" | "d356" | "356" | "ipc356" | "ipcd356"
    )
}

/// Whether an extension (without its leading dot) is that of a Gerber job file (`gbrjob`).
pub fn is_job_extension(extension: &str) -> bool {
    extension.eq_ignore_ascii_case("gbrjob")
}

/// Identifies a file from its contents (X2 attributes first) and then its name.
///
/// ```
/// use ecad_model::Layer;
/// use gerber_tools::{FileKind, identify};
///
/// let text = "%FSLAX46Y46*%%MOMM*%M02*";
/// assert_eq!(identify("amp.GTL", text), FileKind::Gerber(Some(Layer::TOP_COPPER)));
/// // The attribute counts more than the name.
/// let text = "%TF.FileFunction,Copper,L2,Bot*%%FSLAX46Y46*%%MOMM*%M02*";
/// assert_eq!(identify("amp.GTL", text), FileKind::Gerber(Some(Layer::BOTTOM_COPPER)));
/// assert_eq!(identify("amp.drl", "M48\nMETRIC\n"), FileKind::Drill { plated: None });
/// ```
pub fn identify(name: &str, text: &str) -> FileKind {
    identify_with(name, text, None)
}

/// [`identify`] for the bytes of a file: UTF-8, or Latin-1 when they are not valid UTF-8.
pub fn identify_bytes(name: &str, bytes: &[u8]) -> FileKind {
    identify(name, &crate::warning::decode(bytes))
}

pub(crate) fn identify_with(name: &str, text: &str, job_function: Option<&str>) -> FileKind {
    let text = crate::warning::strip_bom_str(text);
    let head = &text[..text.floor_char_boundary(4096)];
    if crate::ipc356::is_netlist(text) {
        return FileKind::Netlist;
    }
    // A drill header is stronger evidence than a Gerber token inside a
    // machine comment. The first active block can follow a long preamble.
    let header = excellon::lines(text)
        .map(str::trim_start)
        .find(|line| !line.is_empty() && !line.starts_with(';'))
        .is_some_and(|line| {
            line.starts_with(['M', 'm', 'N', 'n']) && excellon::block(line) == "M48"
        });
    let is_gerber = !header
        && (text.contains("%FS")
            || head.contains("%MO")
            || head.contains("G04") && head.contains("D0")
            || has_joined_format(text));
    let is_drill = header || !is_gerber && excellon::is_program(text);
    if is_drill {
        let function = file_function_in(text).or(job_function);
        let plated = function
            .and_then(plating_from_function)
            .or_else(|| plating_from_name(name));
        return FileKind::Drill { plated };
    }
    if !is_gerber {
        return FileKind::Unknown;
    }
    // A layer's own X2 attribute, including one saved as a G04 comment,
    // supersedes any file function provided by the job.
    let function = file_function_in(text).or(job_function);
    if let Some(layer) = function.and_then(from_file_function) {
        return FileKind::Gerber(Some(layer));
    }
    FileKind::Gerber(from_name(name))
}

/// Whether a `%…%` block of several commands (`%INTOP*FSLAX24Y24*MOMM*%`) holds a format or a
/// unit command that does not come first.
fn has_joined_format(text: &str) -> bool {
    text.split('%')
        .skip(1)
        .step_by(2)
        // What follows the last `*` is no command.
        .filter_map(|block| block.rsplit_once('*'))
        .flat_map(|(body, _)| crate::gerber::commands(body))
        .any(|c| {
            matches!(c.as_ref(), "MOMM" | "MOIN")
                || ["FSLA", "FSLI", "FSTA", "FSTI"]
                    .iter()
                    .any(|f| c.starts_with(f))
        })
}

/// The value of the first `TF.FileFunction` attribute written in `text` (as `%TF…*%` or as a
/// `#@!` comment), up to its end. Identification needs it before the file is parsed; readers
/// use their parsed attributes.
pub(crate) fn file_function_in(text: &str) -> Option<&str> {
    let (_, rest) = text.split_once("TF.FileFunction,")?;
    rest.split(['*', '\r', '\n']).next()
}

/// Plating from a `FileFunction` (or `AperFunction`) value such as `Plated,1,2,PTH`:
/// `Plated` or `NonPlated` as its first field; `None` for anything else (`MixedPlating`).
pub(crate) fn plating_from_function(function: &str) -> Option<bool> {
    let first = function.split([',', '*']).next()?.trim();
    if first.eq_ignore_ascii_case("plated") {
        Some(true)
    } else if first.eq_ignore_ascii_case("nonplated") {
        Some(false)
    } else {
        None
    }
}

/// The via protection in an aperture function such as `Plated,PTH,ViaDrill,VII` or
/// `ViaDrill,V`; `None` without one, and for a hole that is no via.
pub(crate) fn via_type_from_function(function: &str) -> Option<Ipc4761> {
    let mut fields = function.split([',', '*']).map(str::trim);
    fields.find(|f| f.eq_ignore_ascii_case("viadrill"))?;
    Ipc4761::from_name(fields.next()?)
}

/// The use of a hole in an aperture function such as `ViaDrill`, `ComponentDrill,PressFit` or
/// `Plated,PTH,ViaDrill`; `None` when it names none.
pub(crate) fn hole_from_function(function: &str) -> Option<HoleFunction> {
    let mut fields = function.split([',', '*']).map(str::trim);
    while let Some(field) = fields.next() {
        let of = |name: &str| field.eq_ignore_ascii_case(name);
        if of("viadrill") {
            return Some(HoleFunction::Via);
        } else if of("backdrill") {
            return Some(HoleFunction::BackDrill);
        } else if of("mechanicaldrill") {
            return Some(HoleFunction::Mechanical);
        } else if of("castellateddrill") {
            return Some(HoleFunction::Castellated);
        } else if of("componentdrill") {
            let press = fields.any(|f| f.eq_ignore_ascii_case("pressfit"));
            return Some(if press {
                HoleFunction::PressFit
            } else {
                HoleFunction::Component
            });
        }
    }
    None
}

/// The use of a land in an aperture function such as `SMDPad,CuDef`, and what gives it its size. `None` when
/// the function is that of other copper. `OtherPad` and a pad with an unknown name are lands without a use.
pub(crate) fn land_from_function(
    function: &str,
) -> Option<(Option<LandFunction>, Option<LandDefinition>)> {
    let mut fields = function.split([',', '*']).map(str::trim);
    let kind = fields.next()?.to_ascii_lowercase();
    let land = match kind.as_str() {
        "componentpad" => Some(LandFunction::ThroughHole),
        "smdpad" => Some(LandFunction::SurfaceMount),
        "bgapad" => Some(LandFunction::Bga),
        "connectorpad" => Some(LandFunction::Connector),
        "heatsinkpad" => Some(LandFunction::Thermal),
        "viapad" => Some(LandFunction::Via),
        "testpad" => Some(LandFunction::Test),
        "castellatedpad" => Some(LandFunction::Castellated),
        "fiducialpad" => Some(LandFunction::Fiducial),
        "washerpad" => Some(LandFunction::Mechanical),
        // The spokes of a thermal relief and the gap in a plane are no land.
        "thermalreliefpad" | "antipad" => return None,
        other if other.ends_with("pad") => None,
        _ => return None,
    };
    let definition = fields.find_map(|f| {
        if f.eq_ignore_ascii_case("cudef") {
            Some(LandDefinition::Copper)
        } else {
            f.eq_ignore_ascii_case("smdef")
                .then_some(LandDefinition::SolderMask)
        }
    });
    Some((land, definition))
}

/// Whether a `FileFunction` value is that of a drill file (not of a drill map).
pub(crate) fn is_drill_function(function: &str) -> bool {
    let kind = function.split([',', '*']).next().unwrap_or("").trim();
    ["plated", "nonplated", "mixedplating"]
        .iter()
        .any(|k| kind.eq_ignore_ascii_case(k))
}

/// The copper layer pair of a drill `FileFunction` such as `Plated,1,4,PTH`, the upper layer
/// first in whatever order it is written.
pub(crate) fn layer_pair_from_function(function: &str) -> Option<(u8, u8)> {
    if !is_drill_function(function) {
        return None;
    }
    let mut tokens = function.split([',', '*']).map(str::trim).skip(1);
    let (a, b): (u8, u8) = (tokens.next()?.parse().ok()?, tokens.next()?.parse().ok()?);
    (a >= 1 && b >= 1 && a != b).then_some((a.min(b), a.max(b)))
}

/// A pair written in a name, where the order and the size tell it from other numbers.
fn pair(a: &str, b: &str) -> Option<(u8, u8)> {
    let (a, b): (u8, u8) = (a.parse().ok()?, b.parse().ok()?);
    (a >= 1 && a < b && b <= 64).then_some((a, b))
}

/// The file name without folders and extension, lower case.
fn stem(name: &str) -> String {
    let file = name.rsplit(['/', '\\']).next().unwrap_or(name);
    file.rsplit_once('.')
        .map_or(file, |(s, _)| s)
        .to_ascii_lowercase()
}

/// Plating from the words of a name such as `board-NPTH.drl`, `board_PTH.drl` or
/// `board non-plated.drl`. A name with both kinds says nothing.
pub(crate) fn plating_from_name(name: &str) -> Option<bool> {
    let stem = stem(name);
    let (mut plated, mut non_plated) = (false, false);
    let mut words = stem
        .split(NAME_SEPARATORS)
        .filter(|w| !w.is_empty())
        .peekable();
    while let Some(word) = words.next() {
        if matches!(word, "non" | "not")
            && words
                .next_if(|w| matches!(*w, "pth" | "npth") || w.starts_with("plated"))
                .is_some()
            || ["npth", "nonpth", "unplated"]
                .iter()
                .any(|w| word.starts_with(w))
            || word.contains("nonplated")
        {
            non_plated = true;
            plated |= word.starts_with("plated");
        } else if word == "pth" || word.starts_with("plated") {
            plated = true;
        }
    }
    (plated != non_plated).then_some(plated)
}

/// What separates the words of a file name.
pub(crate) const NAME_SEPARATORS: [char; 4] = ['-', '_', '.', ' '];

/// A layer pair from a name ending in `-<from>-<to>`, as Allegro names blind and buried drill
/// files (`board-1-2.drl`). Layer numbers are written without leading zeros, and a date
/// (`board_2024-12-19`, `board-2024-05-17`) is not a pair: the part before them must not end
/// in a four-digit year. The set still has to confirm the pair against its copper layers.
pub(crate) fn layer_pair_from_name(name: &str) -> Option<(u8, u8)> {
    let stem = stem(name);
    let mut tokens = stem.rsplit('-');
    let b = tokens.next()?;
    let a = tokens.next()?;
    let before = tokens.next()?;
    let padded = |t: &str| t.len() > 1 && t.starts_with('0');
    let year = before.bytes().rev().take_while(u8::is_ascii_digit).count() == 4;
    if padded(a) || padded(b) || year {
        return None;
    }
    pair(a, b)
}

/// Layer names on KiCad's blind and buried drill files. `back` always means
/// bottom copper, even when the total layer count is not yet known.
pub(crate) fn kicad_drill_span(name: &str) -> Option<LayerSpan> {
    let stem = stem(name);
    let mut tokens = stem
        .strip_suffix("-drl")
        .unwrap_or(&stem)
        .rsplit(NAME_SEPARATORS);
    let inner = |s: &str| {
        s.strip_prefix("in")
            .and_then(inner_number)
            .map(Layer::Copper)
    };
    let to = match tokens.next()? {
        "back" => Layer::BOTTOM_COPPER,
        s => inner(s)?,
    };
    let from = match tokens.next()? {
        "front" => Layer::TOP_COPPER,
        s => inner(s)?,
    };
    (tokens.next().is_some() && from < to).then_some(LayerSpan { from, to })
}

/// A bottom copper layer's X2 level gives the stack depth even if some
/// inner artwork files are missing.
pub(crate) fn copper_level(function: &str) -> Option<u8> {
    let mut tokens = function.split(',').map(str::trim);
    if !tokens.next()?.eq_ignore_ascii_case("copper") {
        return None;
    }
    tokens.find_map(|s| s.strip_prefix(['L', 'l'])?.parse().ok())
}

/// Whether a file name is a Protel/Altium internal plane (`.GP<n>`), a negative image.
pub(crate) fn is_plane_name(name: &str) -> bool {
    let ext = name
        .rsplit_once('.')
        .map_or("", |(_, e)| e)
        .to_ascii_lowercase();
    ext.strip_prefix("gp")
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// Whether a `FileFunction` value is that of the profile of a board whose edge is plated: `Profile,P`.
pub(crate) fn is_plated_profile(function: &str) -> bool {
    let mut fields = function.split(',').map(str::trim);
    fields
        .next()
        .is_some_and(|f| f.eq_ignore_ascii_case("profile"))
        && fields.next().is_some_and(|f| f.eq_ignore_ascii_case("p"))
}

/// The layer named by a `FileFunction` value such as `Copper,L2,Inr`.
pub(crate) fn from_file_function(rest: &str) -> Option<Layer> {
    let body = rest.split(['*', '\r', '\n']).next()?;
    let mut tokens = body.split(',').map(str::trim);
    let kind = tokens.next()?.to_ascii_lowercase();
    let mut side = None;
    for token in tokens {
        if token.eq_ignore_ascii_case("top") {
            side = Some(Side::Top);
        } else if token.eq_ignore_ascii_case("bot") || token.eq_ignore_ascii_case("bottom") {
            side = Some(Side::Bottom);
        }
    }
    let face = side.unwrap_or(Side::Top);
    Some(match kind.as_str() {
        "copper" => match side {
            Some(Side::Top) => Layer::TOP_COPPER,
            Some(Side::Bottom) => Layer::BOTTOM_COPPER,
            None => {
                let index = copper_level(body)?.checked_sub(1)?;
                if index > 253 {
                    return None;
                }
                Layer::Copper(index)
            }
        },
        "soldermask" => Layer::SolderMask(face),
        "legend" => Layer::Silkscreen(face),
        "paste" | "solderpaste" => Layer::SolderPaste(face),
        "glue" => Layer::Adhesive(face),
        "profile" => Layer::BoardOutline,
        "assemblydrawing" | "component" => Layer::Fabrication(face),
        "keep-out" | "keepout" => Layer::KeepOut,
        "plated" | "nonplated" | "mixedplating" | "drillmap" => Layer::Drill,
        _ => return None,
    })
}

// Two outer layers must still fit in the model's u8 copper count.
fn inner_number(number: &str) -> Option<u8> {
    number.parse().ok().filter(|n| (1..=253).contains(n))
}

/// Altium's descriptive Gerber filenames, also used when the artwork has no
/// `FileFunction`. Return the board stem as well so discovery uses the same rules.
pub(crate) fn altium_layer(stem: &str) -> Option<(&str, Layer)> {
    let lower = stem.to_ascii_lowercase();
    let (head, last) = lower.rsplit_once('_')?;
    let (base, layer) = if let Some(base) = head.strip_suffix("_copper_signal") {
        let layer = match last {
            "top" => Layer::TOP_COPPER,
            "bot" | "bottom" => Layer::BOTTOM_COPPER,
            n => Layer::Copper(inner_number(n)?),
        };
        (base, layer)
    } else if last == "profile" {
        (head, Layer::BoardOutline)
    } else {
        // Repeated outputs can have a numeric suffix, e.g. _Paste_Top_1.
        let (head, side) = if last.parse::<u32>().is_ok() {
            head.rsplit_once('_')?
        } else {
            (head, last)
        };
        let side = match side {
            "top" => Side::Top,
            "bot" | "bottom" => Side::Bottom,
            _ => return None,
        };
        let (base, kind) = head.rsplit_once('_')?;
        let layer = match kind {
            "legend" => Layer::Silkscreen(side),
            "paste" => Layer::SolderPaste(side),
            "soldermask" => Layer::SolderMask(side),
            _ => return None,
        };
        (base, layer)
    };
    (!base.is_empty()).then_some((&stem[..base.len()], layer))
}

/// The layer a file name stands for, from KiCad, Protel/Altium and Eagle naming.
pub(crate) fn from_name(name: &str) -> Option<Layer> {
    let name = name.to_ascii_lowercase();
    let name = name.as_str();
    let file = name.rsplit(['/', '\\']).next()?;
    let (stem, ext) = file.rsplit_once('.').unwrap_or((file, ""));
    if ext == "gbr"
        && let Some((_, layer)) = altium_layer(stem)
    {
        return Some(layer);
    }
    // Both modern and canonical KiCad names use the final two tokens.
    // A matching project name or parent directory is not a layer suffix.
    let mut words = stem.rsplit(NAME_SEPARATORS);
    let kind = words.next()?;
    let prefix = words.next().unwrap_or("");
    if matches!(prefix, "f" | "b") {
        let side = if prefix == "f" {
            Side::Top
        } else {
            Side::Bottom
        };
        match kind {
            "cu" => {
                return Some(if side == Side::Top {
                    Layer::TOP_COPPER
                } else {
                    Layer::BOTTOM_COPPER
                });
            }
            "mask" => return Some(Layer::SolderMask(side)),
            "silk" | "silks" | "silkscreen" => return Some(Layer::Silkscreen(side)),
            "paste" => return Some(Layer::SolderPaste(side)),
            "fab" => return Some(Layer::Fabrication(side)),
            "crtyd" | "courtyard" => return Some(Layer::Courtyard(side)),
            "adhes" | "adhesive" => return Some(Layer::Adhesive(side)),
            _ => {}
        }
    }
    if kind == "cu"
        && let Some(n) = prefix.strip_prefix("in").and_then(inner_number)
    {
        return Some(Layer::Copper(n));
    }
    if prefix == "edge" && kind == "cuts" {
        return Some(Layer::BoardOutline);
    }
    // A project name ending in one of the words below does not beat the extension of a layer
    // that is made on the board. (KiCad writes those layers as `.gbr` or `.gm<n>`.)
    if let Some(layer) = from_extension(ext).filter(|l| is_board_image(*l)) {
        return Some(layer);
    }
    if matches!(kind, "outline" | "profile") {
        return Some(Layer::BoardOutline);
    }
    if prefix == "drl" && kind == "map" {
        return Some(Layer::Drill);
    }
    // KiCad's non-copper user layers, as the KiCad reader numbers them.
    match (prefix, kind) {
        (_, "margin") => return Some(Layer::Mechanical(0)),
        ("dwgs", "user") | ("user", "drawings") => return Some(Layer::User(0)),
        ("cmts", "user") | ("user", "comments") => return Some(Layer::User(1)),
        ("eco1", "user") | ("user", "eco1") => return Some(Layer::User(2)),
        ("eco2", "user") | ("user", "eco2") => return Some(Layer::User(3)),
        ("user", n) if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => {
            return n.parse().ok().map(Layer::Mechanical);
        }
        _ => {}
    }
    from_extension(ext).or_else(|| {
        // `my_board_top` is the top of a board, or a board with this name.
        let (board, layer) = split_words(stem)?;
        let tail = stem[board.len()..].trim_start_matches(NAME_SEPARATORS);
        (board.is_empty() || !matches!(tail, "top" | "bottom" | "bot")).then_some(layer)
    })
}

/// Whether an extension names a layer that is made on the board.
pub(crate) fn is_board_image_extension(ext: &str) -> bool {
    from_extension(&ext.to_ascii_lowercase()).is_some_and(is_board_image)
}

/// Copper, mask, silkscreen, paste, adhesive and assembly layers, as opposed to the
/// mechanical and outline ones.
fn is_board_image(layer: Layer) -> bool {
    layer.is_copper()
        || matches!(
            layer,
            Layer::SolderMask(_)
                | Layer::Silkscreen(_)
                | Layer::SolderPaste(_)
                | Layer::Adhesive(_)
                | Layer::Fabrication(_)
        )
}

/// Generic names of up to three words that tools without X2 use: `copper_top`, `TopSilk`,
/// `solder_mask_bottom`, `Bottom`, `BoardOutline`, Allegro's `TOP.art`.
fn from_words(stem: &str) -> Option<Layer> {
    let words: Vec<&str> = stem
        .split(NAME_SEPARATORS)
        .filter(|w| !w.is_empty())
        .take(4)
        .collect();
    if words.is_empty() || words.len() > 3 {
        return None;
    }
    let joined = words.concat().to_ascii_lowercase();
    if joined == "boardoutline" {
        return Some(Layer::BoardOutline);
    }
    for (side_word, side) in [
        ("top", Side::Top),
        ("bottom", Side::Bottom),
        ("bot", Side::Bottom),
    ] {
        let Some(kind) = joined
            .strip_prefix(side_word)
            .or_else(|| joined.strip_suffix(side_word))
        else {
            continue;
        };
        let layer = match kind {
            "" | "copper" | "layer" => {
                if side == Side::Top {
                    Layer::TOP_COPPER
                } else {
                    Layer::BOTTOM_COPPER
                }
            }
            "mask" | "soldermask" => Layer::SolderMask(side),
            "silk" | "silkscreen" | "legend" | "overlay" => Layer::Silkscreen(side),
            "paste" | "solderpaste" => Layer::SolderPaste(side),
            _ => continue,
        };
        return Some(layer);
    }
    None
}

/// The longest [generic layer name](from_words) that `stem` ends in (`amp_copper_top`,
/// `amp_solder_mask_top`, `amp-TopSilk`), and the board name before it, which is empty when all of
/// it names a layer. `None` when it ends in none.
pub(crate) fn split_words(stem: &str) -> Option<(&str, Layer)> {
    if let Some(layer) = from_words(stem) {
        return Some(("", layer));
    }
    let mut found = None;
    let mut board = stem;
    for _ in 0..3 {
        let Some((before, _)) = board.rsplit_once(NAME_SEPARATORS) else {
            break;
        };
        if before.is_empty() {
            break;
        }
        board = before;
        // `board_outline` is not looked for: `my_board` may be the name before `outline`.
        if let Some(layer) = from_words(&stem[board.len()..]).filter(|l| *l != Layer::BoardOutline)
        {
            found = Some((board, layer));
        }
    }
    found
}

/// Protel / Altium, Eagle and `OrCAD` Layout (`.smt`, `.sst`, `.spt`, `.ast` and their
/// bottom `b` forms) extensions.
fn from_extension(ext: &str) -> Option<Layer> {
    let layer = match ext {
        "gtl" | "cmp" | "top" => Layer::Copper(0),
        "gbl" | "sol" | "bot" => Layer::Copper(255),
        "gta" => Layer::Adhesive(Side::Top),
        "gba" => Layer::Adhesive(Side::Bottom),
        "gto" | "plc" | "sst" => Layer::Silkscreen(Side::Top),
        "gbo" | "pls" | "ssb" => Layer::Silkscreen(Side::Bottom),
        "gts" | "stc" | "smt" => Layer::SolderMask(Side::Top),
        "gbs" | "sts" | "smb" => Layer::SolderMask(Side::Bottom),
        "gtp" | "crc" | "spt" => Layer::SolderPaste(Side::Top),
        "gbp" | "crs" | "spb" => Layer::SolderPaste(Side::Bottom),
        // OrCAD Layout: assembly drawing per side.
        "ast" => Layer::Fabrication(Side::Top),
        "asb" => Layer::Fabrication(Side::Bottom),
        "gko" | "gml" | "dim" | "gm" => Layer::BoardOutline,
        _ => {
            let number = |prefix| numbered(ext, prefix)?.parse::<u8>().ok();
            if let Some(n) = number("gm") {
                Layer::Mechanical(n)
            } else if number("gd").is_some() || number("gg").is_some() {
                // Altium drill drawing and drill guide.
                Layer::Drill
            } else {
                let number = ext.strip_prefix("gp").or_else(|| ext.strip_prefix('g'))?;
                Layer::Copper(inner_number(number)?)
            }
        }
    };
    Some(layer)
}

#[cfg(test)]
mod tests {
    use super::*;

    const G: &str = "%FSLAX46Y46*%\n%MOMM*%\n";

    #[test]
    fn x2_attributes_win() {
        let text = format!("%TF.FileFunction,Copper,L2,Inr*%\n{G}");
        assert_eq!(
            identify("anything.gbr", &text),
            FileKind::Gerber(Some(Layer::Copper(1)))
        );
        let text = format!("%TF.FileFunction,Soldermask,Bot*%\n{G}");
        assert_eq!(
            identify("x.gbr", &text),
            FileKind::Gerber(Some(Layer::SolderMask(Side::Bottom)))
        );
    }

    #[test]
    fn names() {
        assert_eq!(
            identify("board-F_Cu.gbr", G),
            FileKind::Gerber(Some(Layer::Copper(0)))
        );
        assert_eq!(
            identify("board-In2_Cu.gbr", G),
            FileKind::Gerber(Some(Layer::Copper(2)))
        );
        assert_eq!(
            identify("board-Edge_Cuts.gm1", G),
            FileKind::Gerber(Some(Layer::BoardOutline))
        );
        assert_eq!(
            identify("BOARD.GBO", G),
            FileKind::Gerber(Some(Layer::Silkscreen(Side::Bottom)))
        );
        assert_eq!(
            identify("BOARD.G2", G),
            FileKind::Gerber(Some(Layer::Copper(2)))
        );
        assert_eq!(
            identify("board-NPTH.drl", "M48\nMETRIC\nT1C1.0\n%\n"),
            FileKind::Drill {
                plated: Some(false)
            }
        );
        // An aperture macro can be an outline primitive on any layer.
        assert_eq!(identify("outline-primitive.gbr", G), FileKind::Gerber(None));
        assert_eq!(
            identify("board-outline.gbr", G),
            FileKind::Gerber(Some(Layer::BoardOutline))
        );
        assert_eq!(identify("readme.txt", "hello"), FileKind::Unknown);
    }

    /// G4-12: a Protel layer extension beats a project name ending in `outline`; generic word
    /// names are recognised.
    #[test]
    fn word_names_and_protel_extensions() {
        for (name, layer) in [
            ("led_outline.GTL", Layer::TOP_COPPER),
            ("proj-profile.GBL", Layer::BOTTOM_COPPER),
            ("led_outline.gm1", Layer::BoardOutline),
            ("copper_top.gbr", Layer::TOP_COPPER),
            ("copper_bottom.gbr", Layer::BOTTOM_COPPER),
            ("Bottom.gbr", Layer::BOTTOM_COPPER),
            ("TOP.art", Layer::TOP_COPPER),
            ("soldermask_top.gbr", Layer::SolderMask(Side::Top)),
            ("silkscreen_top.gbr", Layer::Silkscreen(Side::Top)),
            ("TopSilk.gbr", Layer::Silkscreen(Side::Top)),
            ("solderpaste_top.gbr", Layer::SolderPaste(Side::Top)),
            ("BoardOutline.gbr", Layer::BoardOutline),
            ("top.gto", Layer::Silkscreen(Side::Top)),
            // OrCAD Layout.
            ("board.TOP", Layer::TOP_COPPER),
            ("board.BOT", Layer::BOTTOM_COPPER),
            ("board.SMT", Layer::SolderMask(Side::Top)),
            ("board.smb", Layer::SolderMask(Side::Bottom)),
            ("board.SST", Layer::Silkscreen(Side::Top)),
            ("board.SSB", Layer::Silkscreen(Side::Bottom)),
            ("board.SPT", Layer::SolderPaste(Side::Top)),
            ("board.SPB", Layer::SolderPaste(Side::Bottom)),
            ("board.AST", Layer::Fabrication(Side::Top)),
            ("board.ASB", Layer::Fabrication(Side::Bottom)),
        ] {
            assert_eq!(from_name(name), Some(layer), "{name}");
        }
        for name in ["my_board_top.gbr", "topology.gbr", "board.gbr"] {
            assert_eq!(from_name(name), None, "{name}");
        }
    }

    #[test]
    fn discovers_numbered_artwork_and_adhesives() {
        for ext in [
            "gbr", "GERBER", "grb", "gta", "GBA", "g27", "gp3", "GP12", "gm20",
        ] {
            assert!(is_gerber_extension(ext), "{ext}");
        }
        for ext in [
            "", "gp", "g0", "gp01", "gptx", "g7.tmp", "gbrjob", "drl", "xln",
        ] {
            assert!(!is_gerber_extension(ext), "{ext}");
        }
        for (name, layer) in [
            ("main.GP12", Layer::Copper(12)),
            ("main.gta", Layer::Adhesive(Side::Top)),
            ("main.GBA", Layer::Adhesive(Side::Bottom)),
            ("main.B-Adhesive.gbr", Layer::Adhesive(Side::Bottom)),
            ("main F Courtyard.gbr", Layer::Courtyard(Side::Top)),
            ("main-In7-Cu.gbr", Layer::Copper(7)),
            ("main-PTH-drl_map.gbr", Layer::Drill),
            ("outline-F_Cu/main.gbl", Layer::BOTTOM_COPPER),
        ] {
            assert_eq!(identify(name, G), FileKind::Gerber(Some(layer)), "{name}");
        }
    }

    #[test]
    fn x2_resolves_level_and_side_aliases() {
        for (function, layer) in [
            ("Copper,L1", Layer::TOP_COPPER),
            ("Copper, L4, Bottom", Layer::BOTTOM_COPPER),
            ("Copper,L3,Inr", Layer::Copper(2)),
            ("SolderPaste,Bot", Layer::SolderPaste(Side::Bottom)),
            ("Paste, Top", Layer::SolderPaste(Side::Top)),
            ("Legend,Bottom", Layer::Silkscreen(Side::Bottom)),
        ] {
            let text = format!("%TF.FileFunction,{function}*%{G}");
            assert_eq!(
                identify("main.gtl", &text),
                FileKind::Gerber(Some(layer)),
                "{function}"
            );
        }
    }

    #[test]
    fn active_program_header_wins_over_tokens_in_machine_comments() {
        let drill = format!(
            "; %FS G04 D01 {}\nn10 m48\nn20 metric,tz\nn30 T1C0.1\n%\nT1\nX1000Y2000\nM30\n",
            "a".repeat(5000)
        );
        assert_eq!(
            identify("board.drl", &drill),
            FileKind::Drill { plated: None }
        );
        let b = crate::read_file("board.drl", &drill).board.unwrap();
        assert_eq!(b.holes[0].position, ecad_model::Point::from_mm(1., 2.));
    }

    #[test]
    fn npth_artwork_and_drills_keep_their_own_geometry() {
        use crate::{SourceFile, read_set};
        use ecad_model::geometry::Point;
        // An artwork format command can follow a long plot header.
        let plot = format!(
            "G04 {}*%FSLAX24Y24*%%MOMM*%%TF.FileFunction,NonPlated,1,2,NPTH*%%ADD10C,1.6*%D10*X200000Y100000D03*M02*",
            "x".repeat(4096)
        );
        let board = read_set(&[
            SourceFile {
                name: "board-NPTH.gbr",
                text: &plot,
            },
            SourceFile {
                name: "board-NPTH.drl",
                text: "M48\nMETRIC\nT01C1.6\n%\nT01\nX20.0Y10.0\nM30\n",
            },
        ])
        .board
        .unwrap();
        // The Gerber drill file is read as holes (GB16); its hole duplicates the Excellon one
        // and counts once.
        assert!(board.graphics.is_empty(), "{:?}", board.graphics);
        assert_eq!(board.layers.len(), 1);
        assert_eq!(board.layers[0].layer, Layer::Drill);
        assert_eq!(board.holes.len(), 1);
        assert!(!board.holes[0].drill.plated);
        assert_eq!(board.holes[0].position, Point::new(20_000_000, 10_000_000));
        assert_eq!(board.holes[0].drill.diameter, 1_600_000);
    }
}
