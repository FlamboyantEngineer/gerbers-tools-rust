//! ODB++ jobs: a hand-written two-sided job with a negative plane (tests/odb/demo), read as
//! a file tree, as a .tgz and as a .zip.

use std::fmt::Write as _;
use std::path::Path;

use ecad_model::board::{PadKind, PadShape};
use ecad_model::geometry::{Point, Shape};
use ecad_model::layer::{Layer, LayerSpan, Side};
use ecad_model::{Board, Design, SourceFormat};
use gerber_tools::Error;
use gerber_tools::odb::{self, Limits, OdbFile, Options};

fn demo_files() -> Vec<(String, Vec<u8>)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/odb/demo");
    let mut out = Vec::new();
    let mut stack = vec![root.clone()];
    while let Some(dir) = stack.pop() {
        for e in std::fs::read_dir(&dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                stack.push(p);
            } else {
                let rel = p
                    .strip_prefix(&root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                out.push((format!("demo/{rel}"), std::fs::read(&p).unwrap()));
            }
        }
    }
    out.sort();
    out
}

fn read_tree(files: &[(String, Vec<u8>)]) -> Design {
    let list: Vec<OdbFile<'_>> = files
        .iter()
        .map(|(p, d)| OdbFile { path: p, data: d })
        .collect();
    odb::read_files("demo", &list, &Options::default()).unwrap()
}

fn mm(x: f64, y: f64) -> Point {
    Point::from_mm(x, y)
}

fn check_demo(d: &Design) {
    assert_eq!(d.source.format, SourceFormat::OdbPlusPlus);
    assert_eq!(d.source.version.as_deref(), Some("8.1"));
    let errors: Vec<_> = d
        .diagnostics
        .iter()
        .filter(|x| x.severity != ecad_model::Severity::Info)
        .collect();
    assert!(errors.is_empty(), "{errors:?}");
    let b: &Board = d.board.as_ref().unwrap();

    // Layers: three copper, the middle one a negative plane; the misc layer is left out.
    assert_eq!(b.copper_layer_count, 3);
    assert_eq!(b.negative_planes, vec![Layer::Copper(1)]);
    let names: Vec<&str> = b.layers.iter().map(|l| l.name.as_str()).collect();
    assert!(
        names.contains(&"SMT") && names.contains(&"GND"),
        "{names:?}"
    );
    assert!(!names.contains(&"NOTES"));
    assert!(
        b.layers
            .iter()
            .any(|l| l.layer == Layer::SolderMask(Side::Bottom))
    );

    // Outline with a round cut-out.
    assert_eq!(b.outlines.len(), 1);
    assert_eq!(b.cutouts.len(), 1);

    // Nets.
    let sig = b.net_by_name("SIG").unwrap();
    let gnd = b.net_by_name("GND").unwrap();
    assert_eq!(b.nets.len(), 2);

    // Components: value, height, properties, bottom frame.
    assert_eq!(b.components.len(), 3);
    let u1 = &b.components[0];
    assert_eq!((u1.designator.as_str(), u1.value.as_str()), ("U1", "10 k"));
    assert_eq!(u1.footprint, "SOT2");
    assert_eq!(u1.height, Some(1_200_000));
    assert_eq!(
        u1.properties.get("description").map(String::as_str),
        Some("Test part")
    );
    assert_eq!(
        u1.properties.get("part_name").map(String::as_str),
        Some("PART-U1")
    );
    let r1 = b.components.iter().find(|c| c.designator == "R1").unwrap();
    assert_eq!(r1.side, Side::Bottom);
    assert_eq!(r1.value, "100R");
    assert!((r1.rotation - 270.0).abs() < 1e-9, "{}", r1.rotation);
    // The package's pin 1 at (-1, 0) lands on the pad written at (16, 6).
    assert_eq!(r1.local_to_board(mm(-1.0, 0.0)), mm(16.0, 6.0));

    // Pads: numbers, nets, rotation, the through-hole pin with its drill.
    assert_eq!(b.pads.len(), 5, "{:#?}", b.pads);
    let pad = |c: &str, n: &str| {
        let id = b.components.iter().position(|x| x.designator == c).unwrap();
        b.pads
            .iter()
            .find(|p| p.component == Some(id) && p.number == n)
            .unwrap_or_else(|| panic!("{c}.{n}"))
    };
    let u1_2 = pad("U1", "2");
    assert_eq!(u1_2.net, Some(sig));
    assert_eq!(u1_2.position, mm(7.0, 5.0));
    assert!((u1_2.rotation - 270.0).abs() < 1e-9);
    assert_eq!(u1_2.shape, PadShape::Rect);
    assert_eq!(u1_2.kind, PadKind::Smd);
    assert_eq!(
        u1_2.copper,
        Some(LayerSpan {
            from: Layer::TOP_COPPER,
            to: Layer::TOP_COPPER
        })
    );
    assert_eq!(pad("U1", "1").net, Some(gnd));
    let r1_1 = pad("R1", "1");
    assert_eq!(r1_1.net, Some(sig));
    assert_eq!(r1_1.copper.unwrap().from, Layer::BOTTOM_COPPER);
    let j1 = pad("J1", "1");
    assert_eq!(j1.kind, PadKind::ThroughHole);
    assert_eq!(j1.copper, Some(LayerSpan::THROUGH));
    let drill = j1.drill.unwrap();
    assert!(drill.plated);
    assert_eq!(drill.diameter, 300_000);
    // No land on the plane layer.
    assert!(
        j1.layer_overrides
            .iter()
            .any(|(l, c)| *l == Layer::Copper(1) && c.size.width == 0)
    );

    // The via spans the drill layer, with no land on the plane.
    assert_eq!(b.vias.len(), 1);
    let v = &b.vias[0];
    assert_eq!(
        (v.position, v.diameter, v.drill),
        (mm(12.0, 5.0), 600_000, 300_000)
    );
    assert_eq!(v.net, Some(sig));
    assert_eq!(v.land_on(Layer::Copper(1)), None);
    assert_eq!(v.land_on(Layer::BOTTOM_COPPER), Some(600_000));

    // Traces: a line on top, an arc on the bottom.
    assert_eq!(b.tracks.len(), 2);
    assert!(
        b.tracks
            .iter()
            .all(|t| t.net == Some(sig) && t.width == 250_000)
    );
    assert!(
        b.tracks
            .iter()
            .any(|t| matches!(t.shape, Shape::Arc { .. }))
    );

    // The plane surface becomes a zone of GND.
    assert_eq!(b.zones.len(), 1);
    assert_eq!(b.zones[0].net, Some(gnd));

    // Holes not owned by a pin or via: an unplated hole and a plated slot.
    assert_eq!(b.holes.len(), 2);
    let npth = b.holes.iter().find(|h| !h.drill.plated).unwrap();
    assert_eq!(npth.drill.diameter, 1_000_000);
    let slot = b
        .holes
        .iter()
        .find(|h| h.drill.slot_length.is_some())
        .unwrap();
    assert_eq!(slot.drill.slot_length, Some(2_300_000));

    // Graphics: user symbol, square line, negative pad, plane features, mask, silk, outlines.
    let on = |l: Layer| b.graphics.iter().filter(move |g| g.layer == l);
    assert_eq!(on(Layer::BoardOutline).count(), 2);
    assert_eq!(on(Layer::TOP_COPPER).count(), 3);
    assert_eq!(on(Layer::TOP_COPPER).filter(|g| g.clear).count(), 1);
    assert_eq!(
        on(Layer::Copper(1)).count(),
        5,
        "thermal spokes split the ring in four"
    );
    assert_eq!(on(Layer::SolderMask(Side::Top)).count(), 2);
    assert_eq!(on(Layer::Fabrication(Side::Top)).count(), 2);
    assert_eq!(on(Layer::Fabrication(Side::Bottom)).count(), 1);
    assert_eq!(b.texts.len(), 1);
    assert_eq!(b.texts[0].text.text, "ODB demo");

    // Stack-up: the core's 1.5 mm and two 1 oz foils (the plane's foil uses the default).
    assert!(b.stackup.iter().any(|e| e.thickness == 1_500_000));
    assert!(
        b.thickness > 1_500_000 && b.thickness < 1_700_000,
        "{}",
        b.thickness
    );
}

