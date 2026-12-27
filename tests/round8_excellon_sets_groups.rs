//! Finding the boards among many files.
use gerber_tools::{SourceFile, group_files, read_group};

const F: &str = "%FSLAX24Y24*%%MOMM*%%ADD10C,1*%D10*X0Y0D03*M02*";
const D: &str = "M48\nMETRIC\nT1C0.8\n%\nT1\nX1.0Y1.0\nM30\n";

fn groups(paths: &[&str]) -> Vec<(String, usize)> {
    let paths: Vec<_> = paths.iter().map(|p| (*p).to_owned()).collect();
    group_files(&paths, &mut |_: &str| Ok(None))
        .into_iter()
        .map(|g| (g.name, g.documents.len()))
        .collect()
}

fn named(expected: &[(&str, usize)]) -> Vec<(String, usize)> {
    expected.iter().map(|&(n, k)| (n.to_owned(), k)).collect()
}

/// GX8-1, GT-GROUP-1.3, 2.1
#[test]
fn one_board_with_generic_layer_names_is_one_group() {
    let generic = [
        "out/copper_top.gbr",
        "out/copper_bottom.gbr",
        "out/soldermask_top.gbr",
        "out/soldermask_bottom.gbr",
        "out/silkscreen_top.gbr",
        "out/silkscreen_bottom.gbr",
        "out/profile.gbr",
        "out/drill_1_16.xln",
    ];
    assert_eq!(groups(&generic), named(&[("out", 8)]));
    let root: Vec<_> = generic.iter().map(|p| &p[4..]).collect();
    assert_eq!(groups(&root), named(&[("Gerbers", 8)]));
    for names in [
        ["copper_top", "copper_bottom", "mask_top", "mask_bottom"],
        ["top_copper", "bottom_copper", "top_mask", "bottom_mask"],
        ["TopLayer", "BottomLayer", "TopSilk", "BottomSilk"],
        [
            "solder_mask_top",
            "solder_mask_bot",
            "silk_screen_top",
            "silk_screen_bot",
        ],
    ] {
        let paths: Vec<_> = names.iter().map(|n| format!("out/{n}.gbr")).collect();
        let paths: Vec<_> = paths.iter().map(String::as_str).collect();
        assert_eq!(groups(&paths), named(&[("out", 4)]), "{names:?}");
        // Behind the name of the board.
        let paths: Vec<_> = names.iter().map(|n| format!("out/amp_{n}.gbr")).collect();
        let mut paths: Vec<_> = paths.iter().map(String::as_str).collect();
        paths.push("out/amp.drl");
        assert_eq!(groups(&paths), named(&[("amp", 5)]), "{names:?}");
    }
    // Two sides with many files each are still one board.
    let sides = ["top.gtl", "top.gto", "top.gts", "bottom.gbl", "bottom.gbo"];
    assert_eq!(groups(&sides), named(&[("Gerbers", 5)]));
}

/// GX8-1, GT-GROUP-2.1
#[test]
fn two_boards_with_generic_layer_names_are_two_groups() {
    let paths = [
        "out/a_copper_bottom.gbr",
        "out/a_copper_top.gbr",
        "out/b_copper_bottom.gbr",
        "out/b_copper_top.gbr",
    ];
    assert_eq!(groups(&paths), named(&[("a", 2), ("b", 2)]));
    // Files that name no board make neither of them larger.
    let mut more = paths.to_vec();
    more.extend(["out/copper_top.gbr", "out/profile.gbr"]);
    assert_eq!(groups(&more), named(&[("a", 2), ("b", 2), ("out", 2)]));
    // A board can be called after a layer when the extension tells the layers.
    let paths = ["amp.gbl", "amp.gtl", "profile.gbl", "profile.gtl"];
    assert_eq!(groups(&paths), named(&[("amp", 2), ("profile", 2)]));
    let paths = [
        "a_board_copper_top.gbr",
        "a_board_outline.gbr",
        "b_board_copper_top.gbr",
        "b_board_outline.gbr",
    ];
    assert_eq!(groups(&paths), named(&[("a_board", 2), ("b_board", 2)]));
    // One file keeps its own name.
    assert_eq!(groups(&["out/top.gbr"]), named(&[("top", 1)]));
}

