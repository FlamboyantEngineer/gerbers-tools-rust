//! What a program stores of a set comes back as it was (GT-CORE-1.8).
#![cfg(feature = "serde")]

use ecad_model::Layer;
use gerber_tools::write::{self, Format, Unit};
use gerber_tools::{FileHint, SetOptions, SetRead, SourceBytes, odb, read_set_with};

fn again<T: serde::Serialize + serde::de::DeserializeOwned>(value: &T) -> T {
    serde_json::from_str(&serde_json::to_string(value).unwrap()).unwrap()
}

/// GT-CORE-1.8: the answers of a layer dialog and all that the reader says about the set.
#[test]
fn a_set_and_its_options_can_be_stored() {
    let copper = "%FSLAX46Y46*%%MOMM*%%ADD10C,1.0*%D10*X0Y0D03*X5000000Y0D03*D99*M02*";
    let drill = "M48\nMETRIC,TZ\nT1C0.5\n%\nT1\nX001000Y000000\nM30\n";
    let netlist = "P  UNITS CUST 1\n\
        327GND              J1    -1          A01X+000000Y+000000\n\
        327VCC              J1    -2          A01X+005000Y+000000\n\
        327LOST             J1    -3          A01X+009000Y+009000\n999\n";
    let hint = FileHint {
        layer: Some(Layer::TOP_COPPER),
        ..FileHint::default()
    };
    let options = SetOptions::default().with_hint("odd.gbr", hint);
    assert_eq!(again(&options), options);
    let files = [("odd.gbr", copper), ("a.drl", drill), ("a.ipc", netlist)];
    let files = files.map(|(name, text)| SourceBytes {
        name,
        data: text.as_bytes(),
    });
    let set = read_set_with(&files, &again(&options));
    let report = set.netlist.as_ref().unwrap();
    assert_eq!((report.unplaced.len(), set.files.len()), (1, 3));
    assert!(set.files[1].drill_format.is_some());
    let stored: SetRead = again(&set);
    assert_eq!(stored, set);
}

/// GT-CORE-1.8: options that name only some fields have the defaults for the others.
#[test]
fn missing_options_have_their_defaults() {
    let read: write::Options =
        serde_json::from_str(r#"{"format": {"unit": "inches"}, "created": "a \"day\""}"#).unwrap();
    let expected = write::Options {
        format: Format {
            unit: Unit::Inches,
            ..Format::default()
        },
        created: Some("a \"day\"".to_owned()),
        ..write::Options::default()
    };
    assert_eq!(read, expected);
    let set: SetOptions =
        serde_json::from_str(r#"{"hints": {"a.gbr": {"negative": true}}}"#).unwrap();
    assert_eq!(set.hints["a.gbr"].negative, Some(true));
    assert_eq!(set.limits, SetOptions::default().limits);
    let odb: odb::Options = serde_json::from_str(r#"{"step": "panel"}"#).unwrap();
    assert_eq!(odb.limits, odb::Limits::default());
}