/// GT-ODB-7.9: only a host that wants routed lengths pays for them.
#[test]
fn lengths_are_measured_when_the_host_asks() {
    let mut board = read_tree(&demo_files()).board.unwrap();
    assert!(board.lengths.is_empty());
    board.update_lengths();
    assert!(!board.lengths.is_empty());
}

#[test]
fn reads_a_file_tree() {
    check_demo(&read_tree(&demo_files()));
}

#[test]
fn kicad_copper_thickness_is_not_a_weight_in_ounces() {
    let mut files = demo_files();
    for (path, data) in &mut files {
        match path.as_str() {
            "demo/misc/info" => *data = b"UNITS=MM\nODB_SOURCE=KiCad EDA\n".to_vec(),
            "demo/steps/pcb/layers/top/attrlist" => {
                *data = b"UNITS=MM\n.layer_dielectric=0.0350\n.copper_weight=35.0\n".to_vec();
            }
            _ => {}
        }
    }
    let board = read_tree(&files).board.unwrap();
    let top = board
        .stackup
        .iter()
        .find(|e| e.layer == Some(Layer::TOP_COPPER))
        .unwrap();
    assert_eq!(top.thickness, 35_000);
    assert_eq!(board.thickness, 1_500_000 + 35_000 + 2 * 34_798);
}

#[test]
fn mask_thickness_and_blind_drill_depth_do_not_replace_a_missing_core() {
    let mut files = demo_files();
    files.retain(|(path, _)| path != "demo/steps/pcb/layers/core/attrlist");
    files.push((
        "demo/steps/pcb/layers/smt/attrlist".to_owned(),
        b"UNITS=MM\n.layer_dielectric = 0.015\n".to_vec(),
    ));
    for (path, data) in &mut files {
        if path == "demo/steps/pcb/layers/drill/tools" {
            *data = String::from_utf8_lossy(data)
                .replace("THICKNESS=1600", "THICKNESS=1750")
                .into_bytes();
        }
    }
    assert_eq!(read_tree(&files).board.unwrap().thickness, 1_750_000);
    for (path, data) in &mut files {
        if path == "demo/matrix/matrix" {
            *data = String::from_utf8_lossy(data)
                .replace("END_NAME=BOT", "END_NAME=GND")
                .into_bytes();
        }
    }
    assert_eq!(
        read_tree(&files).board.unwrap().thickness,
        ecad_model::layer::DEFAULT_BOARD_THICKNESS
    );
}

