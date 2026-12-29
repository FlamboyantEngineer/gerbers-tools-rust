//! Gerber job files (`.gbrjob`): the files of a board, and what is said about it as a whole.
//!
//! ```
//! use gerber_tools::job;
//!
//! let job = job::read(br#"{"GeneralSpecs": {"BoardThickness": 0.8}, "FilesAttributes": [
//!     {"Path": "amp-F_Cu.gbr", "FileFunction": "Copper,L1,Top"}]}"#)?;
//! assert_eq!(job.files[0].path, "amp-F_Cu.gbr");
//! assert_eq!(job.thickness, Some(800_000));
//! # Ok::<(), gerber_tools::JobProblem>(())
//! ```

use ecad_model::geometry::{Color, Coord, NM_PER_MM, Size};
use ecad_model::layer::{Layer, Side, StackEntry, StackMaterial};
use ecad_model::stackup::{BuildOptions, EdgeConnector, MaterialProperties};
use serde_json::Value;

use crate::error::JobProblem;
use crate::warning;

/// What a job file says.
#[derive(Debug, Clone, Default, PartialEq)]
#[non_exhaustive]
pub struct Job {
    /// The files it lists, in order.
    pub files: Vec<JobFile>,
    /// Number of copper layers.
    pub layer_count: Option<u8>,
    /// Width and height of the board.
    pub size: Option<Size>,
    /// Thickness of the board.
    pub thickness: Option<Coord>,
    /// Surface finish, such as `ENIG`.
    pub finish: Option<String>,
    /// The layers the board is built from, top to bottom. A layer of a kind that the board model
    /// has no material for is left out.
    pub stackup: Vec<StackEntry>,
    /// Controlled impedance, plated edges and contacts on the edge, as far as the file states them.
    pub build: BuildOptions,
    /// The program that wrote the file, with its vendor and version (`KiCad Pcbnew 9.0.1`).
    pub generator: Option<String>,
}

/// One file of a [`Job`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct JobFile {
    /// Path from the folder of the job file, as written.
    pub path: String,
    /// `FileFunction`, comma-separated.
    pub function: Option<String>,
    /// `FilePolarity`.
    pub polarity: Option<String>,
}

/// Reads a job file: UTF-8, or Latin-1 when it is not valid UTF-8.
///
/// # Errors
///
/// When it is not JSON, or has no list of files.
pub fn read(bytes: &[u8]) -> Result<Job, JobProblem> {
    let value: Value =
        serde_json::from_str(&warning::decode(bytes)).map_err(|_| JobProblem::NotJson)?;
    let entries = value
        .get("FilesAttributes")
        .and_then(Value::as_array)
        .ok_or(JobProblem::NoFileList)?;
    let general = value.get("GeneralSpecs");
    let general = |key: &str| general.and_then(|g| g.get(key));
    let stackup = value.get("MaterialStackup").and_then(Value::as_array);
    let software = value
        .get("Header")
        .and_then(|h| h.get("GenerationSoftware"));
    let software = ["Vendor", "Application", "Version"]
        .iter()
        .filter_map(|key| software?.get(key)?.as_str());
    Ok(Job {
        files: entries.iter().filter_map(file).collect(),
        layer_count: general("LayerNumber")
            .and_then(Value::as_u64)
            .and_then(|n| u8::try_from(n).ok()),
        size: general("Size").and_then(size),
        thickness: general("BoardThickness")
            .and_then(millimetres)
            .filter(|t| *t > 0),
        finish: general("Finish").and_then(text),
        stackup: stackup.map_or_else(Vec::new, |rows| stack(rows)),
        build: {
            let is_set = |key: &str| general(key).and_then(Value::as_bool) == Some(true);
            BuildOptions {
                impedance_controlled: is_set("ImpedanceControlled"),
                edge_connector: if is_set("EdgeConnectorBevelled") {
                    EdgeConnector::Bevelled
                } else if is_set("EdgeConnector") {
                    EdgeConnector::Plain
                } else {
                    EdgeConnector::None
                },
                edge_plating: is_set("EdgePlating"),
            }
        },
        generator: generator(software),
    })
}

/// The names of a program as one text; `None` when all are empty.
pub(crate) fn generator<'a>(names: impl Iterator<Item = &'a str>) -> Option<String> {
    let names: Vec<&str> = names.map(str::trim).filter(|n| !n.is_empty()).collect();
    (!names.is_empty()).then(|| names.join(" "))
}

