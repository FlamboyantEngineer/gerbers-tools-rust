//! Reads Gerber (RS-274X with X2 attributes) and Excellon drill files into the format-neutral
//! [`ecad_model`] board, so a fabrication set shows in the same 2D viewer as a KiCad or Altium
//! board.
//!
//! Each Gerber file becomes the graphics of one board layer, identified from its X2
//! `FileFunction` attribute or, failing that, its file name. Drill files become holes. The
//! profile (outline) layer becomes the board outline.
//!
//! This is a clean implementation of the published Gerber and Excellon formats, dual-licensed
//! MIT OR Apache-2.0.

#![forbid(unsafe_code)]

pub mod aperture;
pub mod excellon;
pub mod gerber;
mod groups;
pub mod layers;

use ecad_model::board::{Board, Drill, Graphic, Hole};
use ecad_model::geometry::{Shape, Stroke};
use ecad_model::layer::{Layer, LayerInfo};
use ecad_model::{Design, Diagnostic, SourceFormat};

pub use groups::{GerberGroup, group_files, read_group};
pub use layers::{FileKind, identify};

/// One input file: its name and contents.
#[derive(Debug, Clone, Copy)]
pub struct SourceFile<'a> {
    /// File name, used to identify the layer when the file has no X2 attributes.
    pub name: &'a str,
    /// File text.
    pub text: &'a str,
}

/// Reads a set of Gerber and drill files as one board.
///
/// Files that are neither Gerber nor Excellon are skipped with a diagnostic. Unidentified
/// Gerber layers are kept as user layers, named after their file.
pub fn read_set(files: &[SourceFile<'_>]) -> Design {
    let name = files.first().map_or("gerbers", |f| f.name);
    read_layers(name, files.iter().copied().map(|f| (f, None)))
}

fn read_layers<'a>(
    name: &str,
    files: impl IntoIterator<Item = (SourceFile<'a>, Option<&'a str>)>,
) -> Design {
    let mut design = Design::new(SourceFormat::Gerber, name);
    let mut board = Board::default();
    let mut user = 0u8;
    let mut inner: Vec<(u8, Layer)> = Vec::new();
    let mut outline_shapes: Vec<Shape> = Vec::new();
    let mut outline_layer_graphics: Vec<Graphic> = Vec::new();
    for (f, function) in files {
        let kind = layers::identify_with(f.name, f.text, function);
        match kind {
            FileKind::Drill { plated } => {
                let d = excellon::read(f.text);
                for w in d.warnings {
                    design.diagnostics.push(Diagnostic::warning(
                        "gerber.drill",
                        format!("{}: {w}", f.name),
                    ));
                }
                for h in d.holes {
                    let plated = h.plated.or(plated).unwrap_or(true);
                    let (dx, dy) = ((h.end.x - h.start.x) as f64, (h.end.y - h.start.y) as f64);
                    let length = dx.hypot(dy);
                    let center = ecad_model::Point::new(
                        i64::midpoint(h.start.x, h.end.x),
                        i64::midpoint(h.start.y, h.end.y),
                    );
                    board.holes.push(Hole {
                        position: center,
                        drill: Drill {
                            diameter: h.diameter,
                            slot_length: (length > 0.0).then(|| length.round() as i64 + h.diameter),
                            plated,
                            ..Drill::default()
                        },
                        rotation: dy.atan2(dx).to_degrees(),
                    });
                }
                board.layers.push(LayerInfo {
                    layer: Layer::Drill,
                    name: f.name.to_owned(),
                    color: None,
                });
            }
            FileKind::Gerber(layer) => {
                let img = gerber::read(f.text);
                for w in img.warnings {
                    design.diagnostics.push(Diagnostic::warning(
                        "gerber.syntax",
                        format!("{}: {w}", f.name),
                    ));
                }
                let layer = layer.unwrap_or_else(|| {
                    user = user.saturating_add(1);
                    Layer::User(user)
                });
                if let Layer::Copper(n) = layer
                    && n != 0
                    && n != 255
                {
                    inner.push((n, layer));
                }
                board.layers.push(LayerInfo {
                    layer,
                    name: f.name.to_owned(),
                    color: None,
                });
                for it in img.items {
                    let net = it.net.as_deref().map(|n| board.intern_net(n));
                    let g = Graphic {
                        layer,
                        shape: it.shape,
                        stroke: Stroke {
                            width: it.width,
                            ..Stroke::default()
                        },
                        filled: it.filled,
                        component: None,
                        net,
                        clear: it.clear,
                    };
                    if layer == Layer::BoardOutline {
                        outline_shapes.push(g.shape.clone());
                        outline_layer_graphics.push(g);
                    } else {
                        board.graphics.push(g);
                    }
                }
            }
            FileKind::Unknown => design.diagnostics.push(Diagnostic::info(
                "gerber.skipped",
                format!("{} is not a Gerber or drill file", f.name),
            )),
        }
    }
    let has_bottom = board.layers.iter().any(|l| l.layer == Layer::Copper(255));
    let max_inner = inner.iter().map(|(n, _)| *n).max().unwrap_or(0);
    let has_top = board.layers.iter().any(|l| l.layer == Layer::Copper(0));
    board.copper_layer_count = u8::from(has_top) + max_inner + u8::from(has_bottom);
    if !outline_shapes.is_empty() {
        let assembled = ecad_model::outline::assemble(&outline_shapes, 10_000);
        if assembled.outlines.is_empty() {
            board.graphics.extend(outline_layer_graphics);
        } else {
            board.outlines = assembled.outlines;
            board.cutouts = assembled.cutouts;
        }
    }
    design.board = Some(board);
    design
}

/// Reads a single Gerber or drill file as a board with one layer.
pub fn read_file(name: &str, text: &str) -> Design {
    read_set(&[SourceFile { name, text }])
}