/// The demo job with one more drill layer `BD` from the bottom to the plane, as KiCad 11 writes
/// a backdrill (`ADD_TYPE=BACKDRILL`, a non-plated hole tagged to the via's subnet), or as a
/// plain drill layer when `add_type` is empty.
fn with_backdrill(add_type: &str) -> Vec<(String, Vec<u8>)> {
    let mut files = demo_files();
    for (path, data) in &mut files {
        let text = String::from_utf8(data.clone()).unwrap();
        let text = match path.as_str() {
            "demo/matrix/matrix" => format!(
                "{text}\nLAYER {{\n    ROW=20\n    CONTEXT=BOARD\n    TYPE=DRILL\n    NAME=BD\n    \
                 POLARITY=POSITIVE\n    START_NAME=BOT\n    END_NAME=GND\n    {add_type}\n}}\n"
            ),
            "demo/steps/pcb/eda/data" => text
                .replace("\r\n", "\n")
                .replace("LYR top gnd bot drill\n", "LYR top gnd bot drill bd\n")
                .replace("FID H 3 0\n", "FID H 3 0\nFID H 4 0\n"),
            _ => continue,
        };
        assert_ne!(text.as_bytes(), &data[..], "{path}");
        *data = text.into_bytes();
    }
    files.push((
        "demo/steps/pcb/layers/bd/features".to_owned(),
        b"UNITS=MM\n$0 r500\n@0 .drill\n&0 x\nP 12 5 0 P 0 0 8 0;0=1\n".to_vec(),
    ));
    files
}

#[test]
fn a_backdrill_is_not_another_via() {
    let d = read_tree(&with_backdrill("ADD_TYPE=BACKDRILL"));
    check_demo(&d);
    assert!(
        d.diagnostics
            .iter()
            .any(|x| x.code == "odb.drill.backdrill"),
        "{:?}",
        d.diagnostics
    );
    let demo = read_tree(&demo_files());
    let holes = |d: &Design| d.board.as_ref().unwrap().holes.len();
    assert_eq!(holes(&d), holes(&demo));

    // A non-plated hole tagged to a via on a plain drill layer is a hole, not a via.
    let d = read_tree(&with_backdrill(""));
    let b = d.board.as_ref().unwrap();
    assert_eq!(b.vias.len(), 1);
    assert_eq!(b.vias[0].drill, 300_000);
    assert_eq!(holes(&d), holes(&demo) + 1);
    let bottom_drill = b
        .holes
        .iter()
        .find(|h| h.position == mm(12.0, 5.0))
        .unwrap();
    assert_eq!(
        bottom_drill.span,
        Some(LayerSpan {
            from: Layer::Copper(1),
            to: Layer::BOTTOM_COPPER,
        })
    );
}

#[test]
fn off_center_drills_stay_in_the_rotated_pad_frame() {
    for (feature, center, length) in [
        ("P 2.1 5 0 P 2 0", mm(2.1, 5.0), None),
        ("L 2 4.95 2 5.15 0 P 2", mm(2.0, 5.05), Some(500_000)),
    ] {
        let mut files = demo_files();
        for (path, data) in &mut files {
            let text = String::from_utf8_lossy(data);
            let text = match path.as_str() {
                "demo/steps/pcb/layers/top/features" => {
                    text.replace("P 2 5 2 P 0 0", "P 2 5 2 P 0 1")
                }
                "demo/steps/pcb/layers/drill/features" => text.replace("P 2 5 0 P 2 0", feature),
                _ => continue,
            };
            *data = text.into_bytes();
        }
        let b = read_tree(&files).board.unwrap();
        let pad = b.pads.iter().find(|p| p.position == mm(2.0, 5.0)).unwrap();
        assert!((pad.rotation - 270.0).abs() < 1e-9);
        let drill = pad.drill.unwrap();
        assert_eq!(drill.center(pad.position, pad.rotation), center);
        assert_eq!(drill.slot_length, length);
        if length.is_some() {
            let bbox = drill.contour(pad.position, pad.rotation).bbox();
            assert_eq!((bbox.width(), bbox.height()), (300_000, 500_000));
        }
    }
}

#[test]
fn mirrored_chamfers_and_per_layer_pad_angles_survive_import() {
    let mut files = demo_files();
    for (path, data) in &mut files {
        let orientation = match path.as_str() {
            "demo/steps/pcb/layers/top/features" => 4,
            "demo/steps/pcb/layers/bot/features" => 5,
            _ => continue,
        };
        *data = String::from_utf8_lossy(data)
            .replace("$2 r600", "$2 r600\n$6 rect1400x800xc100x1")
            .replace("P 2 5 2 P 0 0", &format!("P 2 5 6 P 0 {orientation}"))
            .into_bytes();
    }
    let board = read_tree(&files).board.unwrap();
    let pad = board
        .pads
        .iter()
        .find(|p| p.position == mm(2.0, 5.0))
        .unwrap();
    assert!(matches!(
        pad.shape,
        PadShape::Chamfered {
            corners: [true, false, false, false],
            ..
        }
    ));
    let bottom = pad.copper_on(Layer::BOTTOM_COPPER).unwrap();
    let placed = pad.placed_polygons(&bottom, 0);
    let outline = &placed[0].outline;
    assert_eq!(outline.bbox().min, mm(1.6, 4.3));
    assert_eq!(outline.bbox().max, mm(2.4, 5.7));
    // Mirroring moves corner 1 to the top left. The bottom land is turned
    // clockwise before that, so its bottom left corner is cut.
    let points = outline.flatten(1.0);
    assert!(!points.contains(&mm(1.6, 4.3)));
    assert!(points.contains(&mm(1.7, 4.3)));
    assert!(points.contains(&mm(1.6, 4.4)));
}