/// GX8-12, GT-GROUP-1.2, 1.3
#[test]
fn drill_names_lose_all_their_suffixes() {
    for drills in [
        ["amp-PTH-1-2.drl", "amp-PTH-3-4.drl"],
        ["amp-plated.drl", "amp-non-plated.drl"],
        ["amp-RoundHoles-Plated.TXT", "amp-SlotHoles-Plated.TXT"],
        ["amp-RoundHoles-NonPlated.TXT", "amp-NON-PTH.TXT"],
        ["amp-PTH-front-in1.drl", "amp-drill.drl"],
    ] {
        let mut paths = vec!["out/amp.GTL".to_owned(), "out/amp.GBL".to_owned()];
        paths.extend(drills.iter().map(|d| format!("out/{d}")));
        let paths: Vec<_> = paths.iter().map(String::as_str).collect();
        assert_eq!(groups(&paths), named(&[("amp", 4)]), "{drills:?}");
    }
    // Artwork that has the longer name keeps its drills.
    let paths = [
        "amp-F_Cu.gbr",
        "amp-PTH.drl",
        "amp_1_2-F_Cu.gbr",
        "amp_1_2-PTH-1-2.drl",
    ];
    assert_eq!(groups(&paths), named(&[("amp", 2), ("amp_1_2", 2)]));
}

/// GX8-3, GT-GROUP-3.2
#[test]
fn a_file_the_job_describes_is_read_whatever_its_extension() {
    let job = r#"{"FilesAttributes":[
        {"Path":"a-F_Cu.gbr","FileFunction":"Copper,L1,Top"},
        {"Path":"ncdrill.txt","FileFunction":"Plated,1,2,PTH"},
        {"Path":"a.G2L","FileFunction":["Copper","L2","Inr"]},
        {"Path":"notes.md"},
        {"Path":"a.gbrjob","FileFunction":"Other"}]}"#;
    let files = [
        ("a.gbrjob", job),
        ("a-F_Cu.gbr", F),
        ("NCDrill.txt", D),
        ("a.G2L", F),
        ("notes.md", "hello"),
    ];
    let paths = files.map(|(name, _)| name.to_owned());
    let found = group_files(&paths, &mut |_: &str| Ok(Some(job.as_bytes().to_vec())));
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].documents, paths[..4]);
    let d = read_group(&files.map(|(name, text)| SourceFile { name, text })).unwrap();
    assert!(d.diagnostics.is_empty(), "{:?}", d.diagnostics);
    let b = d.board.unwrap();
    assert_eq!((b.holes.len(), b.graphics.len()), (1, 2));
}

/// GX8-20: 2000 boards took minutes in a build without optimisation, now about a second.
#[test]
fn many_boards_in_a_folder_are_found_fast() {
    let paths: Vec<String> = (0..2000)
        .flat_map(|i| {
            ["-F_Cu.gbr", "-B_Cu.gbr", ".drl", ".d356", ".gbrjob"]
                .map(|end| format!("o/b{i:04}{end}"))
        })
        .collect();
    let start = std::time::Instant::now();
    let with_jobs = group_files(&paths, &mut |job: &str| {
        let stem = job.strip_prefix("o/").unwrap();
        let stem = stem.strip_suffix(".gbrjob").unwrap();
        let text = format!(r#"{{"FilesAttributes":[{{"Path":"{stem}-F_Cu.gbr"}}]}}"#);
        Ok(Some(text.into_bytes()))
    });
    let loose: Vec<_> = paths
        .iter()
        .filter(|p| !p.ends_with(".gbrjob"))
        .cloned()
        .collect();
    let loose = group_files(&loose, &mut |_: &str| Ok(None));
    assert!(start.elapsed().as_secs() < 20, "{:?}", start.elapsed());
    assert_eq!(loose.len(), 2000);
    assert!(loose.iter().all(|g| g.documents.len() == 4));
    // Each job lists one file and takes the drills and the netlist of its name.
    let jobs: Vec<_> = with_jobs
        .iter()
        .filter(|g| g.path.ends_with(".gbrjob"))
        .collect();
    assert_eq!(jobs.len(), 2000);
    assert!(jobs.iter().all(|g| g.documents.len() == 4));
}
