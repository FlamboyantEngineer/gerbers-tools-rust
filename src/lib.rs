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
pub mod warning;

use ecad_model::board::{Board, Drill, Graphic, Hole};
use ecad_model::geometry::{Shape, Stroke};
use ecad_model::layer::{Layer, LayerInfo};
use ecad_model::{Design, Diagnostic, SourceFormat};

pub use warning::Warning;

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
                let d = excellon::read_named(f.name, f.text.as_bytes(), function);
                report(&mut design, f.name, &d.warnings);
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
                        span: None,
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
                report(&mut design, f.name, &img.warnings);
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
                "gerber.layers.unknown-file",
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

/// Turns one file's warnings into diagnostics, one per kind, naming the file.
fn report(design: &mut Design, file: &str, warnings: &[Warning]) {
    for w in warnings {
        design.diagnostics.push(Diagnostic {
            severity: w.severity,
            code: w.code.to_owned(),
            message: format!("{file}: {}", w.text()),
        });
    }
}

/// Reads a single Gerber or drill file as a board with one layer.
pub fn read_file(name: &str, text: &str) -> Design {
    read_set(&[SourceFile { name, text }])
}

#[cfg(test)]
mod golden {
    //! Guards for refactors: the whole model read from every fixture must not change. The hash
    //! is of the model's `Debug` text; when a deliberate change alters the output, check the
    //! difference and paste the new value from the failure message.

    fn fnv(h: u64, text: &str) -> u64 {
        text.bytes()
            .fold(h, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3))
    }

    fn files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                files(&p, out);
            } else if p.extension().is_some_and(|x| x != "md") {
                out.push(p);
            }
        }
    }

    #[test]
    fn fixture_models_are_unchanged() {
        let mut paths = Vec::new();
        files(std::path::Path::new("tests/fixtures"), &mut paths);
        paths.sort();
        assert!(paths.len() > 60);
        let mut all = 0xcbf2_9ce4_8422_2325;
        let mut each = Vec::new();
        for p in &paths {
            let text = std::fs::read_to_string(p).unwrap();
            let name = p.file_name().unwrap().to_str().unwrap();
            let one = format!("{:?}", crate::read_file(name, &text));
            all = fnv(all, &one);
            each.push(format!("{name} {:#018x}", fnv(0xcbf2_9ce4_8422_2325, &one)));
        }
        assert_eq!(
            all, 0x8328_1393_493c_1252,
            "models changed, hash is now {all:#018x}: {each:#?}"
        );
    }
}
