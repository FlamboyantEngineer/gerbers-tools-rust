//! One small board as a native model, a Gerber set and an ODB++ job. Each form is written on its own from the plain
//! description, and none from another.

mod gerber;
mod job;
mod native;

pub use gerber::{gerber, gerber_files, open_set};
pub use job::{job, job_files, open_job};
pub use native::native;

use ecad_model::Point;

/// A place in millimetres.
pub type At = (f64, f64);

/// What a piece of artwork looks like, in millimetres.
#[derive(Debug, Clone, Copy)]
pub enum Form {
    /// Width and height around the place.
    Rect(At, f64, f64),
    /// The diameter around the place.
    Disc(At, f64),
    /// The width of a round stroke, and its ends.
    Line(f64, At, At),
    /// A filled rectangle by two corners.
    Area(At, At),
}

/// What a piece of copper is for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Use {
    /// The land of a pin: the component and the number.
    Pin(&'static str, &'static str),
    Via,
    Drawn,
}

#[derive(Debug, Clone, Copy)]
pub struct Art {
    pub form: Form,
    pub net: Option<&'static str>,
    pub role: Use,
    /// Whether it erases what comes before it.
    pub clear: bool,
}

pub fn drawn(form: Form) -> Art {
    Art {
        form,
        net: None,
        role: Use::Drawn,
        clear: false,
    }
}

pub fn clear(form: Form) -> Art {
    Art {
        clear: true,
        ..drawn(form)
    }
}

pub fn copper(net: &'static str, form: Form) -> Art {
    Art {
        net: Some(net),
        ..drawn(form)
    }
}

pub fn pin(part: &'static str, number: &'static str, net: &'static str, form: Form) -> Art {
    Art {
        role: Use::Pin(part, number),
        ..copper(net, form)
    }
}

pub fn via_land(net: &'static str, at: At, diameter: f64) -> Art {
    Art {
        role: Use::Via,
        ..copper(net, Form::Disc(at, diameter))
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    Via(&'static str),
    Pin(&'static str, &'static str, &'static str),
    Mechanical,
    /// Takes away the barrel of a plated hole on its layers.
    Back,
    /// The source says nothing of it.
    Silent,
}

#[derive(Debug, Clone, Copy)]
pub struct Bore {
    /// Both ends of a slot, or the centre twice.
    pub ends: [At; 2],
    pub diameter: f64,
    /// `None` when the source does not say.
    pub plated: Option<bool>,
    pub kind: Kind,
    /// The first and the last copper layer, counted from 1. `None` when the source does not say.
    pub span: Option<(usize, usize)>,
    pub filled: bool,
    pub capped: bool,
    /// How many records describe it.
    pub records: usize,
}

pub fn bore(kind: Kind, at: At, diameter: f64, span: (usize, usize)) -> Bore {
    Bore {
        ends: [at; 2],
        diameter,
        plated: Some(matches!(kind, Kind::Via(_) | Kind::Pin(..))),
        kind,
        span: Some(span),
        filled: false,
        capped: false,
        records: 1,
    }
}

/// The thickness of a solder mask in a stack-up, millimetres.
const MASK: f64 = 0.01;

/// A layer of the stack-up. The coatings that the board has are added to these.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Slab {
    Copper(f64),
    Dielectric(f64),
}

/// A board, its coordinates from its lower left corner.
#[derive(Debug, Clone, Default)]
pub struct Plain {
    pub size: At,
    /// The artwork of the copper layers from the top.
    pub copper: Vec<Vec<Art>>,
    /// The negative ones, counted from 1, with their net. Their artwork is the gaps.
    pub planes: Vec<(usize, &'static str)>,
    /// Top and bottom. `None` where the source has no such layer.
    pub mask: [Option<Vec<Art>>; 2],
    pub legend: [Option<Vec<Art>>; 2],
    pub paste: [Option<Vec<Art>>; 2],
    pub bores: Vec<Bore>,
    /// Whether the source says that the diameters are the finished ones. Drill files cannot.
    pub is_finished: bool,
    pub stack: Vec<Slab>,
    /// The thickness that the source declares.
    pub thickness: Option<f64>,
}

impl Plain {
    fn plane(&self, number: usize) -> Option<&'static str> {
        let mut planes = self.planes.iter();
        planes.find(|p| p.0 == number).map(|p| p.1)
    }

    /// The nets in the order of their first object.
    fn nets(&self) -> Vec<&'static str> {
        let of_bores = self.bores.iter().filter_map(|b| match b.kind {
            Kind::Via(net) | Kind::Pin(_, _, net) => Some(net),
            Kind::Mechanical | Kind::Back | Kind::Silent => None,
        });
        let drawn = self.copper.iter().flatten().filter_map(|a| a.net);
        let mut nets = Vec::new();
        for net in drawn.chain(of_bores).chain(self.planes.iter().map(|p| p.1)) {
            if !nets.contains(&net) {
                nets.push(net);
            }
        }
        nets
    }

    /// The parts in the order of their first pin.
    fn parts(&self) -> Vec<&'static str> {
        let mut parts = Vec::new();
        for (part, _) in self.pins() {
            if !parts.contains(&part) {
                parts.push(part);
            }
        }
        parts
    }

    /// Every pin once, with its first land: the layer, and the artwork.
    fn pins(&self) -> Vec<(&'static str, Land<'_>)> {
        let mut pins: Vec<(&'static str, Land<'_>)> = Vec::new();
        for (layer, art) in self.copper.iter().enumerate() {
            for art in art {
                if let Use::Pin(part, number) = art.role
                    && !pins.iter().any(|(p, l)| (*p, l.number) == (part, number))
                {
                    pins.push((part, Land { number, layer, art }));
                }
            }
        }
        pins
    }
}

struct Land<'a> {
    number: &'static str,
    /// Counted from 0.
    layer: usize,
    art: &'a Art,
}

pub fn mm(v: f64) -> i64 {
    (v * 1e6).round() as i64
}

pub fn at((x, y): At) -> Point {
    Point::new(mm(x), mm(y))
}

fn moved((x, y): At, by: At) -> At {
    (x + by.0, y + by.1)
}

impl Form {
    /// Its centre, or that of a line.
    fn place(self) -> At {
        match self {
            Self::Rect(at, ..) | Self::Disc(at, _) => at,
            Self::Line(_, a, b) | Self::Area(a, b) => {
                (f64::midpoint(a.0, b.0), f64::midpoint(a.1, b.1))
            }
        }
    }

    fn moved(self, by: At) -> Self {
        match self {
            Self::Rect(at, w, h) => Self::Rect(moved(at, by), w, h),
            Self::Disc(at, d) => Self::Disc(moved(at, by), d),
            Self::Line(w, a, b) => Self::Line(w, moved(a, by), moved(b, by)),
            Self::Area(a, b) => Self::Area(moved(a, by), moved(b, by)),
        }
    }
}