#[test]
fn coincident_features_of_one_pin_keep_both_copper_outlines() {
    let mut files = demo_files();
    for (path, data) in &mut files {
        let text = String::from_utf8_lossy(data);
        *data = match path.as_str() {
            "demo/steps/pcb/layers/top/features" => format!("{text}\nP 2 5 1 P 0 0\n"),
            "demo/steps/pcb/eda/data" => text.replace("FID C 0 7", "FID C 0 7\nFID C 0 9"),
            _ => continue,
        }
        .into_bytes();
    }
    let board = read_tree(&files).board.unwrap();
    let pad = board
        .pads
        .iter()
        .find(|p| p.position == mm(2.0, 5.0))
        .unwrap();
    let top = pad.copper_on(Layer::TOP_COPPER).unwrap();
    assert_eq!(pad.placed_polygons(&top, 0).len(), 2);
    assert_eq!(top.size.width, 1_000_000);
}

#[test]
fn via_lands_without_drill_features_keep_their_net() {
    let mut files = demo_files();
    files.retain(|(p, _)| p != "demo/steps/pcb/layers/drill/features");
    let b = read_tree(&files).board.unwrap();
    assert_eq!(b.vias.len(), 0);
    // The inner negative plane also has an antipad at this position.
    let sig = b.net_by_name("SIG").unwrap();
    for layer in [Layer::TOP_COPPER, Layer::BOTTOM_COPPER] {
        let land = b
            .graphics
            .iter()
            .find(|g| g.layer == layer && g.shape.bbox().center() == mm(12.0, 5.0))
            .unwrap();
        assert_eq!(land.net, Some(sig));
    }
}

#[test]
fn reads_compressed_feature_files() {
    let mut files = demo_files();
    files.retain(|(p, _)| p != "demo/steps/pcb/layers/sst/features");
    let packed = std::fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/odb/compress/sst-features.Z"),
    )
    .unwrap();
    files.push(("demo/steps/pcb/layers/sst/features.Z".to_owned(), packed));
    check_demo(&read_tree(&files));
}

fn tar(files: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    for (name, data) in files {
        let mut h = vec![0u8; 512];
        h[..name.len()].copy_from_slice(name.as_bytes());
        h[100..107].copy_from_slice(b"0000644");
        h[124..135].copy_from_slice(format!("{:011o}", data.len()).as_bytes());
        h[156] = b'0';
        h[257..263].copy_from_slice(b"ustar\0");
        h[148..156].copy_from_slice(b"        ");
        let sum: u32 = h.iter().map(|&b| u32::from(b)).sum();
        h[148..155].copy_from_slice(format!("{sum:06o}\0").as_bytes());
        out.extend(h);
        out.extend(data);
        out.resize(out.len().div_ceil(512) * 512, 0);
    }
    out.extend([0u8; 1024]);
    out
}

/// CRC-32 of gzip and zip, one bit at a time.
fn crc32(data: &[u8]) -> u32 {
    !data.iter().fold(!0u32, |c, &b| {
        (0..8).fold(c ^ u32::from(b), |c, _| {
            c >> 1 ^ if c & 1 == 1 { 0xEDB8_8320 } else { 0 }
        })
    })
}

fn gzip(data: &[u8]) -> Vec<u8> {
    let mut gz = vec![0x1F, 0x8B, 8, 0, 0, 0, 0, 0, 0, 3];
    gz.extend(miniz_oxide::deflate::compress_to_vec(data, 6));
    gz.extend(crc32(data).to_le_bytes());
    gz.extend((data.len() as u32).to_le_bytes());
    gz
}

/// Whether `bytes` is told to be a job, from memory and from a reader alike, and the names agree
/// with what unpacking gives.
fn is_job(name: &str, bytes: &[u8]) -> bool {
    let unpacked = odb::archive::unpack(name, bytes, &Limits::default()).unwrap();
    let names: Vec<String> = unpacked.into_iter().map(|e| e.0).collect();
    assert_eq!(
        odb::archive::entry_names(name, bytes, &Limits::default()).unwrap(),
        names
    );
    let job = odb::is_job_archive(name, bytes);
    let from_reader = odb::is_job_archive_in(std::io::Cursor::new(bytes)).unwrap();
    assert_eq!(from_reader, job);
    job
}

#[test]
fn reads_a_tgz() {
    let t = tar(&demo_files());
    let gz = gzip(&t);
    assert!(is_job("demo.tar", &t));
    assert!(is_job("demo.tgz", &gz));
    assert!(!is_job(
        "other.tar",
        &tar(&[("a/matrix.txt".to_owned(), vec![1])])
    ));
    assert!(!odb::is_job_archive("cut.tgz", &gz[..gz.len() / 2]));
    let d = odb::read_archive("demo.tgz", &gz, &Options::default()).unwrap();
    check_demo(&d);
}