fn file(item: &Value) -> Option<JobFile> {
    let function = match item.get("FileFunction") {
        Some(Value::String(v)) => Some(v.clone()),
        Some(Value::Array(v)) => v
            .iter()
            .map(Value::as_str)
            .collect::<Option<Vec<_>>>()
            .map(|tokens| tokens.join(",")),
        _ => None,
    };
    Some(JobFile {
        path: item.get("Path")?.as_str()?.to_owned(),
        function,
        polarity: item
            .get("FilePolarity")
            .and_then(Value::as_str)
            .map(str::to_owned),
    })
}

fn text(value: &Value) -> Option<String> {
    value.as_str().filter(|t| !t.is_empty()).map(str::to_owned)
}

/// A number, also one written as a string.
fn number(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| warning::finite(value.as_str()?))
        .filter(|v| v.is_finite())
}

/// The size of a board, below 100 m on each side.
fn size(value: &Value) -> Option<Size> {
    let side = |key: &str| {
        let side = number(value.get(key)?)?;
        (side > 0.0 && side < 100_000.0).then(|| (side * NM_PER_MM).round() as Coord)
    };
    Some(Size {
        width: side("X")?,
        height: side("Y")?,
    })
}

/// A length below one metre.
fn millimetres(value: &Value) -> Option<Coord> {
    number(value)
        .filter(|t| (0.0..1000.0).contains(t))
        .map(|t| (t * NM_PER_MM).round() as Coord)
}

/// The rows of a stack. Copper is numbered from the top, and what lies above the first copper is on
/// the top side.
fn stack(rows: &[Value]) -> Vec<StackEntry> {
    let kind = |row: &Value| {
        let kind = row.get("Type")?.as_str()?.to_ascii_lowercase();
        Some(match kind.as_str() {
            "copper" => StackMaterial::Copper,
            "dielectric" => StackMaterial::Dielectric,
            "soldermask" => StackMaterial::SolderMask,
            "legend" => StackMaterial::Silkscreen,
            "solderpaste" => StackMaterial::SolderPaste,
            _ => return None,
        })
    };
    let coppers = rows
        .iter()
        .filter(|r| kind(r) == Some(StackMaterial::Copper));
    let coppers = coppers.count();
    let mut copper = 0;
    let mut entries = Vec::new();
    for row in rows {
        let Some(material) = kind(row) else {
            continue;
        };
        let side = if copper == 0 { Side::Top } else { Side::Bottom };
        let layer = match material {
            StackMaterial::Copper => {
                copper += 1;
                Some(match copper {
                    1 => Layer::TOP_COPPER,
                    n if n == coppers => Layer::BOTTOM_COPPER,
                    n => Layer::Copper(u8::try_from(n - 1).unwrap_or(u8::MAX - 1)),
                })
            }
            StackMaterial::SolderMask => Some(Layer::SolderMask(side)),
            StackMaterial::Silkscreen => Some(Layer::Silkscreen(side)),
            StackMaterial::SolderPaste => Some(Layer::SolderPaste(side)),
            _ => None,
        };
        let text = |key: &str| row.get(key).and_then(text);
        entries.push(StackEntry {
            layer,
            material,
            thickness: row.get("Thickness").and_then(millimetres).unwrap_or(0),
            name: text("Name").unwrap_or_default(),
            color: text("Color").and_then(|c| color(&c)),
            dielectric_constant: row.get("DielectricConstant").and_then(number),
            loss_tangent: row.get("LossTangent").and_then(number),
            substance: text("Material").unwrap_or_default(),
            properties: MaterialProperties {
                description: text("Notes"),
                ..MaterialProperties::default()
            },
            ..StackEntry::default()
        });
    }
    entries
}

/// A colour as job files write it: `R20G51B36`, `#143324` or the name of a usual ink.
fn color(text: &str) -> Option<Color> {
    let part = |from: char, to: Option<char>| {
        let rest = text.split_once(from)?.1;
        let digits = to.map_or(Some(rest), |to| Some(rest.split_once(to)?.0))?;
        digits.parse::<u8>().ok()
    };
    if let (true, Some(r), Some(g), Some(b)) = (
        text.starts_with('R'),
        part('R', Some('G')),
        part('G', Some('B')),
        part('B', None),
    ) {
        return Some(Color::rgb(r, g, b));
    }
    Some(match text.to_ascii_lowercase().as_str() {
        "green" => Color::rgb(24, 98, 56),
        "red" => Color::rgb(168, 28, 36),
        "blue" => Color::rgb(26, 68, 148),
        "purple" => Color::rgb(74, 36, 112),
        "black" => Color::rgb(24, 24, 26),
        "white" => Color::rgb(240, 240, 236),
        "yellow" => Color::rgb(222, 184, 32),
        _ => return text.parse().ok(),
    })
}
