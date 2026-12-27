//! What the name of a file says (specs/LAYERS.md, GT-LAYER-1.7).

use gerber_tools::layers::{
    is_drill_extension, is_gerber_extension, is_job_extension, is_netlist_extension,
};
use gerber_tools::{FileRole, group_files, role_of_name};

const NAMES: [&str; 26] = [
    "a.gbr",
    "a.GTL",
    "a.gm27",
    "a.g53",
    "a.gp12",
    "a.top",
    "a.pho",
    "a.gerber",
    "a.drl",
    "a.XLN",
    "a.exc",
    "a.drd",
    "a.txt_drl",
    "a.nc",
    "a.tap",
    "a.xnc",
    "a.ipc",
    "a.d356",
    "a.356",
    "a.ipc356",
    "a.ipcd356",
    "a.GbrJob",
    "a.txt",
    "a.kicad_pcb",
    "a.pdf",
    "a",
];

/// GT-LAYER-1.7: the role agrees with the extensions, and every such file joins a group.
#[test]
fn a_fabrication_file_has_a_role_when_it_joins_a_group() {
    for name in NAMES {
        let path = format!("fab.gbr/{name}");
        let role = role_of_name(&path);
        assert_eq!(role, role_of_name(name));
        let extension = name.split_once('.').map_or("", |(_, e)| e);
        let expected = match extension {
            "txt" => None,
            e if is_gerber_extension(e) => Some(FileRole::Artwork),
            e if is_drill_extension(e) => Some(FileRole::Drill),
            e if is_netlist_extension(e) => Some(FileRole::Netlist),
            e if is_job_extension(e) => Some(FileRole::Job),
            _ => None,
        };
        assert_eq!(role, expected, "{name}");
        let grouped = !group_files(&[path], &mut |_: &str| Ok(None)).is_empty();
        assert_eq!(role.is_some(), grouped, "{name}");
    }
    assert_eq!(role_of_name("a.drl"), Some(FileRole::Drill));
    assert_eq!(role_of_name("a.d356"), Some(FileRole::Netlist));
    assert_eq!(role_of_name("a.GbrJob"), Some(FileRole::Job));
}

/// GT-LAYER-1.7, GT-ODB-1.7
#[test]
fn odb_names_have_their_own_roles() {
    for archive in [
        "job.tgz",
        "job.tar.GZ",
        "job.zip",
        "job.odb++",
        "a/job.tar.z",
    ] {
        assert_eq!(role_of_name(archive), Some(FileRole::Archive), "{archive}");
    }
    for matrix in [
        "matrix/matrix",
        "job/Matrix/MATRIX.Z",
        "job/matrix/matrix.gz",
    ] {
        assert_eq!(role_of_name(matrix), Some(FileRole::OdbMatrix), "{matrix}");
    }
    for other in ["features.z", "a.gz", "matrix", "job/matrix.txt"] {
        assert_eq!(role_of_name(other), None, "{other}");
    }
}
