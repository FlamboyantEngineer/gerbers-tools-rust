//! Gerber files whose meaning was read wrongly or whose defects were not named (review round 8).
use ecad_model::Severity;
use ecad_model::geometry::{Point, Shape};
use gerber_tools::gerber::{Image, read};

fn img(body: &str) -> Image {
    read(&format!("%FSLAX24Y24*%%MOMM*%{body}M02*"))
}

fn codes(img: &Image) -> Vec<&'static str> {
    img.warnings.iter().map(|w| w.code).collect()
}

/// GB8-7
#[test]
fn long_escapes_are_decoded() {
    let i = img(
        "%ADD10C,1*%D10*%TO.N,\\U000000A9*%X0Y0D03*%TO.N,\\u00A9*%X0Y0D03*%TO.N,\\U0001F600*%X0Y0D03*\
         %TO.N,a\\U00000009b*%X0Y0D03*%TO.N,\\U0000A9*%X0Y0D03*%TO.N,\\U00110000*%X0Y0D03*",
    );
    let nets: Vec<_> = i.items.iter().map(|i| i.net.as_deref().unwrap()).collect();
    let expected = [
        "\u{a9}",
        "\u{a9}",
        "\u{1f600}",
        "ab",
        "\\U0000A9",
        "\\U00110000",
    ];
    assert_eq!(nets, expected);
}

/// GB8-8, CX8-4
#[test]
fn numbered_blocks_and_short_end_codes_are_read() {
    let i = img("%ADD10C,1*%N1D10*N10G04 MOVE X10000Y10000D03*N20X0Y0D03*N30 M02*N40X50000Y0D03*");
    assert_eq!(i.items.len(), 1, "{:?}", i.items);
    assert_eq!(i.warnings, []);
    for end in ["M2", "M02", "M0", "M00", "N9M2", "\nM02\n"] {
        let i = read(&format!(
            "%FSLAX24Y24*%%MOMM*%%ADD10C,1*%D10*X0Y0D03*M01*X1Y0D03*{end}*X50000Y0D03*"
        ));
        assert_eq!(i.items.len(), 2, "{end}");
        assert_eq!(i.warnings, [], "{end}");
    }
}

#[test]
fn a_file_without_its_end_is_named() {
    let i = read("%FSLAX24Y24*%%MOMM*%%ADD10C,1*%D10*X0Y0D03*X100");
    assert_eq!(codes(&i).last(), Some(&"gerber.gerber.no-end"));
    assert_eq!(i.warnings.last().unwrap().severity, Severity::Warning);
    assert_eq!(i.items.len(), 2);
    // Nothing at all is not a file cut short.
    for text in ["", "\u{feff}", " \r\n"] {
        assert_eq!(read(text), Image::default());
    }
}

/// GB8-9
#[test]
fn an_aperture_and_an_operation_share_a_block() {
    let i = img("%ADD10C,1*%%ADD11C,2*%D10*D11X10000Y0D03*D10X90000*X20000D03*");
    let disc = |x: f64, radius| Shape::Circle {
        center: Point::from_mm(x, 0.0),
        radius,
    };
    let shapes: Vec<_> = i.items.iter().map(|i| i.shape.clone()).collect();
    assert_eq!(shapes, [disc(1.0, 1_000_000), disc(2.0, 500_000)]);
    assert_eq!(i.warnings, []);
}

/// GB8-10: both lobes of a bow tie are dark, whatever lies on them.
/// GB8-11
/// GB8-12, GB8-13
#[test]
fn a_negative_scale_mirrors_and_a_zero_scale_is_refused() {
    let i = img(
        "%ADD10C,1*%%ABD20*%D10*X0Y0D02*X10000D01*%AB*%%LS-2*%D10*X0Y0D02*X10000D01*D20*X0Y0D03*",
    );
    assert_eq!(
        i.items.iter().map(|i| i.width).collect::<Vec<_>>(),
        [2_000_000; 2]
    );
    let i = img("%ADD10C,1*%%LS0*%D10*X0Y0D02*X10000D01*");
    assert_eq!(i.items[0].width, 1_000_000);
    assert_eq!(codes(&i), ["gerber.gerber.unreadable-command"]);
}

/// GB8-14
#[test]
fn commands_that_cannot_be_read_are_named() {
    for (command, code) in [
        ("%ADC,1*%", "gerber.gerber.aperture-parameter"),
        ("%ADD 10C,1*%", "gerber.gerber.aperture-parameter"),
        ("%ADD99999999999C,1*%", "gerber.gerber.aperture-parameter"),
        ("%ABX*%%AB*%", "gerber.gerber.aperture-parameter"),
        ("%FSLAX*%", "gerber.gerber.unreadable-command"),
        ("%MOXX*%", "gerber.gerber.unreadable-command"),
        ("%LSabc*%", "gerber.gerber.unreadable-command"),
        ("%LRabc*%", "gerber.gerber.unreadable-command"),
    ] {
        assert_eq!(codes(&img(command)), [code], "{command}");
    }
    let long = img(&format!("%LS{}*%", "z".repeat(500)));
    assert!(long.warnings[0].message.len() < 120, "{:?}", long.warnings);
    // The end of the unreadable block is not the end of the one around it.
    let i =
        img("%ADD10C,1*%%ABD20*%D10*X0Y0D03*%ABX*%X10000Y0D03*%AB*%X20000Y0D03*%AB*%D20*X0Y0D03*");
    let at: Vec<_> = i.items.iter().map(|i| i.shape.bbox().center().x).collect();
    assert_eq!(at, [0, 2_000_000]);
}

/// GB8-15
#[test]
fn a_missing_unit_or_format_is_noted_once() {
    let note = "gerber.gerber.undeclared-format";
    let i = read("%FSLAX24Y24*%%ADD10C,0.1*%D10*X10000Y0D03*M02*");
    assert_eq!(codes(&i), [note]);
    assert_eq!(i.warnings[0].severity, Severity::Info);
    assert_eq!(i.items[0].shape.bbox().center(), Point::from_mm(25.4, 0.0));
    assert_eq!(
        codes(&read("%ADD10C,0.1*%D10*X10000Y0D03*M02*")),
        [note, note]
    );
    // A number with its decimal point needs no format; old files give the unit as a G code.
    assert_eq!(read("G70*%ADD10C,0.1*%D10*X1.0Y0.0D03*M02*").warnings, []);
    assert_eq!(
        read("%FSLAX24Y24*%G71*%ADD10C,0.1*%D10*X1Y0D03*M02*").warnings,
        []
    );
}
