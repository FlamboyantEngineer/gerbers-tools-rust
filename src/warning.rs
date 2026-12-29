//! Problems found while reading one file, merged by kind.
//!
//! The readers of single files return [`Warning`]s. [`crate::read_set`] turns each into one
//! diagnostic of the design, with the file, the line and the count, and with the file name in front
//! of [`Warning::text`] in the message. All codes are in
//! the [specification](https://github.com/FlamboyantEngineer/gerbers-tools-rust/blob/main/specs/DIAGNOSTICS.md).

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use ecad_model::Severity;
use ecad_model::geometry::NM_PER_MIL;
#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

/// One kind of problem found while reading a file. Repeats of the same problem are merged into
/// one entry with a count, so a file with a thousand identical defects yields one warning.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[non_exhaustive]
pub struct Warning {
    /// Diagnostic code: `gerber.<gerber|drill|layers|netlist>.<kebab-name>`, or
    /// `odb.<area>.<kebab-name>` for an ODB++ job.
    pub code: Cow<'static, str>,
    /// Severity of the diagnostic made from it.
    pub severity: Severity,
    /// Message of the first occurrence.
    pub message: String,
    /// The line of the first occurrence in the text of the file, counted from 1; `None` when no
    /// single line has it, such as a missing end.
    pub line: Option<u32>,
    /// The layer of an ODB++ job it is about, by its name in the matrix.
    pub layer: Option<String>,
    /// What it names, each once, such as symbols, components or steps. All of them, also those
    /// that the message leaves out.
    #[cfg_attr(feature = "serde", serde(default))]
    pub items: Vec<String>,
    /// How many times it occurred (at least 1).
    pub count: usize,
    /// How many more problems of the same code, with other messages, were not kept.
    pub others: usize,
}

impl Warning {
    /// The message with the repeat count, for a diagnostic.
    pub fn text(&self) -> String {
        let mut text = self.message.clone();
        if self.count > 1 {
            text = format!("{text} ({} times)", self.count);
        }
        if self.others > 0 {
            text = format!("{text}; and {} more of this kind", self.others);
        }
        text
    }

    /// Adds a name to [`Warning::items`].
    pub(crate) fn about(&mut self, item: &str) -> &mut Self {
        self.items.push(item.to_owned());
        self
    }

    /// Names the layer. When the warning stands for several, those after the first are items.
    pub(crate) fn on_layer(&mut self, layer: &str) -> &mut Self {
        match &self.layer {
            None => self.layer = Some(layer.to_owned()),
            Some(first) if first == layer => {}
            // Layers come one after the other, and one can have many of a kind.
            Some(_) if self.items.last().is_some_and(|item| item == layer) => {}
            Some(_) => {
                self.about(layer);
            }
        }
        self
    }
}

/// Most different messages kept for one code. A message may quote the file (a D code, a record
/// tag), so a damaged file could otherwise give one diagnostic per line.
const MAX_VARIANTS: usize = 8;

/// Collects warnings, merging identical ones.
#[derive(Debug, Default)]
pub(crate) struct Warnings {
    list: Vec<Warning>,
    /// Where the entries of each code are in `list`, at most [`MAX_VARIANTS`].
    index: HashMap<&'static str, Vec<usize>>,
    /// Where in the text the reader is; `None` where no place is to blame.
    pub(crate) at: Option<usize>,
    /// The layer that is read, which each warning then names.
    pub(crate) layer: Option<String>,
    /// The symbol that is read, which each warning then has among its items.
    pub(crate) symbol: Option<String>,
    /// Where each entry of `list` first occurred.
    places: Vec<Option<usize>>,
}

impl Warnings {
    /// Records a warning.
    pub(crate) fn warn(&mut self, code: &'static str, message: impl Into<String>) {
        self.warn_repeated(code, message, 1);
    }

    /// Records a warning and gives it to take what it is about.
    pub(crate) fn warning(
        &mut self,
        code: &'static str,
        message: impl Into<String>,
    ) -> &mut Warning {
        self.add(code, Severity::Warning, message.into(), 1)
    }

    /// Records identical warnings for a skipped run without expanding it.
    pub(crate) fn warn_repeated(
        &mut self,
        code: &'static str,
        message: impl Into<String>,
        count: usize,
    ) {
        if count != 0 {
            self.add(code, Severity::Warning, message.into(), count);
        }
    }

