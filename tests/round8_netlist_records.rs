//! IPC-D-356 records at the edges of their fixed columns (specs/NETLIST.md, GT-IPC-1).

use ecad_model::Point;
use gerber_tools::ipc356::{self, Units};
use gerber_tools::{FileKind, identify};
use std::fmt::Write as _;

const U: &str = "P  UNITS CUST 1\n";
const REST: &str = "A01X+001000Y+002000X0600Y0600R000 S0\n";

/// A surface point whose fields are filled up by characters.
fn smd(net: &str) -> String {
    let pad = " ".repeat(17 - net.chars().count());
    format!("327{net}{pad}R1    -1          {REST}")
}

/// GN8-2
#[test]
fn any_number_of_aliases_may_come_before_the_first_test_record() {
    let mut t = format!("C  a comment\n{U}");
    for i in 0..1000 {
        writeln!(t, "P  NNAME{i:<9}A_LONG_NET_NAME_NUMBER_{i}").unwrap();
    }
    assert!(!ipc356::is_netlist(&t));
    let good = format!("{t}{}", smd("NNAME999"));
    assert_eq!(identify("b.ipc", &good), FileKind::Netlist);
    assert_eq!(ipc356::read(&good).nets(), ["A_LONG_NET_NAME_NUMBER_999"]);
    // The first foreign line still ends the search.
    let foreign = format!("{t}G04 not a record*\n{}", smd("A"));
    assert!(!ipc356::is_netlist(&foreign));
}

/// GN8-5
#[test]
fn a_star_starts_a_path_at_the_end_and_at_the_start_of_a_line() {
    let first = [Point::from_mm(0.0, 0.0), Point::from_mm(9.0, 0.0)];
    let second = [Point::from_mm(2.0, 2.0), Point::from_mm(4.0, 2.0)];
    for (code, more, name) in [("389", "089", "BOARD_EDGE"), ("378", "078", "GND")] {
        for (end, start) in [
            ("*", ""),
            ("", "*"),
            ("*", "*"),
            ("*\n089 ", ""),
            ("\n089                 *", ""),
        ] {
            let end = end.replace("089", more);
            let t = format!(
                "{U}{code}{name:<18}X0100 X0Y0 X9000{end}\n{more}                 {start}X2000Y2000 X4000\n999\n"
            );
            let n = ipc356::read(&t);
            assert!(n.warnings.is_empty(), "{t}{:?}", n.warnings);
            let paths = if code == "389" {
                &n.outlines[0].paths
            } else {
                &n.conductors[0].paths
            };
            assert_eq!(*paths, [first.to_vec(), second.to_vec()], "{t}");
        }
    }
    // Without a star the path goes on, and a star applies to its own record only.
    let t = format!(
        "{U}378A              L01 X0100 X0Y0*\n378B              L01 X0100 X0Y0\n078                  X9000\n999\n"
    );
    let n = ipc356::read(&t);
    assert_eq!(n.conductors[1].paths, [first.to_vec()]);
}

/// GN8-6
#[test]
fn columns_are_characters() {
    for net in [
        "\u{b5}C_RESET_LINE1",
        "\u{b5}C_RESET_LINE2",
        "RESET_LINE_1\u{b5}C",
        "ABCDEFGHIJKLM\u{3a9}",
        "V\u{fffd}5",
        "\u{3a9}\u{3a9}\u{3a9}",
    ] {
        let n = ipc356::read(&format!(
            "{U}{}378{net:<14} L02 X0200 X0Y0 X1000\n",
            smd(net)
        ));
        let p = &n.points[0];
        assert_eq!(
            (p.net.as_deref(), p.refdes.as_str(), p.pin.as_str()),
            (Some(net), "R1", "1")
        );
        assert_eq!(p.position, Point::from_mm(1.0, 2.0));
        let c = &n.conductors[0];
        assert_eq!((c.net.as_deref(), c.layer), (Some(net), 2));
    }
    // With a long designator.
    let n = ipc356::read(&format!(
        "{U}327\u{b5}SIG{:13}CONN\u{b5}XY-12  MD0300PA00X+001000Y+002000X0600Y0600\n",
        ""
    ));
    let p = &n.points[0];
    assert_eq!((p.refdes.as_str(), p.pin.as_str()), ("CONN\u{b5}XY", "12"));
    assert!(p.midpoint && p.is_through());
}

