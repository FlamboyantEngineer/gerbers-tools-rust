//! What a job says about lands and holes in its attributes and tool tables.

use std::collections::HashMap;

use ecad_model::fabrication::{DiameterBasis, HoleFunction, LandFunction};
use ecad_model::geometry::Coord;

use super::parse::{self, Block, Feature, Features, Units};
use super::{Job, Quota};

/// The system attributes of one feature file that tell what a feature is for.
pub(super) struct Uses {
    pad_usage: Option<usize>,
    test_point: Option<usize>,
    smd: Option<usize>,
    drill: Option<usize>,
    via_type: Option<usize>,
    plated_type: Option<usize>,
    /// Attributes that each mark a mounting or tooling hole.
    mechanical: [Option<usize>; 3],
}

impl Uses {
    pub(super) fn of(f: &Features) -> Self {
        Self {
            pad_usage: f.attr_index(".pad_usage"),
            test_point: f.attr_index(".test_point"),
            smd: f.attr_index(".smd"),
            drill: f.attr_index(".drill"),
            via_type: f.attr_index(".via_type"),
            plated_type: f.attr_index(".plated_type"),
            mechanical: [".mount_hole", ".tooling_hole", ".mechanical"].map(|n| f.attr_index(n)),
        }
    }

    /// The number of the option that attribute `index` has on a feature.
    fn option(item: &Feature, index: Option<usize>) -> Option<usize> {
        item.attrs.value(index?)?.parse().ok()
    }

    /// `.pad_usage`: 0 toeprint, 1 via, 2 and 3 global and local fiducial, 4 tooling hole, 5 bond finger.
    fn usage(&self, item: &Feature) -> Option<usize> {
        Self::option(item, self.pad_usage)
    }

    fn is_mechanical(&self, item: &Feature) -> bool {
        let mut marks = self.mechanical.iter().flatten();
        self.usage(item) == Some(4) || marks.any(|&i| item.attrs.is_set(i))
    }

    pub(super) fn land(&self, item: &Feature) -> Option<LandFunction> {
        let is_set = |index: Option<usize>| index.is_some_and(|i| item.attrs.is_set(i));
        // A test point can be a via or a fiducial by its other attributes.
        if is_set(self.test_point) {
            return Some(LandFunction::Test);
        }
        match self.usage(item) {
            Some(1) => return Some(LandFunction::Via),
            Some(2 | 3) => return Some(LandFunction::Fiducial),
            _ => {}
        }
        if self.is_mechanical(item) {
            Some(LandFunction::Mechanical)
        } else {
            is_set(self.smd).then_some(LandFunction::SurfaceMount)
        }
    }

    /// The use of a drilled feature with the tool `tool`.
    pub(super) fn hole(&self, item: &Feature, tool: Option<&Tool>) -> Option<HoleFunction> {
        let kind = tool.map(|t| t.make.as_str()).unwrap_or_default();
        // 0 drilled, 1 laser, 2 photo.
        let is_micro = matches!(Self::option(item, self.via_type), Some(1 | 2))
            || matches!(kind, "LASER" | "PHOTO");
        // 0 plated, 1 non-plated, 2 via.
        let is_via = Self::option(item, self.drill) == Some(2)
            || self.usage(item) == Some(1)
            || Self::option(item, self.via_type).is_some()
            || tool.is_some_and(|t| t.is_via);
        if is_micro {
            Some(HoleFunction::Microvia)
        } else if is_via {
            Some(HoleFunction::Via)
        } else if self.is_mechanical(item) {
            Some(HoleFunction::Mechanical)
        } else {
            let is_press_fit = Self::option(item, self.plated_type) == Some(1);
            (is_press_fit || kind == "PRESS_FIT").then_some(HoleFunction::PressFit)
        }
    }
}