    /// Records an informational note.
    pub(crate) fn info(&mut self, code: &'static str, message: impl Into<String>) {
        self.note(code, message);
    }

    /// Records an informational note and gives it to take what it is about.
    pub(crate) fn note(&mut self, code: &'static str, message: impl Into<String>) -> &mut Warning {
        self.add(code, Severity::Info, message.into(), 1)
    }

    /// Records an error.
    pub(crate) fn error(&mut self, code: &'static str, message: impl Into<String>) {
        self.add(code, Severity::Error, message.into(), 1);
    }

    fn add(
        &mut self,
        code: &'static str,
        severity: Severity,
        message: String,
        count: usize,
    ) -> &mut Warning {
        let kept = self.index.entry(code).or_default();
        let known = kept.iter().find(|&&i| self.list[i].message == message);
        let at = if let Some(&i) = known {
            self.list[i].count = self.list[i].count.saturating_add(count);
            i
        } else if let Some(&last) = kept.last().filter(|_| kept.len() >= MAX_VARIANTS) {
            self.list[last].others = self.list[last].others.saturating_add(count);
            last
        } else {
            kept.push(self.list.len());
            self.places.push(self.at);
            self.list.push(Warning {
                code: code.into(),
                severity,
                message,
                line: None,
                layer: None,
                items: Vec::new(),
                count,
                others: 0,
            });
            self.list.len() - 1
        };
        let warning = &mut self.list[at];
        if let Some(layer) = &self.layer {
            warning.on_layer(layer);
        }
        let symbol = self.symbol.as_ref();
        if let Some(symbol) = symbol.filter(|s| warning.items.last() != Some(s)) {
            warning.about(symbol);
        }
        warning
    }

    /// The warnings in order of first occurrence.
    pub(crate) fn into_vec(mut self) -> Vec<Warning> {
        for warning in &mut self.list {
            let mut seen = HashSet::new();
            warning.items.retain(|item| seen.insert(item.clone()));
        }
        self.list
    }

    /// [`Warnings::into_vec`] with the lines of their places in `text`, which ends lines with LF,
    /// CR or both.
    pub(crate) fn into_vec_of(mut self, text: &[u8]) -> Vec<Warning> {
        let mut places: Vec<(usize, &mut Warning)> = self
            .places
            .iter()
            .copied()
            .zip(&mut self.list)
            .filter_map(|(at, warning)| Some((at?, warning)))
            .collect();
        places.sort_by_key(|(at, _)| *at);
        let (mut line, mut from) = (1u32, 0);
        for (at, warning) in places {
            for k in from..at.min(text.len()) {
                let ends = match text[k] {
                    b'\n' => true,
                    b'\r' => text.get(k + 1) != Some(&b'\n'),
                    _ => false,
                };
                line = line.saturating_add(u32::from(ends));
            }
            from = at;
            warning.line = Some(line);
        }
        self.into_vec()
    }
}

/// Largest coordinate magnitude accepted, in nanometres (100 m). Larger values are clamped, so
/// that sums of a few coordinates can never overflow.
pub(crate) const COORD_LIMIT: i64 = 100_000_000_000;

/// Nanometres per inch.
pub(crate) const NM_PER_INCH: f64 = 1_000.0 * NM_PER_MIL;

/// Converts floating nanometres to a coordinate: rounded, clamped to [`COORD_LIMIT`], and 0
/// for a non-finite value.
pub(crate) fn to_coord(v: f64) -> i64 {
    if v.is_finite() {
        v.round().clamp(-(COORD_LIMIT as f64), COORD_LIMIT as f64) as i64
    } else {
        0
    }
}

/// Makes a point from floating nanometres with [`to_coord`].
pub(crate) fn point(x: f64, y: f64) -> ecad_model::Point {
    ecad_model::Point::new(to_coord(x), to_coord(y))
}

/// Strips a UTF-8 byte order mark.
pub(crate) fn strip_bom(bytes: &[u8]) -> &[u8] {
    bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes)
}

/// The text of a file without its byte order mark: UTF-8, or Latin-1 when it is not valid UTF-8,
/// so that two names never become one through a replacement character.
pub(crate) fn decode(bytes: &[u8]) -> Cow<'_, str> {
    let bytes = strip_bom(bytes);
    std::str::from_utf8(bytes).map_or_else(
        |_| bytes.iter().map(|&b| char::from(b)).collect(),
        Cow::Borrowed,
    )
}

