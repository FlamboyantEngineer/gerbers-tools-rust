//! The component pins of a fabrication set (specs/NETLIST.md, GT-NET-8).

use ecad_model::{Point, layer::Side};
use gerber_tools::{SourceBytes, read_group_bytes};

/// Four lands on the top of a board with two layers.
const TOP: &str = "%FSLAX46Y46*%%MOMM*%%ADD10C,1.6*%D10*X10000000Y10000000D03*\
    X20000000Y10000000D03*X20000000Y25000000D03*X40000000Y12000000D03*M02*";
const BOTTOM: &str = "%FSLAX46Y46*%%MOMM*%M02*";

/// The record of a point at `x`, `y` in micrometres; `field` is the hole and the access side.
fn record(kind: u16, net: &str, part: &str, pin: &str, field: &str, at: (i32, i32)) -> String {
    format!(
        "{kind}{net:<17}{part:<6}-{pin:<4} {field:>9}X{:+07}Y{:+07}X1600Y1600R000 S0\n",
        at.0, at.1
    )
}

/// Designator, number, net name, position and side of each pin.
type Pin = (String, String, Option<String>, Point, Option<Side>);

fn pins(records: &str) -> Vec<Pin> {
    let netlist = format!("P  UNITS CUST 1\n{records}999\n");
    let design = read_group_bytes(&[
        SourceBytes {
            name: "amp.gtl",
            data: TOP.as_bytes(),
        },
        SourceBytes {
            name: "amp.gbl",
            data: BOTTOM.as_bytes(),
        },
        SourceBytes {
            name: "amp.ipc",
            data: netlist.as_bytes(),
        },
    ])
    .unwrap();
    let board = design.board.unwrap();
    let nets = board.nets;
    board
        .test_points
        .into_iter()
        .map(|p| {
            let net = p.net.map(|n| nets[n].name.clone());
            (p.designator, p.pin, net, p.position, p.side)
        })
        .collect()
}

fn pin(part: &str, number: &str, net: Option<&str>, at: (f64, f64), side: Option<Side>) -> Pin {
    let net = net.map(str::to_owned);
    let position = Point::from_mm(at.0, at.1);
    (part.to_owned(), number.to_owned(), net, position, side)
}

/// GT-NET-8.1, 8.2, 8.3
#[test]
fn a_netlist_gives_the_pins_of_its_components() {
    let records = [
        record(317, "SIG", "J1", "1", "D0800PA00", (10_000, 10_000)),
        record(317, "SIG", "VIA", "1", "D0800PA00", (20_000, 10_000)),
        record(317, "SIG", "via", "2", "D0800PA00", (20_000, 10_000)),
        record(327, "GND", "U1", "2", "A02", (20_000, 25_000)),
        // The same pin again, and on another net.
        record(327, "GND", "U1", "2", "A02", (21_000, 25_000)),
        record(327, "PWR", "U1", "2", "A01", (40_000, 12_000)),
        record(327, "N/C", "U1", "3", "A01", (40_000, 12_000)),
        // No pin, and no part.
        record(327, "GND", "FID1", "", "A01", (40_000, 12_000)),
        record(327, "GND", "", "4", "A01", (40_000, 12_000)),
    ];
    assert_eq!(
        pins(&records.concat()),
        [
            pin("J1", "1", Some("SIG"), (10.0, 10.0), None),
            pin("U1", "2", Some("GND"), (20.0, 25.0), Some(Side::Bottom)),
            pin("U1", "2", Some("PWR"), (40.0, 12.0), Some(Side::Top)),
            pin("U1", "3", None, (40.0, 12.0), Some(Side::Top)),
        ]
    );
}

/// GT-NET-8.3: a netlist with another origin gives positions on the board.
#[test]
fn pins_lie_on_the_board_of_a_shifted_netlist() {
    let lands = [(10, 10), (20, 10), (20, 25), (40, 12)];
    let records: String = lands
        .iter()
        .enumerate()
        .map(|(k, (x, y))| {
            let at = ((x + 5) * 1000, (y - 3) * 1000);
            record(327, "SIG", "U1", &(k + 1).to_string(), "A01", at)
        })
        .collect();
    let found: Vec<Point> = pins(&records).into_iter().map(|p| p.3).collect();
    let expected = lands.map(|(x, y)| Point::from_mm(f64::from(x), f64::from(y)));
    assert_eq!(found, expected);
}

/// A set without a netlist names no pins.
#[test]
fn artwork_alone_has_no_pins() {
    let design = read_group_bytes(&[SourceBytes {
        name: "amp.gtl",
        data: TOP.as_bytes(),
    }])
    .unwrap();
    assert_eq!(design.board.unwrap().test_points, []);
}