/// A row of a drill tool table.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Tool {
    pub(super) plated: Option<bool>,
    /// `TYPE=VIA`.
    is_via: bool,
    /// `TYPE2`, in upper case.
    make: String,
    /// `FINISH_SIZE` and `DRILL_SIZE`, where they are given.
    finish: Option<Coord>,
    drill: Option<Coord>,
}

/// Largest difference between a size of the tool table and that of the drill symbol, which round apart: 1 um.
const SAME_SIZE: Coord = 1_000;

fn is_same(size: Option<Coord>, width: Coord) -> bool {
    size.is_some_and(|s| (s - width).abs() <= SAME_SIZE)
}

impl Tool {
    /// What the diameter `width` of a hole of this tool is.
    fn basis(&self, width: Coord) -> Basis {
        if is_same(self.finish, width) {
            (DiameterBasis::Finished, None)
        } else if is_same(self.drill, width) {
            (DiameterBasis::Drilled, self.finish)
        } else {
            (DiameterBasis::Unspecified, self.finish)
        }
    }
}

/// The tool table of a drill layer.
#[derive(Default)]
pub(super) struct Tools {
    by_number: HashMap<i64, Tool>,
    /// What the tools of a size and plating agree on, for features without a tool number.
    by_size: HashMap<(Coord, bool), Basis>,
}

/// What a diameter is, and the finished one where it is another.
pub(super) type Basis = (DiameterBasis, Option<Coord>);

impl Tools {
    pub(super) fn read(job: &Job<'_>, path: &str, units: Units) -> Self {
        let Some(text) = job.shared_text(path) else {
            return Self::default();
        };
        let (fields, blocks) = parse::structured(&text, &job.quota);
        let units = parse::get(&fields, "UNITS")
            .and_then(Units::parse)
            .unwrap_or(units);
        let tool = |b: &Block| {
            let size = |key: &str| {
                let v: f64 = b.get(key)?.parse().ok()?;
                (v.is_finite() && v > 0.0).then(|| units.size(v))
            };
            let kind = b.get("TYPE").unwrap_or_default().to_ascii_uppercase();
            Some((
                b.get("NUM")?.parse().ok()?,
                Tool {
                    // A table that does not say leaves the answer to the symbol and the attributes.
                    plated: match kind.as_str() {
                        "PLATED" | "VIA" => Some(true),
                        "NON_PLATED" => Some(false),
                        _ => None,
                    },
                    is_via: kind == "VIA",
                    make: b.get("TYPE2").unwrap_or_default().to_ascii_uppercase(),
                    finish: size("FINISH_SIZE"),
                    drill: size("DRILL_SIZE"),
                },
            ))
        };
        Self {
            by_number: blocks
                .iter()
                .filter(|b| b.name == "TOOLS")
                .filter_map(tool)
                .collect(),
            by_size: HashMap::new(),
        }
    }

    /// The tool of a feature, by its D-code.
    pub(super) fn get(&self, item: &Feature) -> Option<&Tool> {
        self.by_number.get(&item.dcode)
    }

    /// What the diameter `width` of a feature is. KiCad writes no D-code: then all tools of that size and plating have
    /// to agree.
    pub(super) fn basis(
        &mut self,
        item: &Feature,
        width: Coord,
        plated: bool,
        quota: &Quota,
    ) -> Basis {
        if let Some(tool) = self.get(item) {
            return tool.basis(width);
        }
        if let Some(&known) = self.by_size.get(&(width, plated)) {
            return known;
        }
        if !quota.work(self.by_number.len()) {
            return Basis::default();
        }
        let fits = self.by_number.values().filter(|t| {
            t.plated.is_none_or(|p| p == plated)
                && (is_same(t.finish, width) || is_same(t.drill, width))
        });
        let mut found = fits.map(|t| t.basis(width));
        let first = found.next().unwrap_or_default();
        let agreed = if found.all(|other| other == first) {
            first
        } else {
            Basis::default()
        };
        self.by_size.insert((width, plated), agreed);
        agreed
    }
}