/// [`strip_bom`] for decoded text.
pub(crate) fn strip_bom_str(text: &str) -> &str {
    text.strip_prefix('\u{feff}').unwrap_or(text)
}

/// Parses a finite number.
pub(crate) fn finite(text: &str) -> Option<f64> {
    text.trim().parse::<f64>().ok().filter(|v| v.is_finite())
}

/// Decodes a fixed-point coordinate written without a decimal point: `digits` are the ASCII
/// characters of the number (sign included), `int`/`dec` the declared digit counts, and
/// `pad_right` says that trailing zeros were omitted (so the digits are padded on the right to
/// the full width). A number with a decimal point is read as written. Returns file units.
pub(crate) fn fixed_point(text: &[u8], int: usize, dec: usize, pad_right: bool) -> f64 {
    if text.contains(&b'.') {
        return std::str::from_utf8(text)
            .ok()
            .and_then(|s| s.parse::<f64>().ok())
            .filter(|v| v.is_finite())
            .unwrap_or(0.0);
    }
    let neg = text.first() == Some(&b'-');
    let mut count = 0usize;
    let mut value = 0f64;
    for d in text.iter().filter(|b| b.is_ascii_digit()) {
        value = value * 10.0 + f64::from(d - b'0');
        count += 1;
    }
    let total = int.saturating_add(dec);
    if pad_right && count < total {
        value *= 10f64.powi((total - count).min(30) as i32);
    }
    let v = value / 10f64.powi(dec.min(30) as i32);
    let v = if v.is_finite() { v } else { 0.0 };
    if neg { -v } else { v }
}

/// Splits a block such as `X100Y-20D01` into (letter, number text) pairs. The number is the run
/// of digits, signs and dots after the letter. Bytes that are not ASCII letters start no word
/// and are returned as letter `0`, so a caller can report them.
pub(crate) fn words(block: &[u8]) -> impl Iterator<Item = (u8, &[u8])> {
    let mut k = 0;
    std::iter::from_fn(move || {
        let &c = block.get(k)?;
        k += 1;
        let start = k;
        while k < block.len() && matches!(block[k], b'0'..=b'9' | b'-' | b'+' | b'.') {
            k += 1;
        }
        let letter = if c.is_ascii() {
            c.to_ascii_uppercase()
        } else {
            0
        };
        Some((letter, &block[start..k]))
    })
}

/// Parses an ASCII integer.
pub(crate) fn int<T: std::str::FromStr>(text: &[u8]) -> Option<T> {
    std::str::from_utf8(text).ok()?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_point_decodes_both_zero_rules() {
        assert!((fixed_point(b"0125", 2, 4, true) - 1.25).abs() < 1e-12);
        assert!((fixed_point(b"-0125", 2, 4, false) + 0.0125).abs() < 1e-12);
        assert!((fixed_point(b"1.5", 2, 4, false) - 1.5).abs() < 1e-12);
        // Absurd digit counts neither panic nor allocate.
        assert!(fixed_point(b"1", 3_000_000_000, 4, true).is_finite());
        assert!(fixed_point(&[b'9'; 400], 2, 4, false).abs() < f64::EPSILON);
    }

    #[test]
    fn merges_repeats() {
        let mut w = Warnings::default();
        w.warn("gerber.gerber.x", "a");
        w.warn("gerber.gerber.x", "a");
        w.warn("gerber.gerber.x", "b");
        let v = w.into_vec();
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].text(), "a (2 times)");
    }

    /// G7-11
    #[test]
    fn distinct_messages_of_one_code_are_capped() {
        let mut w = Warnings::default();
        for k in 0..100 {
            w.warn("gerber.gerber.x", format!("value {k}"));
        }
        w.warn("gerber.gerber.x", "value 7");
        w.warn("gerber.gerber.y", "other");
        let v = w.into_vec();
        assert_eq!(v.len(), MAX_VARIANTS + 1);
        assert_eq!(v[0].text(), "value 0");
        assert_eq!(
            v[MAX_VARIANTS - 1].text(),
            "value 7 (2 times); and 92 more of this kind"
        );
        assert_eq!(v[MAX_VARIANTS].text(), "other");
    }
}