#[test]
fn reads_a_zip() {
    // Deflated entries, with a central directory.
    let mut out = Vec::new();
    let mut central = Vec::new();
    let files = demo_files();
    for (name, data) in &files {
        let packed = miniz_oxide::deflate::compress_to_vec(data, 6);
        let offset = out.len() as u32;
        let mut local = Vec::new();
        local.extend(b"PK\x03\x04");
        local.extend(20u16.to_le_bytes());
        local.extend(0u16.to_le_bytes());
        local.extend(8u16.to_le_bytes());
        local.extend([0u8; 4]); // time, date
        local.extend(crc32(data).to_le_bytes());
        local.extend((packed.len() as u32).to_le_bytes());
        local.extend((data.len() as u32).to_le_bytes());
        local.extend((name.len() as u16).to_le_bytes());
        local.extend(0u16.to_le_bytes());
        local.extend(name.as_bytes());
        out.extend(local);
        out.extend(&packed);
        central.extend(b"PK\x01\x02");
        central.extend(20u16.to_le_bytes());
        central.extend(20u16.to_le_bytes());
        central.extend(0u16.to_le_bytes());
        central.extend(8u16.to_le_bytes());
        central.extend([0u8; 4]);
        central.extend(crc32(data).to_le_bytes());
        central.extend((packed.len() as u32).to_le_bytes());
        central.extend((data.len() as u32).to_le_bytes());
        central.extend((name.len() as u16).to_le_bytes());
        central.extend([0u8; 8]); // extra, comment, disk, internal attrs
        central.extend([0u8; 4]); // external attrs
        central.extend(offset.to_le_bytes());
        central.extend(name.as_bytes());
    }
    let cd_offset = out.len() as u32;
    out.extend(&central);
    out.extend(b"PK\x05\x06");
    out.extend([0u8; 4]);
    out.extend((files.len() as u16).to_le_bytes());
    out.extend((files.len() as u16).to_le_bytes());
    out.extend((central.len() as u32).to_le_bytes());
    out.extend(cd_offset.to_le_bytes());
    out.extend(0u16.to_le_bytes());
    let d = odb::read_archive("demo.zip", &out, &Options::default()).unwrap();
    check_demo(&d);

    assert!(is_job("demo.zip", &out));

    // GT-ARCHIVE-3.3: a password or another method is told apart from damage.
    let cd = cd_offset as usize;
    for (at, value, reason) in [(6, 1, "needs a password"), (cd + 10, 12, "method 12")] {
        let mut other = out.clone();
        other[at] = value;
        let refused = odb::archive::unpack("other.zip", &other, &Limits::default()).unwrap_err();
        assert!(
            matches!(&refused, Error::Unsupported(why) if why.contains(reason)),
            "{refused:?}"
        );
    }

    // G7-4: contents that do not match the checksum are refused; the names still read.
    let mut damaged = out.clone();
    damaged[cd_offset as usize + 16] ^= 1;
    let refused = odb::archive::unpack("bad.zip", &damaged, &Limits::default()).unwrap_err();
    assert!(
        matches!(&refused, Error::Damaged(why) if why.contains("checksum")),
        "{refused:?}"
    );
    assert!(odb::is_job_archive("bad.zip", &damaged));

    // GT-ODB-1.2: damage in a file that the board can do without is a note, and in another one an error.
    let read_with_damage = |name: &str| {
        let entry = out[cd..]
            .windows(name.len())
            .position(|w| w == name.as_bytes());
        let checksum = cd + entry.unwrap() - 46 + 16;
        let mut damaged = out.clone();
        damaged[checksum] ^= 1;
        odb::read_archive("demo.zip", &damaged, &Options::default())
    };
    let read = read_with_damage("demo/steps/pcb/layers/core/attrlist").unwrap();
    assert!(read.board.is_some());
    let notes = read.diagnostics.iter().map(|n| &*n.code);
    assert_eq!(notes.filter(|c| *c == "odb.job.damaged-file").count(), 1);
    assert!(read_with_damage("demo/steps/pcb/layers/top/features").is_err());

    // A damaged size in the directory must not bypass the unpacked-byte
    // limit or let a short inflate silently remove part of a layer.
    out[cd + 24..cd + 28].copy_from_slice(&(files[0].1.len() as u32 + 1).to_le_bytes());
    assert!(odb::archive::unpack("bad.zip", &out, &Limits::default()).is_err());
    out[cd + 10..cd + 12].copy_from_slice(&0u16.to_le_bytes());
    out[cd + 24..cd + 28].copy_from_slice(&0u32.to_le_bytes());
    assert!(odb::archive::unpack("bad.zip", &out, &Limits::default()).is_err());
}

