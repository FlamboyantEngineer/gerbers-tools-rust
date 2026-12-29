//! What the files say about lands and holes beside their geometry, for [`Board::fabrication`].

use ecad_model::Owner;
use ecad_model::board::{Board, PinRef};
use ecad_model::fabrication::{Evidence, Flash, LandRecord};
use ecad_model::geometry::Coord;

use crate::flash::Flashed;
use crate::gerber::Item;
use crate::layers;

/// Most lands of one set. A record takes as much memory as the graphic it is about.
const MAX_LANDS: usize = 500_000;
/// The longer side of the smallest flash without a function that counts as a land: 50 um. Programs that paint areas
/// dot by dot use smaller ones, and no part has such a land.
const MIN_LAND: Coord = 50_000;

/// The one of two pieces of evidence that says more.
pub(crate) fn stronger(a: Evidence, b: Evidence) -> Evidence {
    match (a, b) {
        (Evidence::Stated, _) | (_, Evidence::Stated) => Evidence::Stated,
        (Evidence::Inferred, _) | (_, Evidence::Inferred) => Evidence::Inferred,
        (Evidence::Unknown, Evidence::Unknown) => Evidence::Unknown,
    }
}

/// Finds the lands among the objects of a copper layer, which become graphics one by one.
pub(crate) struct LandFinder {
    /// The index of the first object among the graphics of the board.
    base: usize,
    flashes: std::iter::Peekable<std::vec::IntoIter<Flashed>>,
}

impl LandFinder {
    /// For an image whose objects follow the graphics that `board` has.
    pub(crate) fn new(board: &Board, flashes: Vec<Flashed>) -> Self {
        Self {
            base: board.graphics.len(),
            flashes: flashes.into_iter().peekable(),
        }
    }

    /// Records the land that starts with `item`, object number `index` of the image. Returns false when the set has too
    /// many already.
    pub(crate) fn see(&mut self, board: &mut Board, index: usize, item: &Item) -> bool {
        let flash = self.flashes.next_if(|f| f.first == index);
        let use_of = item.function.as_deref().map(layers::land_from_function);
        // A flash is a land unless its use says otherwise, and a region is one only when its use says so.
        let (function, definition) = match (use_of, &flash) {
            (Some(Some(found)), Some(_)) => found,
            (Some(Some(found)), None) if item.region && !item.clear => found,
            (None, Some(flash)) => {
                let (_, size) = flash.form();
                if size.width.max(size.height) < MIN_LAND {
                    return true;
                }
                (None, None)
            }
            _ => return true,
        };
        let lands = &mut board.fabrication.lands;
        if lands.len() >= MAX_LANDS {
            return false;
        }
        let first = self.base + index;
        let count = flash.as_ref().map_or(1, |f| f.count);
        lands.push(LandRecord {
            more: (first + 1..first + count).collect(),
            function,
            definition,
            pin: item.pin.as_ref().map(|pin| PinRef {
                designator: pin.designator.clone(),
                pad: pin.number.clone(),
            }),
            flash: flash.map(|flash| {
                let (shape, size) = flash.form();
                Flash {
                    position: flash.at,
                    shape,
                    size,
                    rotation: flash.rotation,
                }
            }),
            ..LandRecord::new(Owner::Graphic(first))
        });
        true
    }
}
