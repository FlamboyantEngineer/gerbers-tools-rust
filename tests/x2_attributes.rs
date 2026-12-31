//! Pins and functions of the objects of a Gerber file, and the routes and tools of a drill file.
use ecad_model::Point;
use ecad_model::layer::Side;
use gerber_tools::excellon::{self, Format, ReadOptions};
use gerber_tools::{SourceFile, gerber, read_set};

/// GT-GERBER-9.4
#[test]
fn pins_and_functions_stay_with_their_objects() {
    let image = gerber::read(
        "%FSLAX46Y46*%%MOMM*%%TA.AperFunction,SMDPad,CuDef*%%ADD10R,1X1*%%TD*%%ADD11C,0.2*%\
         D10*%TO.P,U1,3,VCC*%%TO.N,+5V*%X0Y0D03*%TO.P,U1,4*%X2000000Y0D03*%TD*%\
         D11*X0Y0D02*X2000000Y0D01*\
         %TA.AperFunction,Conductor*%G36*X0Y0D02*X1000000Y0D01*X0Y1000000D01*X0Y0D01*G37*M02*",
    );
    assert_eq!(image.warnings, []);
    let items: Vec<_> = image
        .items
        .iter()
        .map(|i| {
            let pin = i.pin.as_ref();
            let pin = pin.map(|p| (p.designator.as_str(), p.number.as_str(), p.name.as_deref()));
            (pin, i.function.as_deref())
        })
        .collect();
    let pad = Some("SMDPad,CuDef");
    assert_eq!(
        items,
        [
            (Some(("U1", "3", Some("VCC"))), pad),
            (Some(("U1", "4", None)), pad),
            (None, None),
            (None, Some("Conductor")),
        ]
    );
}

fn pad(attributes: &str) -> String {
    format!("%FSLAX46Y46*%%MOMM*%%ADD10C,1.6*%D10*{attributes}X1000000Y1000000D03*%TD*%M02*")
}

/// GT-NET-8.4
#[test]
fn x2_pins_are_test_points_of_the_board() {
    let top = pad("%TO.P,CONN_A1,3,VCC*%%TO.N,+5V*%");
    let bottom = pad("%TO.P,CONN_A1,3,VCC*%%TO.N,+5V*%");
    let netlist = "P  UNITS CUST 1\n\
        327+5V              CONN_A-3          A01X+001000Y+001000X1600Y1600R000 S0\n\
        327+5V              R1    -1          A01X+001000Y+001000X1600Y1600R000 S0\n999\n";
    let read = |files: &[(&str, &str)]| {
        let files: Vec<_> = files
            .iter()
            .map(|&(name, text)| SourceFile { name, text })
            .collect();
        let board = read_set(&files).board.unwrap();
        let net = |p: &ecad_model::board::TestPoint| p.net.map(|n| board.nets[n].name.clone());
        board
            .test_points
            .iter()
            .map(|p| {
                (
                    format!("{}.{}", p.designator, p.pin),
                    net(p),
                    p.position,
                    p.side,
                )
            })
            .collect::<Vec<_>>()
    };
    let at = Point::new(1_000_000, 1_000_000);
    let net = Some("+5V".to_owned());
    let pin = |name: &str, side| (name.to_owned(), net.clone(), at, side);
    let one_side = [pin("CONN_A1.3", Some(Side::Top))];
    assert_eq!(read(&[("a.gtl", &top)]), one_side);
    // A through pad is on both sides.
    assert_eq!(
        read(&[("a.gtl", &top), ("a.gbl", &bottom)]),
        [pin("CONN_A1.3", None)]
    );
    // The netlist adds what the artwork does not name.
    let both = read(&[("a.gtl", &top), ("a.ipc", netlist)]);
    assert_eq!(both, [one_side[0].clone(), pin("R1.1", Some(Side::Top))]);
}