#[test]
fn rejects_what_is_not_a_job() {
    let files = [OdbFile {
        path: "board.gbr",
        data: b"G04 x*",
    }];
    assert_eq!(
        odb::read_files("x", &files, &Options::default()).unwrap_err(),
        Error::NotAJob
    );
    assert!(!odb::is_odb_tree(["board.gbr"]));
    assert!(odb::is_odb_tree(["job/MATRIX/MATRIX"]));
    let mut files = demo_files();
    files.retain(|(p, _)| !p.contains("eda/data"));
    let d = read_tree(&files);
    assert!(d.diagnostics.iter().any(|x| x.code == "odb.eda.missing"));
    let b = d.board.unwrap();
    assert!(b.pads.is_empty() && b.nets.is_empty());
    let list: Vec<OdbFile<'_>> = files
        .iter()
        .map(|(p, d)| OdbFile { path: p, data: d })
        .collect();
    let mut options = Options::default();
    let steps = odb::steps(&list, &options).unwrap();
    assert_eq!((steps.len(), steps[0].name.as_str()), (1, "PCB"));
    options.step = Some("panel".to_owned());
    let missing = odb::read_files("x", &list, &options);
    let error = missing.unwrap_err();
    assert_eq!(
        error,
        Error::MissingStep {
            wanted: "panel".to_owned(),
            available: vec!["PCB".to_owned()],
        }
    );
    assert_eq!(error.to_string(), "the job has no step `panel`; it has PCB");
}

/// The demo job with `edit` applied to the text of the file at `path` (under `demo/`).
fn edited(
    mut files: Vec<(String, Vec<u8>)>,
    path: &str,
    edit: impl Fn(&str) -> String,
) -> Vec<(String, Vec<u8>)> {
    let full = format!("demo/{path}");
    let (_, data) = files
        .iter_mut()
        .find(|(p, _)| *p == full)
        .unwrap_or_else(|| panic!("{full}"));
    let text = String::from_utf8(data.clone())
        .unwrap()
        .replace("\r\n", "\n");
    let changed = edit(&text);
    assert_ne!(changed, text, "{full}");
    *data = changed.into_bytes();
    files
}

const EDA: &str = "steps/pcb/eda/data";
const TOP_COMPONENTS: &str = "steps/pcb/layers/comp_+_top/components";
const BOTTOM_COMPONENTS: &str = "steps/pcb/layers/comp_+_bot/components";
const TOP_FEATURES: &str = "steps/pcb/layers/top/features";

/// O6-1: `SNT TOP` counts a component's `TOP` records, which carry their own package pin index
/// and pin name; they need not be in pin order.
#[test]
fn toeprints_listed_out_of_pin_order_keep_their_pin_names() {
    let files = edited(demo_files(), TOP_COMPONENTS, |t| {
        t.replace(
            "TOP 0 5 5 0 N 1 0 1\nTOP 1 7 5 0 N 0 0 2\n",
            "TOP 1 7 5 0 N 0 0 2\nTOP 0 5 5 0 N 1 0 1\n",
        )
    });
    let files = edited(files, EDA, |t| {
        t.replace("SNT TOP T 0 1", "SNT TOP T 0 @")
            .replace("SNT TOP T 0 0", "SNT TOP T 0 1")
            .replace("SNT TOP T 0 @", "SNT TOP T 0 0")
    });
    check_demo(&read_tree(&files));
}

/// O6-2: a `;` inside a quoted value is part of the value, not the start of the attributes.
#[test]
fn prp_values_keep_semicolons() {
    let files = edited(demo_files(), TOP_COMPONENTS, |t| {
        t.replace("PRP Value '10 k'", "PRP Value 'RES; 10K; 1%'")
    });
    let b = read_tree(&files).board.unwrap();
    assert_eq!(b.components[0].value, "RES; 10K; 1%");
    // The attributes after the record still count.
    assert_eq!(b.components[0].height, Some(1_200_000));
}

/// O6-3: a negative feature erases only what the file draws before it, so copper drawn after
/// it stays an ordered graphic that the consumer draws after the clearance.
#[test]
fn a_trace_drawn_after_a_negative_clearance_is_not_erased() {
    let files = edited(demo_files(), TOP_FEATURES, |t| {
        format!("{}\nL 9 2 11 2 0 P 0\n", t.trim_end())
    });
    let files = edited(files, EDA, |t| {
        t.replace("FID C 0 2\n", "FID C 0 2\nFID C 0 9\n")
    });
    let d = read_tree(&files);
    let b = d.board.as_ref().unwrap();
    let sig = b.net_by_name("SIG").unwrap();
    let late = |s: &Shape| matches!(s, Shape::Line { start, end } if *start == mm(9.0, 2.0) && *end == mm(11.0, 2.0));
    assert!(!b.tracks.iter().any(|t| late(&t.shape)), "{:?}", b.tracks);
    assert_eq!(b.tracks.len(), 2);
    let on_top: Vec<_> = b
        .graphics
        .iter()
        .filter(|g| g.layer == Layer::TOP_COPPER)
        .collect();
    let clear = on_top.iter().position(|g| g.clear).unwrap();
    let trace = on_top.iter().position(|g| late(&g.shape)).unwrap();
    assert!(trace > clear, "{on_top:?}");
    assert_eq!(on_top[trace].net, Some(sig));
    assert!(!on_top[trace].clear);
    assert_eq!(on_top[trace].stroke.width, 250_000);
    let notes: Vec<_> = d
        .diagnostics
        .iter()
        .filter(|x| x.code == "odb.layers.negative-order")
        .collect();
    assert_eq!(notes.len(), 1, "{:?}", d.diagnostics);
    assert_eq!(notes[0].severity, ecad_model::Severity::Info);
}

