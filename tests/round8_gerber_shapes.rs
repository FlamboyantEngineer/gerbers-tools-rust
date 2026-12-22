//! Apertures, arcs and outlines that gave other copper than the file says (review round 8).
use ecad_model::geometry::{Point, Polygon, Shape};
use gerber_tools::gerber::{Image, read};
use gerber_tools::{SourceFile, read_set};

fn img(body: &str) -> Image {
    read(&format!("%FSLAX24Y24*%%MOMM*%{body}M02*"))
}

fn codes(img: &Image) -> Vec<&'static str> {
    img.warnings.iter().map(|w| w.code).collect()
}

fn polygon(img: &Image, k: usize) -> &Polygon {
    let Shape::Polygon(p) = &img.items[k].shape else {
        panic!("{:?}", img.items[k])
    };
    p
}

/// The corners of an outline, sorted.
fn corners(p: &Polygon) -> Vec<(i64, i64)> {
    let mut c: Vec<_> = p.outline.flatten(1.0).iter().map(|p| (p.x, p.y)).collect();
    c.sort_unstable();
    c
}

#[test]
fn an_arc_with_zero_offsets_is_drawn_straight() {
    for mode in ["G74", "G75"] {
        for op in ["G02", "G03"] {
            for (x, y) in [(5, 3), (-5, 3), (5, -3), (-5, -3)] {
                let i = img(&format!(
                    "%ADD10C,0.1*%D10*{mode}*X0Y0D02*{op}X{x}0000Y{y}0000I0J0D01*"
                ));
                let line = Shape::Line {
                    start: Point::ZERO,
                    end: Point::new(x * 1_000_000, y * 1_000_000),
                };
                assert_eq!(i.items.len(), 1);
                assert_eq!((&i.items[0].shape, i.items[0].width), (&line, 100_000));
            }
            // Equal ends leave the disc of the aperture.
            let i = img(&format!(
                "%ADD10C,0.1*%D10*{mode}*X10000Y0D02*{op}X10000Y0I0J0D01*"
            ));
            let disc = Shape::Circle {
                center: Point::from_mm(1.0, 0.0),
                radius: 50_000,
            };
            assert_eq!(i.items[0].shape, disc);
            assert!(i.items[0].filled);
        }
    }
}

#[test]
fn an_outline_with_zero_offsets_closes() {
    let board = |offset: &str| {
        let text = format!(
            "%FSLAX24Y24*%%MOMM*%%TF.FileFunction,Profile,NP*%%ADD10C,0.1*%D10*G75*G01*X0Y0D02*\
             X200000D01*Y200000D01*G03X0Y200000{offset}D01*G01*X0Y0D01*M02*"
        );
        read_set(&[SourceFile {
            name: "b.gbr",
            text: &text,
        }])
    };
    let with = board("I0J0");
    assert!(with.diagnostics.is_empty(), "{:?}", with.diagnostics);
    assert_eq!(with.board, board("").board);
    let bbox = with.board.unwrap().outlines[0].bbox();
    assert_eq!(bbox.min, Point::ZERO);
    assert_eq!(bbox.max, Point::from_mm(20.0, 20.0));
}

#[test]
fn a_macro_outline_without_its_rotation_is_not_turned() {
    let mm = 1_000_000;
    let flash = |outline: &str| img(&format!("%AMA*{outline}*%%ADD10A*%D10*X0Y0D03*"));
    let straight = [(-20, -10), (-20, 10), (20, -10), (20, 10)].map(|(x, y)| (x * mm, y * mm));
    let turned = [(-10, -20), (-10, 20), (10, -20), (10, 20)].map(|(x, y)| (x * mm, y * mm));
    let four = "4,1,4,-20,-10,20,-10,20,10,-20,10";
    for (outline, expected, warned) in [
        // Complete, with and without the rotation.
        (format!("{four},-20,-10,0"), straight, false),
        (format!("{four},-20,-10,90"), turned, false),
        (format!("{four},-20,-10"), straight, false),
        // A stray comma after the rotation.
        (format!("{four},-20,-10,90,"), turned, false),
        // The closing point is missing.
        (format!("{four},90"), turned, true),
        (four.to_owned(), straight, true),
    ] {
        let i = flash(&outline);
        assert_eq!(corners(polygon(&i, 0)), expected, "{outline}");
        let expected: &[&str] = if warned {
            &["gerber.gerber.macro"]
        } else {
            &[]
        };
        assert_eq!(codes(&i), expected, "{outline}");
    }
    // Absurd counts do not overflow.
    for count in ["1e300", "-1", "18446744073709551615"] {
        assert_eq!(img(&format!("%AMA*4,1,{count},0,0,0*%%ADD10A*%")).items, []);
    }
}

