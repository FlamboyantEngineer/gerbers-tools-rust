//! Files given as they are stored, in UTF-8 or Latin-1 (specs/README.md, GT-CORE-1.9).

use ecad_model::Layer;
use gerber_tools::{
    FileKind, SourceBytes, SourceFile, gerber, group_files, identify_bytes, ipc356,
    read_file_bytes, read_group, read_group_bytes, read_set_bytes,
};
use std::sync::Arc;

/// Two lands, 10 mm apart.
const LANDS: &str = "%FSLAX46Y46*%%MOMM*%%ADD10C,1.6*%D10*X10000000Y10000000D03*\
    X20000000Y10000000D03*M02*";
/// The nets `SIG_Ä` and `SIG_Ö` of the lands.
const NETLIST: &str = "P  UNITS CUST 1\n\
    327SIG_Ä            R1    -1          A01X+010000Y+010000X1600Y1600R000 S0\n\
    327SIG_Ö            R1    -2          A01X+020000Y+010000X1600Y1600R000 S0\n999\n";

fn latin1(text: &str) -> Vec<u8> {
    text.chars().map(|c| u8::try_from(c).unwrap()).collect()
}

fn source<'a>(name: &'a str, data: &'a [u8]) -> SourceBytes<'a> {
    SourceBytes { name, data }
}

/// The names of the nets on the copper objects.
fn copper_nets(design: &ecad_model::Design) -> Vec<&str> {
    let board = design.board.as_ref().unwrap();
    let nets = board.graphics.iter().filter_map(|g| g.net);
    nets.map(|n| board.nets[n].name.as_str()).collect()
}

/// GT-CORE-1.9: two nets that differ in one Latin-1 byte stay two.
#[test]
fn latin1_net_names_stay_apart() {
    for netlist in [latin1(NETLIST), NETLIST.as_bytes().to_vec()] {
        let files = [
            source("amp.gtl", LANDS.as_bytes()),
            source("amp.ipc", &netlist),
        ];
        assert_eq!(identify_bytes("amp.ipc", &netlist), FileKind::Netlist);
        assert_eq!(
            ipc356::read_bytes(&netlist).nets(),
            ["SIG_\u{c4}", "SIG_\u{d6}"]
        );
        let design = read_group_bytes(&files).unwrap();
        assert!(design.diagnostics.is_empty(), "{:?}", design.diagnostics);
        assert_eq!(copper_nets(&design), ["SIG_\u{c4}", "SIG_\u{d6}"]);
        assert_eq!(read_set_bytes(&files), design);
    }
}

/// GT-CORE-1.9: the same for the X2 names in the artwork, which join those of a UTF-8 netlist.
#[test]
fn latin1_attributes_name_the_nets_of_a_utf8_netlist() {
    let gerber_text = LANDS
        .replace("D10*X1", "D10*%TO.N,SIG_Ä*%X1")
        .replace("X2", "%TO.N,SIG_Ö*%X2");
    let bytes = latin1(&gerber_text);
    let image = gerber::read_bytes(&bytes);
    let names: Vec<_> = image.items.iter().map(|i| i.net.as_deref()).collect();
    assert_eq!(names, [Some("SIG_\u{c4}"), Some("SIG_\u{d6}")]);
    assert!(image.warnings.is_empty(), "{:?}", image.warnings);

    let design = read_group_bytes(&[
        source("amp.gtl", &bytes),
        source("amp.ipc", NETLIST.as_bytes()),
    ])
    .unwrap();
    assert!(design.diagnostics.is_empty(), "{:?}", design.diagnostics);
    assert_eq!(design.board.as_ref().unwrap().nets.len(), 2);
    assert_eq!(copper_nets(&design), ["SIG_\u{c4}", "SIG_\u{d6}"]);
}

/// GT-GROUP-3.1: a job file with a name in Latin-1 finds its layer.
#[test]
fn a_latin1_job_names_its_files() {
    let job =
        latin1(r#"{"FilesAttributes":[{"Path":"Gerät.gbr","FileFunction":"Copper,L1,Top"}]}"#);
    let paths = ["Ger\u{e4}t.gbr", "amp.gbrjob"].map(String::from);
    let groups = group_files(&paths, |_| Some(Arc::new(job.clone())));
    assert_eq!(groups.len(), 1, "{groups:?}");
    assert_eq!(groups[0].documents, ["amp.gbrjob", "Ger\u{e4}t.gbr"]);
    let design = read_group_bytes(&[
        source("amp.gbrjob", &job),
        source("Ger\u{e4}t.gbr", LANDS.as_bytes()),
    ])
    .unwrap();
    assert_eq!(design.board.unwrap().graphics[0].layer, Layer::TOP_COPPER);
}

/// The text functions give what the byte functions give.
#[test]
fn text_and_bytes_give_the_same_board() {
    let texts = [("amp.gtl", LANDS), ("amp.ipc", NETLIST)];
    let files = texts.map(|(name, text)| SourceFile { name, text });
    let design = read_group(&files).unwrap();
    assert_eq!(
        read_group_bytes(&files.map(SourceBytes::from)).unwrap(),
        design
    );
    assert_eq!(
        read_file_bytes("amp.gtl", LANDS.as_bytes()),
        gerber_tools::read_file("amp.gtl", LANDS)
    );
}