/// O6-4: the `FID` records of a feature group (`FGR`) belong to no net.
#[test]
fn feature_group_fids_do_not_join_the_last_net() {
    let files = edited(demo_files(), TOP_FEATURES, |t| {
        format!("{}\nL 1 9 3 9 0 P 0\n", t.trim_end())
    });
    let files = edited(files, EDA, |t| {
        t.replace(
            "NET $NONE$",
            "FGR TEXT\nPRP string 'ABC'\nFID C 0 9\nNET $NONE$",
        )
    });
    let b = read_tree(&files).board.unwrap();
    // Drawn after the demo's negative pad, the line is a graphic (O6-3); either way it has
    // no net and no component.
    let at = |s: &Shape| matches!(s, Shape::Line { start, .. } if *start == mm(1.0, 9.0));
    let found: Vec<_> = b
        .tracks
        .iter()
        .filter(|t| at(&t.shape))
        .map(|t| (t.net, t.component))
        .chain(
            b.graphics
                .iter()
                .filter(|g| at(&g.shape))
                .map(|g| (g.net, g.component)),
        )
        .collect();
    assert_eq!(found, [(None, None)]);
}

/// The demo job with one more bottom component `D9` at (30, 5), as a writer that gives the
/// package of a flipped part as seen from the top (mirror flag `M`, rotation `360 - θ`) writes
/// it: an asymmetric two-pin package, pins at (-1, 0) and (2, 0).
fn with_top_view_bottom_part(rotation: f64, pins: [(f64, f64); 2]) -> Vec<(String, Vec<u8>)> {
    let files = edited(demo_files(), EDA, |t| {
        format!(
            "{}\nPKG ASYM 3 -1.5 -0.5 2.5 0.5;;ID=28\nRC -1.5 -0.5 4 1\n\
             PIN 1 S -1 0 0 U U ID=29\nPIN 2 S 2 0 0 U U ID=30\n",
            t.trim_end()
        )
    });
    let [(x1, y1), (x2, y2)] = pins;
    edited(files, BOTTOM_COMPONENTS, |t| {
        format!(
            "{}\nCMP 3 30 5 {rotation} M D9 ASYM ;;ID=13\nTOP 0 {x1} {y1} {rotation} M 2 0 1\n\
             TOP 1 {x2} {y2} {rotation} M 2 0 2\n",
            t.trim_end()
        )
    })
}

/// O6-5: a bottom part whose package is written as seen from the top keeps its rotation and
/// its outline; the Valor-style parts of the demo keep theirs (`check_demo`).
#[test]
fn a_mirrored_bottom_part_written_from_the_top_view_keeps_its_rotation() {
    // θ = 0 (written 0) and θ = 90 (written 270): pins at at + Rccw(θ) * p.
    for (written, theta, pins) in [
        (0.0, 0.0, [(29.0, 5.0), (32.0, 5.0)]),
        (270.0, 90.0, [(30.0, 4.0), (30.0, 7.0)]),
    ] {
        let d = read_tree(&with_top_view_bottom_part(written, pins));
        assert!(
            !d.diagnostics
                .iter()
                .any(|x| x.code == "odb.components.frame"),
            "{:?}",
            d.diagnostics
        );
        let b = d.board.as_ref().unwrap();
        let (id, c) = b
            .components
            .iter()
            .enumerate()
            .find(|(_, c)| c.designator == "D9")
            .unwrap();
        assert_eq!(c.side, Side::Bottom);
        assert!((c.rotation - theta).abs() < 1e-9, "{}", c.rotation);
        // The package pins, as the model's footprint frame (x, -y), land on the pins.
        assert_eq!(c.local_to_board(mm(-1.0, 0.0)), mm(pins[0].0, pins[0].1));
        assert_eq!(c.local_to_board(mm(2.0, 0.0)), mm(pins[1].0, pins[1].1));
        // The outline is not mirrored: it reaches 2.5 mm past the centre towards pin 2.
        let outline = b
            .graphics
            .iter()
            .find(|g| g.component == Some(id))
            .unwrap()
            .shape
            .bbox();
        let far = c.local_to_board(mm(2.5, 0.0));
        let near = |a: i64, b: i64| (a - b).abs() <= 1_000;
        assert!(
            [outline.min.x, outline.max.x]
                .iter()
                .any(|&x| near(x, far.x))
                || [outline.min.y, outline.max.y]
                    .iter()
                    .any(|&y| near(y, far.y)),
            "{outline:?} {far:?}"
        );
        let near_side = c.local_to_board(mm(-2.5, 0.0));
        assert!(
            !(outline.min.x - 1_000..=outline.max.x + 1_000).contains(&near_side.x)
                || !(outline.min.y - 1_000..=outline.max.y + 1_000).contains(&near_side.y),
            "{outline:?} {near_side:?}"
        );
        check_demo_bottom_part(b);
    }
    // Pins that fit neither frame: one warning, placed by the mirror flag.
    let d = read_tree(&with_top_view_bottom_part(0.0, [(40.0, 5.0), (45.0, 9.0)]));
    let frame: Vec<_> = d
        .diagnostics
        .iter()
        .filter(|x| x.code == "odb.components.frame")
        .collect();
    assert_eq!(frame.len(), 1, "{:?}", d.diagnostics);
}