#[test]
fn fields_filled_up_by_the_bytes_of_utf_8_read_too() {
    let pad = |s: &str, n: usize| format!("{s}{}", " ".repeat(n - s.len()));
    for net in ["\u{b5}SIG", "\u{b5}\u{3a9}_RESET_1", "GND"] {
        for refdes in ["R1", "R\u{b5}1", "VIA"] {
            let t = format!(
                "{U}327{}{}-1          {REST}378{} L02 X0200 X0Y0 X1000\n",
                pad(net, 17),
                pad(refdes, 6),
                pad(net, 14),
            );
            let n = ipc356::read(&t);
            let p = &n.points[0];
            assert_eq!(
                (p.net.as_deref(), p.refdes.as_str(), p.pin.as_str()),
                (Some(net), refdes, "1"),
                "{t}"
            );
            let c = &n.conductors[0];
            assert_eq!((c.net.as_deref(), c.layer), (Some(net), 2), "{t}");
        }
    }
}

/// GN8-11
#[test]
fn a_long_pin_is_not_read_as_a_field() {
    for (pin, rest) in [
        ("PIN_X1", "     "),
        ("SHIELD", "     "),
        ("PIN_D0", " "),
        ("BGA_A12", "    "),
        ("PIN_M2", "  D0300P"),
        ("PIN_Y7", " MD0300P"),
    ] {
        let n = ipc356::read(&format!(
            "{U}317A                J1    -{pin}{rest}{REST}999\n"
        ));
        let p = &n.points[0];
        assert_eq!(p.pin, pin);
        assert_eq!(p.position, Point::from_mm(1.0, 2.0), "{pin}");
        assert_eq!(p.size, (600_000, 600_000), "{pin}");
        assert_eq!(p.access, Some(1), "{pin}");
        assert_eq!(p.hole.is_some(), rest.contains('D'), "{pin}");
        // Only an `M` in its own column is the mid-point flag.
        assert!(!p.midpoint, "{pin}");
    }
    // Four columns filled, and the next field right behind them.
    for (rest, midpoint, hole) in [
        ("M", true, false),
        ("MD0300P", true, true),
        ("D0300P", false, true),
        ("D  24P", false, true),
        ("M     ", true, false),
        (" D0300P", false, true),
        ("      P", false, false),
    ] {
        let n = ipc356::read(&format!(
            "{U}317A                J1    -PIN1{rest}{REST}999\n"
        ));
        let p = &n.points[0];
        assert_eq!(p.pin, "PIN1", "{rest}");
        assert_eq!((p.midpoint, p.hole.is_some()), (midpoint, hole), "{rest}");
        assert_eq!(p.position, Point::from_mm(1.0, 2.0), "{rest}");
        assert_eq!(p.access, Some(1), "{rest}");
    }
}

/// GN8-13
#[test]
fn the_units_message_says_what_is_used() {
    let text = |t: &str| {
        let n = ipc356::read(&format!("{t}{}999\n", smd("A")));
        let m: Vec<String> = n.warnings.into_iter().map(|w| w.message).collect();
        (n.units, m.join("; "))
    };
    let (units, m) = text(&format!("P  UNITS METRIC\n{U}"));
    assert_eq!(units, Units::Millimetre);
    assert!(m.contains("`METRIC`") && m.contains("millimetres"), "{m}");
    assert!(!m.contains("inches"), "{m}");
    let (units, m) = text("P  UNITS METRIC\n");
    assert_eq!(units, Units::Inch);
    assert!(m.contains("inches are assumed"), "{m}");
}

/// GN8-13
#[test]
fn lines_may_end_with_a_carriage_return_alone() {
    let t = format!("{U}{}999\n{}", smd("A"), smd("LATE"));
    for end in ["\r", "\r\n"] {
        let t = t.replace('\n', end);
        assert_eq!(identify("b.ipc", &t), FileKind::Netlist);
        let n = ipc356::read(&t);
        assert!(n.warnings.is_empty(), "{:?}", n.warnings);
        assert_eq!(n.nets(), ["A"]);
    }
}
