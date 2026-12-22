//! Draws the pictures of the README with the library and the `ecad-raster` renderer.
//!
//! Usage: `render-docs-images <clockblock folder> <output folder>`, see `docs/images/README.md`.

use std::error::Error;
use std::path::Path;

use ecad_model::board::{Board, BoardText, TextRole};
use ecad_model::geometry::{HAlign, Text, TextStyle, VAlign};
use ecad_model::layer::{Layer, Side};
use ecad_model::{Design, Point};
use ecad_raster::{CaptureRequest, FrameSpec, ImageSpec, capture};
use gerber_tools::SourceFile;
use gerber_tools::odb::{self, OdbFile, Options};

/// Paths and contents.
type Files = Vec<(String, Vec<u8>)>;

/// What the macros of `macros.gbr` show, in flash order.
const MACROS: [(&str, i32, i32); 6] = [
    ("variables and arithmetic", 0, 0),
    ("thermal", 1, 0),
    ("moire", 2, 0),
    ("exposure off", 0, 1),
    ("polygons, turned", 1, 1),
    ("vector line and outline", 2, 1),
];

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = std::env::args().skip(1);
    let (Some(set), Some(out)) = (args.next(), args.next()) else {
        return Err("usage: render-docs-images <clockblock folder> <output folder>".into());
    };
    let out = Path::new(&out);
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));

    let mut files = read_tree(Path::new(&set))?;
    files.retain(|(name, _)| gerber_or_drill(name));
    let board = read_set(&files)?;
    draw(&board, 1.5, None, &[], &out.join("board-top.png"))?;
    let bottom = [Layer::BOTTOM_COPPER, Layer::BoardOutline];
    draw(
        &board,
        1.5,
        Some(&bottom),
        &[],
        &out.join("copper-bottom.png"),
    )?;

    let netlist = std::fs::read(here.join("clockblock.ipc"))?;
    files.push(("clockblock.ipc".to_owned(), netlist));
    let board = read_set(&files)?;
    let copper = [Layer::TOP_COPPER, Layer::BOTTOM_COPPER, Layer::BoardOutline];
    draw(
        &board,
        1.5,
        Some(&copper),
        &["LED_RING"],
        &out.join("net.png"),
    )?;

    let macros = std::fs::read(here.join("macros.gbr"))?;
    let mut board = read_set(&[("macros.gbr".to_owned(), macros)])?;
    for (label, column, row) in MACROS {
        board.texts.push(caption(label, column, row));
    }
    let shown = [Layer::TOP_COPPER, Layer::Silkscreen(Side::Top)];
    draw(&board, 1.0, Some(&shown), &[], &out.join("macros.png"))?;

    let job = read_tree(&here.join("../../../tests/odb/demo"))?;
    let list: Vec<OdbFile<'_>> = job
        .iter()
        .map(|(path, data)| OdbFile { path, data })
        .collect();
    let board = finish(odb::read_files("demo", &list, &Options::default())?)?;
    draw(&board, 0.5, None, &[], &out.join("odb.png"))
}

fn gerber_or_drill(name: &str) -> bool {
    let extension = name.rsplit('.').next().unwrap_or("");
    gerber_tools::layers::is_gerber_extension(extension)
        || gerber_tools::layers::is_drill_extension(extension)
}

/// Every file under `root`: its path from there and its contents.
fn read_tree(root: &Path) -> Result<Files, Box<dyn Error>> {
    let mut files = Vec::new();
    let mut folders = vec![root.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder)? {
            let path = entry?.path();
            if path.is_dir() {
                folders.push(path);
            } else {
                let name = path
                    .strip_prefix(root)?
                    .to_string_lossy()
                    .replace('\\', "/");
                files.push((name, std::fs::read(&path)?));
            }
        }
    }
    files.sort();
    Ok(files)
}

fn read_set(files: &[(String, Vec<u8>)]) -> Result<Board, Box<dyn Error>> {
    let texts: Vec<_> = files
        .iter()
        .map(|(name, data)| (name, String::from_utf8_lossy(data)))
        .collect();
    let set: Vec<SourceFile<'_>> = texts
        .iter()
        .map(|(name, text)| SourceFile { name, text })
        .collect();
    finish(gerber_tools::read_set(&set))
}

fn finish(design: Design) -> Result<Board, Box<dyn Error>> {
    for d in &design.diagnostics {
        println!("{:?} {}: {}", d.severity, d.code, d.message);
    }
    Ok(design.board.ok_or("no board")?)
}

/// A caption under one macro.
fn caption(label: &str, column: i32, row: i32) -> BoardText {
    let position = Point::from_mm(f64::from(column) * 5.0, f64::from(row).mul_add(-5.5, -2.5));
    BoardText {
        layer: Layer::Silkscreen(Side::Top),
        text: Text {
            text: label.to_owned(),
            position,
            rotation: 0.0,
            style: TextStyle {
                height: 260_000,
                width: 240_000,
                thickness: 38_000,
                h_align: HAlign::Center,
                v_align: VAlign::Middle,
                ..TextStyle::default()
            },
            visible: true,
        },
        role: TextRole::Plain,
        component: None,
        knockout: false,
        frame: None,
    }
}

fn draw(
    board: &Board,
    margin_mm: f32,
    layers: Option<&[Layer]>,
    nets: &[&str],
    file: &Path,
) -> Result<(), Box<dyn Error>> {
    let nets = (0..board.nets.len())
        .filter(|&i| nets.contains(&board.nets[i].name.as_str()))
        .collect();
    let request = CaptureRequest {
        frame: FrameSpec {
            margin_mm,
            max_width: 1400,
            max_height: 1200,
            ..FrameSpec::default()
        },
        images: vec![ImageSpec {
            layers: layers.map(<[Layer]>::to_vec),
            nets,
            ..ImageSpec::default()
        }],
    };
    let captured = capture(board, &request).map_err(|e| format!("{e:?}"))?;
    std::fs::write(
        file,
        captured.images[0].to_png().map_err(|e| format!("{e:?}"))?,
    )?;
    println!("{}", file.display());
    Ok(())
}
