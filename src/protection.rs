//! Fabrication layers that mark which vias are filled, capped, plugged or covered: one flash
//! over each such via, with no more in the file than the place and what is done there.

use std::collections::HashMap;

use ecad_model::board::{Board, ViaProtection};
use ecad_model::geometry::{Coord, Point};
use ecad_model::layer::{Layer, LayerSpan, Side};

/// What a layer says is done at its places.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mark {
    Fill,
    Cap,
    Plug(Side),
    Cover(Side),
    /// Mask over the via, which the mask artwork shows as well.
    Tent,
}

impl Mark {
    /// The mark of a Gerber `FileFunction`: `Viafill`, or what KiCad writes for the others,
    /// such as `Other,Filling` and `Other,Plugging-Front`.
    pub(crate) fn from_file_function(function: &str) -> Option<Self> {
        let mut fields = function.split([',', '*']).map(str::trim);
        let kind = fields.next()?;
        if kind.eq_ignore_ascii_case("viafill") {
            return Some(Self::Fill);
        }
        if !kind.eq_ignore_ascii_case("other") {
            return None;
        }
        let name = fields.next()?.to_ascii_lowercase();
        match name.split_once('-') {
            Some((work, side)) => Self::on_side(work, side),
            None => Self::through(&name),
        }
    }

    /// The mark of a layer that KiCad names after its work, such as `filling_f.cu-b.cu` and
    /// `plugging_front` in an ODB++ job. `name` is in lower case.
    pub(crate) fn from_layer_name(name: &str) -> Option<Self> {
        let (work, rest) = name.split_once('_')?;
        Self::on_side(work, rest).or_else(|| Self::through(work))
    }

    fn through(work: &str) -> Option<Self> {
        match work {
            "filling" => Some(Self::Fill),
            "capping" => Some(Self::Cap),
            _ => None,
        }
    }

    fn on_side(work: &str, side: &str) -> Option<Self> {
        let side = match side {
            "front" => Side::Top,
            "back" => Side::Bottom,
            _ => return None,
        };
        match work {
            "plugging" => Some(Self::Plug(side)),
            "covering" => Some(Self::Cover(side)),
            "tenting" => Some(Self::Tent),
            _ => None,
        }
    }

    /// Whether the mark is about both ends of a hole, so that its layer names a span.
    pub(crate) fn is_through(self) -> bool {
        matches!(self, Self::Fill | Self::Cap)
    }

    fn set(self, protection: &mut ViaProtection) {
        match self {
            Self::Fill => protection.filled = true,
            Self::Cap => protection.capped = true,
            Self::Plug(side) => protection.plugged[side as usize] = true,
            Self::Cover(side) => protection.covered[side as usize] = true,
            Self::Tent => {}
        }
    }

    /// Whether the mark can be about a hole through the layers of `span`.
    fn reaches(self, span: LayerSpan) -> bool {
        match self {
            Self::Plug(side) | Self::Cover(side) => span.contains(match side {
                Side::Top => Layer::TOP_COPPER,
                Side::Bottom => Layer::BOTTOM_COPPER,
            }),
            Self::Fill | Self::Cap | Self::Tent => true,
        }
    }
}

/// One such layer.
#[derive(Debug, Clone)]
pub(crate) struct Marks {
    pub(crate) mark: Mark,
    /// The holes meant, by the layers they go through; `None` for all.
    pub(crate) span: Option<LayerSpan>,
    pub(crate) places: Vec<Point>,
}

/// Largest difference between a coordinate of a hole and of its mark: the files round
/// differently.
const TOLERANCE: Coord = 3_000;
/// Edge of a cell of the index of places.
const CELL: Coord = 10_000;
/// Most places kept in one cell, so that a crowded one stays cheap to search.
const MAX_PER_CELL: usize = 64;

/// Sets what `layer` says on the plated holes and vias of the board. Returns how many of its
/// places are at none.
pub(crate) fn apply(layer: &Marks, board: &mut Board) -> usize {
    let mut cells: HashMap<[Coord; 2], Vec<usize>> = HashMap::new();
    for (i, p) in layer.places.iter().enumerate() {
        let cell = cells
            .entry([p.x.div_euclid(CELL), p.y.div_euclid(CELL)])
            .or_default();
        if cell.len() < MAX_PER_CELL {
            cell.push(i);
        }
    }
    let mut used = vec![false; layer.places.len()];
    let holes = board.holes.iter_mut().filter(|h| h.drill.plated);
    let holes = holes.map(|h| (h.position, h.span.unwrap_or_default(), &mut h.protection));
    let vias = board.vias.iter_mut();
    let vias = vias.map(|v| (v.position, v.span, &mut v.protection));
    for (at, span, protection) in holes.chain(vias) {
        if layer.span.is_some_and(|s| s != span) || !layer.mark.reaches(span) {
            continue;
        }
        let range = |v: Coord| (v - TOLERANCE).div_euclid(CELL)..=(v + TOLERANCE).div_euclid(CELL);
        let mut marked = false;
        for cell in range(at.x).flat_map(|x| range(at.y).map(move |y| [x, y])) {
            for &i in cells.get(&cell).into_iter().flatten() {
                let p = layer.places[i];
                if (p.x - at.x).abs() <= TOLERANCE && (p.y - at.y).abs() <= TOLERANCE {
                    marked = true;
                    used[i] = true;
                }
            }
        }
        if marked {
            layer.mark.set(protection);
        }
    }
    used.iter().filter(|&&hit| !hit).count()
}
