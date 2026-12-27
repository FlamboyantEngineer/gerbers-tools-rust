//! Layers told from file names that also hold a board name.
use ecad_model::layer::{Layer, Side};
use gerber_tools::{FileKind, SourceFile, identify, read_set};

const FLASH: &str = "%FSLAX46Y46*%%MOMM*%%ADD10C,1*%D10*X0Y0D03*M02*";

/// GT-LAYER-3.5: a name that groups as a layer of a board is read as that layer.
#[test]
fn a_board_name_before_the_words_of_a_layer_does_not_hide_it() {
    let names = [
        "amp_copper_top.gbr",
        "amp_copper_bottom.gbr",
        "amp_solder_mask_top.gbr",
        "amp-TopSilk.gbr",
        "amp Bottom Overlay.gbr",
    ];
    let design = read_set(&names.map(|name| SourceFile { name, text: FLASH }));
    let board = design.board.unwrap();
    let layers: Vec<Layer> = board.layers.iter().map(|l| l.layer).collect();
    assert_eq!(
        layers,
        [
            Layer::TOP_COPPER,
            Layer::BOTTOM_COPPER,
            Layer::SolderMask(Side::Top),
            Layer::Silkscreen(Side::Top),
            Layer::Silkscreen(Side::Bottom),
        ]
    );
    assert_eq!(board.copper_layer_count, 2);
    assert_eq!(design.diagnostics, []);
}

/// GT-LAYER-3.5
#[test]
fn a_bare_side_after_a_board_name_names_no_layer() {
    for name in ["my_board_top.gbr", "amp-bottom.gbr", "my_board_outline.gtl"] {
        let expected = name.ends_with("gtl").then_some(Layer::TOP_COPPER);
        assert_eq!(identify(name, FLASH), FileKind::Gerber(expected), "{name}");
    }
    let alone = FileKind::Gerber(Some(Layer::TOP_COPPER));
    assert_eq!(identify("top.gbr", FLASH), alone);
}