#[test]
fn dark_parts_never_cancel_each_other() {
    let bow = "4,1,4,0,0,4,4,4,0,0,2,0,0,0*";
    let pad = img(&format!(
        "%AMA*{bow}21,1,.2,.2,.3,1.2,0*%%ADD10A*%D10*X0Y0D03*"
    ));
    for k in 0..pad.items.len() {
        assert_eq!(polygon(&pad, k).holes, []);
    }
    // The square lies inside the smaller lobe: the area is that of the two lobes.
    let area = |i: &Image| {
        (0..i.items.len())
            .map(|k| polygon(i, k).outline.signed_area().abs())
            .sum::<f64>()
    };
    let lobes = 4.0 / 3.0 + 16.0 / 3.0;
    assert!((area(&pad) / 1e12 - lobes).abs() < 1e-3, "{}", area(&pad));
    // A symmetric bow tie, whose signed area is 0, still draws.
    let i = img("%AMA*4,1,4,-1,-1,1,1,1,-1,-1,1,-1,-1,0*%%ADD10A*%D10*X0Y0D02*X100000D01*");
    assert_eq!(i.items.len(), 1);
    let b = i.items[0].shape.bbox();
    assert_eq!(
        (b.min, b.max),
        (Point::from_mm(-1.0, -1.0), Point::from_mm(11.0, 1.0))
    );
    assert_eq!(polygon(&i, 0).holes, []);
}

#[test]
fn a_hole_past_the_aperture_only_cuts_it() {
    for (aperture, bodies) in [
        ("R,2X1X3X3", 0),
        ("C,1X2", 0),
        ("R,3X1X2", 2),
        ("P,2X4X0X1.9", 4),
    ] {
        let i = img(&format!(
            "%ADD10{aperture}*%D10*X0Y0D03*X100000Y0D02*X150000D01*"
        ));
        assert_eq!(
            codes(&i)[0],
            "gerber.gerber.aperture-parameter",
            "{aperture}"
        );
        let flashed = i
            .items
            .iter()
            .filter(|i| i.path.is_none() && i.shape.bbox().max.x < 5_000_000);
        assert_eq!(flashed.count(), bodies, "{aperture}");
        for item in &i.items {
            let b = item.shape.bbox();
            let height = if aperture.starts_with('P') {
                2_000_000
            } else {
                1_000_000
            };
            assert!(b.height() <= height, "{aperture}: {b:?}");
        }
    }
    // The holes that fit, up to the very edge.
    for aperture in [
        "R,2X1X2X1",
        "C,2X1.2X1.6",
        "O,3X1X2.6X0.6",
        "O,3X1X1",
        "P,2X4X45X1.41X1.41",
        "P,2X4X0X1.41",
    ] {
        let i = img(&format!("%ADD10{aperture}*%D10*X0Y0D03*"));
        assert_eq!(i.warnings, [], "{aperture}");
        assert_eq!(polygon(&i, 0).holes.len(), 1, "{aperture}");
    }
}

#[test]
fn impossible_sizes_are_left_out_and_named() {
    let i = img("%AMA*7,0,0,2,3,0.2,0*1,1,-1,0,0*21,1,1,1,0,0,0*%%ADD10A*%D10*X0Y0D03*");
    assert_eq!(codes(&i), ["gerber.gerber.macro", "gerber.gerber.macro"]);
    assert_eq!(i.items.len(), 1);
    assert_eq!(i.items[0].shape.bbox().max, Point::from_mm(0.5, 0.5));
    for aperture in ["C,-1", "R,1X-1", "O,-1X1", "P,-2X6"] {
        let i = img(&format!("%ADD10{aperture}*%D10*X0Y0D03*X10000D01*"));
        assert_eq!(i.items, [], "{aperture}");
        assert_eq!(codes(&i)[0], "gerber.gerber.aperture-parameter");
    }
    let i = img("%ADD10P,2X6X-30*%%ADD11C,1X-0.5*%D10*X0Y0D03*D11*X0Y0D03*");
    assert_eq!(
        (i.items.len(), i.warnings.len()),
        (2, 1),
        "{:?}",
        i.warnings
    );
}