/// GT-DRILL-3.5, GT-DRILL-4.9
#[test]
fn tools_and_routes_are_told_apart() {
    let file = excellon::read(
        "M48\nMETRIC\nT2C0.8\nT1C0.8\n%\nT2\nG00X0.0Y0.0\nM15\nG03X10.0Y0.0A5.0\nG01X20.0Y0.0\nM16\n\
         G05\nX1.0Y1.0\nT1\nX2.0Y1.0\nX3.0Y1.0G85X4.0Y1.0\nG00X0.0Y5.0\nM15\nG01X1.0Y5.0\nM16\nM30\n",
    );
    assert_eq!(file.warnings, []);
    let tools: Vec<_> = file.tools.iter().map(|t| (t.number, t.diameter)).collect();
    assert_eq!(tools, [(2, 800_000), (1, 800_000)]);
    let mut runs: Vec<(u32, Option<u32>, usize)> = Vec::new();
    for hole in &file.holes {
        match runs.last_mut() {
            Some((tool, route, n)) if (*tool, *route) == (hole.tool, hole.route) => *n += 1,
            _ => runs.push((hole.tool, hole.route, 1)),
        }
    }
    let pieces = runs[0].2;
    assert!(pieces > 10, "{runs:?}");
    assert_eq!(
        runs,
        [
            (2, Some(1), pieces),
            (2, None, 1),
            (1, None, 2),
            (1, Some(2), 1)
        ]
    );
}

/// GT-DRILL-4.9: a copy of a route is another route.
#[test]
fn copies_of_a_route_are_routes_of_their_own() {
    let file = excellon::read(
        "M48\nMETRIC\nT1C0.8\n%\nT1\nM25\nG00X0.0Y0.0\nM15\nG01X1.0Y0.0\nG01X2.0Y0.0\nM16\nM01\n\
         R2M02X0.0Y5.0\nM08\nG00X0.0Y50.0\nM15\nG01X1.0Y50.0\nM16\nM30\n",
    );
    let routes: Vec<_> = file.holes.iter().map(|h| h.route.unwrap()).collect();
    assert_eq!(routes, [1, 1, 2, 2, 3, 3, 4]);
}

/// GT-DRILL-2.8
#[test]
fn the_number_format_is_told_and_can_be_given() {
    let text = "M48\nMETRIC,TZ\nT1C0.8\n%\nT1\nX10000Y0\nM30\n";
    let guess = excellon::read(text);
    let format = Format {
        metric: true,
        int_digits: 3,
        dec_digits: 3,
        leading_kept: false,
    };
    assert_eq!((guess.format, guess.format_assumed), (Some(format), true));
    let origin = excellon::read(&text.replace("X10000", "X0"));
    assert_eq!((origin.format, origin.format_assumed), (Some(format), true));
    assert_eq!(origin.holes[0].start, Point::ZERO);
    let declared = excellon::read(&text.replace("TZ", "TZ,000.000"));
    assert_eq!(
        (declared.format, declared.format_assumed),
        (Some(format), false)
    );
    // Neither says how zeros are written.
    let half = excellon::read(&text.replace("METRIC,TZ", "METRIC\n;FILE_FORMAT=3:3"));
    assert!(half.format_assumed);
    let decimal = excellon::read(&text.replace("X10000Y0", "X10.0Y0.0"));
    assert_eq!((decimal.format, decimal.format_assumed), (None, false));

    let given = Format {
        int_digits: 4,
        dec_digits: 2,
        ..format
    };
    let options = ReadOptions {
        format: Some(given),
        ..ReadOptions::default()
    };
    // It counts more than what the file declares.
    for text in [text.to_owned(), text.replace("TZ", "LZ,000.000")] {
        let file = excellon::read_with(text.as_bytes(), &options);
        assert_eq!(file.holes[0].start.x, 100_000_000);
        assert_eq!((file.format, file.format_assumed), (Some(given), false));
        assert_eq!(file.warnings, []);
    }
}