/// The demo's Valor-style bottom part R1 is placed as before next to a top-view part.
fn check_demo_bottom_part(b: &Board) {
    let r1 = b.components.iter().find(|c| c.designator == "R1").unwrap();
    assert!((r1.rotation - 270.0).abs() < 1e-9, "{}", r1.rotation);
    assert_eq!(r1.local_to_board(mm(-1.0, 0.0)), mm(16.0, 6.0));
}

/// O6-6: `hole<d>x<p>x<tp>x<tm>` is a hole of diameter `d`, plated unless `p` is `n`.
#[test]
fn hole_symbols_with_a_plating_letter_are_drilled() {
    let files = edited(demo_files(), "steps/pcb/layers/drill/features", |t| {
        t.replace("$0 r300", "$0 hole300xpx0x0")
            .replace("$1 r1000", "$1 hole1000xnx50x50")
            // A tool the tools file does not list: plating from the symbol.
            .replace("P 18 8 1 P 3 0", "P 18 8 1 P 9 0")
    });
    check_demo(&read_tree(&files));
}

/// O6-7: user symbols nested in user symbols multiply their pieces; one that expands past the
/// limit is not drawn, with one warning.
#[test]
fn nested_symbols_stop_at_the_piece_limit() {
    let files = edited(with_nested_symbols(4), TOP_FEATURES, |t| {
        format!(
            "{}\nP 30 30 5 P 0 0\n",
            t.replace("$4 s200", "$4 s200\n$5 nest4").trim_end()
        )
    });
    let start = std::time::Instant::now();
    let d = read_tree(&files);
    assert!(start.elapsed() < std::time::Duration::from_mins(1));
    let b = d.board.unwrap();
    assert!(b.graphics.len() < 1_000, "{}", b.graphics.len());
    let limit: Vec<_> = d
        .diagnostics
        .iter()
        .filter(|x| x.code == "odb.symbols.too-large")
        .collect();
    assert_eq!(limit.len(), 1, "{:?}", d.diagnostics);
    // One level less is drawn in full: 40^3 discs.
    let files = edited(with_nested_symbols(3), TOP_FEATURES, |t| {
        format!(
            "{}\nP 30 30 5 P 0 0\n",
            t.replace("$4 s200", "$4 s200\n$5 nest3").trim_end()
        )
    });
    let d = read_tree(&files);
    assert!(
        !d.diagnostics
            .iter()
            .any(|x| x.code == "odb.symbols.too-large"),
        "{:?}",
        d.diagnostics
    );
    let b = d.board.unwrap();
    let discs = b
        .graphics
        .iter()
        .filter(|g| {
            g.layer == Layer::TOP_COPPER && !g.clear && matches!(g.shape, Shape::Circle { .. })
        })
        .count();
    assert_eq!(discs, 64_000);
}

/// The demo job with user symbols `nest1` (40 discs) to `nest<levels>`, each placing the one
/// below 40 times.
fn with_nested_symbols(levels: usize) -> Vec<(String, Vec<u8>)> {
    let mut files = demo_files();
    for level in 1..=levels {
        let inner = if level == 1 {
            "r100".to_owned()
        } else {
            format!("nest{}", level - 1)
        };
        let mut text = format!("UNITS=MM\n$0 {inner}\n");
        for k in 0..40 {
            writeln!(text, "P {} {} 0 P 0 0", k % 8, k / 8).unwrap();
        }
        files.push((
            format!("demo/symbols/nest{level}/features"),
            text.into_bytes(),
        ));
    }
    files
}

/// O6-9 (a): components are numbered by their position in the file; an unreadable record
/// keeps its number, so the pins of later components stay theirs.
#[test]
fn an_unreadable_cmp_line_keeps_later_component_numbers() {
    let files = edited(demo_files(), TOP_COMPONENTS, |t| {
        t.replace("CMP 0 6 5 0 N U1", "CMP 0 abc 5 0 N U1")
    });
    let d = read_tree(&files);
    assert!(
        d.diagnostics
            .iter()
            .any(|x| x.code == "odb.components.record"),
        "{:?}",
        d.diagnostics
    );
    let b = d.board.unwrap();
    assert!(!b.components.iter().any(|c| c.designator == "U1"));
    let j1 = b
        .components
        .iter()
        .position(|c| c.designator == "J1")
        .unwrap();
    let pads: Vec<_> = b.pads.iter().filter(|p| p.component == Some(j1)).collect();
    assert_eq!(pads.len(), 1, "{pads:?}");
    assert_eq!(pads[0].position, mm(2.0, 5.0));
    assert_eq!(pads[0].kind, PadKind::ThroughHole);
}

/// O6-9 (b): a whole-number height is a number, not a reference into the `&n` strings.
#[test]
fn a_whole_number_height_is_not_a_string_reference() {
    let files = edited(demo_files(), TOP_COMPONENTS, |t| {
        t.replace("@0 .comp_height", "@0 .comp_height\n&0 a\n&1 b\n&2 c")
            .replace(";0=1.2;", ";0=2;")
    });
    let b = read_tree(&files).board.unwrap();
    assert_eq!(b.components[0].height, Some(2_000_000));
}
