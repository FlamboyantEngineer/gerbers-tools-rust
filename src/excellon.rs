//! Excellon drill files: tools, holes, slots, repeats and routed paths.
//!
//! [`read`] gives a [`DrillFile`]; [`read_with`] also uses the file name and the function a job
//! file gives it for the plating and the layer pair, or a number format of the caller. A file that
//! does not declare the number format of its integer coordinates is read with the default of the
//! program that wrote it, and [`DrillFile::format_assumed`] says so. Only a set
//! ([`crate::read_set`]) can check that guess, against the artwork.
//!
//! ```
//! use gerber_tools::excellon::{self, ReadOptions};
//!
//! let file = excellon::read_with(
//!     b"M48\nMETRIC,TZ\nT1C1.0\n%\nT1\nX2.0Y3.0\nX5.0Y3.0G85X7.0\nM30\n",
//!     &ReadOptions {
//!         name: "board-NPTH.drl",
//!         ..ReadOptions::default()
//!     },
//! );
//! let slot = &file.holes[1];
//! assert_eq!((slot.start.x, slot.end.x, slot.diameter), (5_000_000, 7_000_000, 1_000_000));
//! assert_eq!(slot.plated, Some(false));
//! ```

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use ecad_model::board::ViaProtection;
use ecad_model::fabrication::{Evidence, HoleFunction};
use ecad_model::geometry::{Coord, NM_PER_MIL, NM_PER_MM, Point};
use ecad_model::layer::Side;

use crate::layers;
use crate::warning::{self, COORD_LIMIT, NM_PER_INCH, Warning, Warnings, to_coord};
#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

/// Most holes and slot segments one drill file may produce. More is reported once and dropped.
pub const MAX_HOLES: usize = 1_000_000;
/// Largest tool diameter that is still a hole (100 mm; drills end near 10 mm). A larger one comes
/// from text or from numbers of another unit, and would cover the board.
pub(crate) const MAX_DIAMETER: Coord = 100_000_000;
/// Largest deviation of the straight slots that stand for a routed arc from the true arc.
pub(crate) const ARC_TOLERANCE: f64 = 10_000.0;

/// A drilled hole or slot.
#[derive(Debug, Clone, PartialEq)]
pub struct Drilled {
    /// Center, or the start of a slot.
    pub start: Point,
    /// End of a slot; equal to `start` for a round hole.
    pub end: Point,
    /// Tool diameter.
    pub diameter: Coord,
    /// Whether the hole wall is plated, when the file says (per tool, else for the file).
    pub plated: Option<bool>,
    /// What closes the hole, for a via whose tool says so (`TA.AperFunction,…,ViaDrill,VII`).
    pub protection: ViaProtection,
    /// The number of the tool (`T3`), one of [`DrillFile::tools`]; 0 when it has none, as in a
    /// Gerber drill file.
    pub tool: u32,
    /// For a piece of a routed path, the number of the path: pieces with the same number are one
    /// cut, from where the tool goes down to where it goes up. `None` for a hole and for a slot
    /// drilled as one (`G85`).
    pub route: Option<u32>,
}

/// A tool of a drill file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Tool {
    /// Its number.
    pub number: u32,
    /// Its diameter; the last one when the file defines the number again.
    pub diameter: Coord,
    /// Whether its holes are plated, when the file says so for the tool or as a whole.
    pub plated: Option<bool>,
}

/// The result of reading one drill file.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DrillFile {
    /// Holes and slots. A routed arc is a chain of straight slots.
    pub holes: Vec<Drilled>,
    /// Whether the whole file is plated, from its `FileFunction` attribute, the job file or
    /// its name.
    pub plated: Option<bool>,
    /// The copper layer pair the holes connect, numbered from 1 at the top, from the
    /// `FileFunction` attribute (`Plated,1,2,…`) or a name ending in `-<from>-<to>`.
    pub layers: Option<(u8, u8)>,
    /// The tools, in the order in which the file names them.
    pub tools: Vec<Tool>,
    /// The format its coordinates without a decimal point were read with; `None` when it has none.
    pub format: Option<Format>,
    /// Whether some of [`DrillFile::format`] is a guess, because the file does not declare it.
    pub format_assumed: bool,
    /// Problems found while reading, one entry per kind.
    pub warnings: Vec<Warning>,
}

/// What a caller knows about a drill file, for [`read_with`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReadOptions<'a> {
    /// File name, which may tell the plating and the layer pair.
    pub name: &'a str,
    /// The `FileFunction` a job file gives it, comma-separated, which counts where the file has
    /// none.
    pub job_function: Option<&'a str>,
    /// The unit and the number format, in place of what the file declares or the reader would
    /// assume. To change a guess, take [`DrillFile::format`] and change what is wrong.
    pub format: Option<Format>,
}

/// Parses an Excellon drill file. Never fails: what cannot be read is left out and named in
/// [`DrillFile::warnings`].
pub fn read(text: &str) -> DrillFile {
    read_within(
        warning::strip_bom_str(text),
        &ReadOptions::default(),
        None,
        MAX_HOLES,
    )
    .file
}

/// Parses an Excellon drill file given as bytes. A UTF-8 byte order mark is skipped and bytes
/// outside ASCII are ignored.
pub fn read_bytes(bytes: &[u8]) -> DrillFile {
    read_with(bytes, &ReadOptions::default())
}

/// Parses an Excellon drill file with what the caller knows about it.
///
/// ```
/// use gerber_tools::excellon::{self, Format, ReadOptions};
///
/// let text = b"M48\nMETRIC,TZ\nT1C0.8\n%\nT1\nX10000Y0\nM30\n";
/// let guess = excellon::read_bytes(text);
/// assert_eq!(guess.holes[0].start.x, 10_000_000);
/// assert!(guess.format_assumed);
///
/// let format = Format { int_digits: 4, dec_digits: 2, ..guess.format.unwrap() };
/// let options = ReadOptions { format: Some(format), ..ReadOptions::default() };
/// assert_eq!(excellon::read_with(text, &options).holes[0].start.x, 100_000_000);
/// ```
pub fn read_with(bytes: &[u8], options: &ReadOptions<'_>) -> DrillFile {
    read_within(&warning::decode(bytes), options, None, MAX_HOLES).file
}

/// What a drill file says of a hole beside its geometry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct HoleFacts {
    pub(crate) function: Option<HoleFunction>,
    /// How [`Drilled::plated`] is known.
    pub(crate) plating: Evidence,
}

/// A drill file as [`read_within`] gives it.
pub(crate) struct ReadDrill {
    pub(crate) file: DrillFile,
    /// The active X2 file function, before any job or filename fallback.
    pub(crate) function: Option<String>,
    /// One for each hole of the file.
    pub(crate) facts: Vec<HoleFacts>,
    /// The number format that a set may try to improve on.
    pub(crate) assumed: Option<Format>,
    /// Whether the layer pair comes from the name of the file only, which a set must confirm: a date
    /// or a revision can look like one.
    pub(crate) pair_from_name: bool,
}

/// The number format of integer coordinates in a drill file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct Format {
    /// Millimetres (else inches).
    pub metric: bool,
    /// Digits before the decimal point.
    pub int_digits: usize,
    /// Digits after the decimal point.
    pub dec_digits: usize,
    /// Leading zeros are written and trailing ones omitted.
    pub leading_kept: bool,
}

impl std::fmt::Display for Format {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} {}:{} with {} zeros omitted",
            if self.metric { "METRIC" } else { "INCH" },
            self.int_digits,
            self.dec_digits,
            if self.leading_kept {
                "trailing"
            } else {
                "leading"
            },
        )
    }
}

/// [`read_with`] for a file of a set. When the file does not declare the digits of its integer
/// coordinates, `forced` (if any) is used in place of the assumed default, in the file's unit and
/// without the `undeclared-format` note. The format in the result is the one assumed or forced,
/// `None` when the caller or the file gives the digits (or writes no integer coordinates). At most
/// `max_holes` holes are read: a set gives what its other files have left.
pub(crate) fn read_within(
    text: &str,
    options: &ReadOptions<'_>,
    forced: Option<Format>,
    max_holes: usize,
) -> ReadDrill {
    let mut r = Reader::new(text);
    if let Some(given) = options.format {
        r.metric = given.metric;
        r.int_digits = given.int_digits.min(9);
        r.dec_digits = given.dec_digits.min(9);
        r.leading_kept = given.leading_kept;
        (r.digits_declared, r.zeros_declared) = (true, true);
        r.given = true;
    }
    r.forced = forced;
    r.max_holes = max_holes.min(MAX_HOLES);
    let mut at = 0;
    let ended = lines(text).any(|raw| {
        r.warnings.at = Some(at);
        // One byte ended the line; a CR LF leaves an empty line between its two.
        at += raw.len() + 1;
        !r.line(raw.trim())
    });
    r.warnings.at = None;
    if !ended && r.has_blocks {
        r.warnings.warn(
            "gerber.drill.no-end",
            "the file ends without M30; its end may be missing",
        );
    }
    r.finish(options, text)
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Generator {
    Unknown,
    Allegro,
    Eagle,
}

#[derive(Debug, Clone, Copy)]
enum Motion {
    Drill,
    Rapid,
    Linear,
    Arc { ccw: bool },
}

struct Reader {
    out: DrillFile,
    warnings: Warnings,
    metric: bool,
    int_digits: usize,
    dec_digits: usize,
    digits_declared: bool,
    /// Leading zeros are written (trailing ones may be omitted): `LZ`.
    leading_kept: bool,
    zeros_declared: bool,
    /// From a scan of the coordinates: some number is written with a leading zero.
    leading_zero_seen: bool,
    generator: Generator,
    in_header: bool,
    tools: HashMap<u32, Coord>,
    tool_plated: HashMap<u32, bool>,
    /// Plating from comments that name a tool (Allegro `;T03 … PLATED`).
    comment_plated: HashMap<u32, bool>,
    /// Diameters from such comments, for tools without a definition.
    comment_sizes: HashMap<u32, Coord>,
    tool: u32,
    /// Sticky plating for the tools defined next (`;TYPE=…`, `TA.AperFunction`).
    current_type: Option<bool>,
    /// Sticky via protection for the tools defined next (`TA.AperFunction`).
    current_protection: ViaProtection,
    tool_protection: HashMap<u32, ViaProtection>,
    /// The use of the tools defined next (`TA.AperFunction`), of each tool and of each hole.
    current_function: Option<HoleFunction>,
    tool_functions: HashMap<u32, HoleFunction>,
    functions: Vec<Option<HoleFunction>>,
    file_function: Option<String>,
    pos: Point,
    incremental: bool,
    motion: Motion,
    /// Format to use when the file declares none.
    forced: Option<Format>,
    /// The format used because the file declares none.
    assumed: Option<Format>,
    /// `G93` zero set: added to absolute coordinates.
    zero: Point,
    /// The holes of the pattern opened by `M25`: where it starts and, once `M01` closes it,
    /// where it ends.
    pattern: Option<(usize, Option<usize>)>,
    /// Where `M02X#Y#` placed the last copy of the pattern, from the original.
    pattern_offset: Point,
    /// The tool went down (`M15`) at `pos` and has not cut since.
    plunged: bool,
    /// Whether the file has any block besides comments.
    has_blocks: bool,
    /// Most holes to read, up to [`MAX_HOLES`].
    max_holes: usize,
    /// Whether the caller gave the format: what the file says about it does not count.
    given: bool,
    /// Whether the digits or the zeros in use are a guess.
    guessed: bool,
    /// Whether some coordinate has no decimal point.
    has_integers: bool,
    /// The tools in the order they are named.
    tool_order: Vec<u32>,
    /// The routed paths so far, and whether the last goes on.
    routes: u32,
    routing: bool,
}

/// The lines of a program, ended by LF, CR or both. Between CR and LF lies an empty line.
pub(crate) fn lines(text: &str) -> impl Iterator<Item = &str> {
    text.split(['\n', '\r'])
}

/// A line without its comment and its `N` number.
fn active(raw: &str) -> &str {
    let data = raw.split(';').next().unwrap_or("").trim();
    if let Some(rest) = data.strip_prefix(['N', 'n'])
        && rest.as_bytes().first().is_some_and(u8::is_ascii_digit)
    {
        rest.trim_start_matches(|c: char| c.is_ascii_digit())
            .trim_start()
    } else {
        data
    }
}

/// Normalise an NC block for both format detection and execution. Most
/// programs already have compact uppercase records, so borrow those lines.
pub(crate) fn block(raw: &str) -> Cow<'_, str> {
    let data = active(raw);
    if data
        .bytes()
        .any(|c| c.is_ascii_lowercase() || c.is_ascii_whitespace())
    {
        let mut compact = data.to_ascii_uppercase();
        compact.retain(|c| !c.is_ascii_whitespace());
        Cow::Owned(compact)
    } else {
        Cow::Borrowed(data)
    }
}

/// An end block may carry park coordinates. They are not drill hits,
/// and neither they nor trailing programs should influence zero suppression.
fn end_program(cmd: &str) -> bool {
    cmd.strip_prefix("M30")
        .or_else(|| cmd.strip_prefix("M00"))
        .is_some_and(|rest| rest.is_empty() || rest.starts_with(['X', 'Y', '*']))
}

fn attribute(comment: &str) -> Option<&str> {
    comment
        .strip_prefix("#@!")?
        .split('*')
        .next()
        .map(str::trim)
}

fn function_value(attribute: &str) -> Option<String> {
    let value = attribute.strip_prefix("TF.FileFunction,")?;
    Some(crate::gerber::x2_unescape(value.trim()))
}

/// Read the active file function without interpreting any drill moves.
pub(crate) fn file_function(text: &str) -> Option<String> {
    if !text.contains("TF.FileFunction,") {
        return None;
    }
    lines(text)
        .take_while(|raw| !end_program(&block(raw)))
        .filter_map(|raw| attribute(raw.trim_start().strip_prefix(';')?.trim_start()))
        .filter_map(function_value)
        .last()
}

/// Whether text without an `M48` header is a drill program all the same: it declares a unit or
/// a tool in its first 4096 bytes, or it is a program of drill blocks from the start. A line of
/// a parts list or of prose is neither.
pub(crate) fn is_program(text: &str) -> bool {
    let head = &text[..text.floor_char_boundary(4096)];
    let mut unit = false;
    let mut code = false;
    for line in lines(head).map(active) {
        if is_tool_definition(line) {
            return true;
        }
        let is_unit = is_unit_line(line);
        unit |= is_unit;
        code |= !is_unit && (line == "%" || program_words(line).is_some());
        if unit && code {
            return true;
        }
    }
    is_headerless(text)
}

/// `METRIC` or `INCH`, alone or with zeros and digit patterns after a comma.
fn is_unit_line(line: &str) -> bool {
    let line = block(line);
    line.strip_prefix("METRIC")
        .or_else(|| line.strip_prefix("INCH"))
        .is_some_and(|rest| {
            let mut fields = rest.split(',');
            fields.next() == Some("")
                && fields.all(|f| {
                    matches!(f, "LZ" | "TZ") || f.bytes().all(|c| c == b'.' || c.is_ascii_digit())
                })
        })
}

/// Calls `each` for every word of a block as written: a letter and its number, which spaces may
/// separate. False when the text holds anything else, such as a longer word or a loose number.
fn each_word(line: &str, mut each: impl FnMut(u8, &str)) -> bool {
    let mut rest = line.trim_start();
    while let Some(&c) = rest.as_bytes().first() {
        if !c.is_ascii_alphabetic() {
            return false;
        }
        rest = rest[1..].trim_start();
        let end = rest
            .bytes()
            .take_while(|c| matches!(c, b'0'..=b'9' | b'.' | b',' | b'+' | b'-'))
            .count();
        let (number, tail) = rest.split_at(end);
        let digits = number.strip_prefix(['+', '-']).unwrap_or(number);
        if !digits.ends_with(|c: char| c.is_ascii_digit() || c == '.')
            || !digits.contains(|c: char| c.is_ascii_digit())
            || digits.contains(['+', '-'])
        {
            return false;
        }
        each(c.to_ascii_uppercase(), number);
        rest = tail.trim_start();
    }
    true
}

/// `T<n>` with a diameter (`C`) among its words.
fn is_tool_definition(line: &str) -> bool {
    let mut first = None;
    let mut diameter = false;
    each_word(line, |c, number| {
        first.get_or_insert(c == b'T' && number.bytes().all(|b| b.is_ascii_digit()));
        diameter |= c == b'C';
    }) && first == Some(true)
        && diameter
}

/// What a block of a program without a header does.
#[derive(Clone, Copy, PartialEq)]
enum Block {
    Tool,
    Unit,
    Hit,
    Other,
}

/// Reads a line as a block of the codes a drill program uses in its body; `None` when it is
/// something else, such as a milling program (`G21`, `Z` moves).
fn program_words(line: &str) -> Option<Block> {
    let mut known = true;
    let mut seen = Vec::new();
    let words = each_word(line, |c, number| {
        let code = number.parse::<u16>().ok();
        known &= match c {
            b'G' => matches!(code, Some(0..=5 | 32..=42 | 81..=87 | 90..=93)),
            b'M' | b'T' => code.is_some(),
            b'C' => seen.first() == Some(&b'T'),
            b'X' | b'Y' | b'I' | b'J' | b'A' | b'R' | b'F' | b'S' => true,
            _ => false,
        };
        if seen.is_empty() && c == b'M' && matches!(code, Some(71 | 72)) {
            seen.push(b'U');
        }
        seen.push(c);
    });
    if !words || !known || seen.is_empty() {
        return None;
    }
    Some(if seen[0] == b'T' {
        Block::Tool
    } else if seen[0] == b'U' {
        Block::Unit
    } else if seen.contains(&b'X') && seen.contains(&b'Y') {
        Block::Hit
    } else {
        Block::Other
    })
}

/// A program that starts without a header: nothing but drill blocks up to the first with X and
/// Y after a tool selection or a unit.
fn is_headerless(text: &str) -> bool {
    let mut set_up = false;
    for line in lines(text).map(active) {
        if line.is_empty() || line == "%" {
            continue;
        }
        match program_words(line) {
            Some(Block::Tool | Block::Unit) => set_up = true,
            Some(Block::Hit) if set_up => return true,
            Some(_) => {}
            None => return false,
        }
    }
    false
}

impl Reader {
    fn new(text: &str) -> Self {
        // Whether numbers are written with leading zeros: the only reliable hint when a file
        // does not declare its zero suppression.
        let leading_zero_seen = lines(text)
            .map(block)
            .take_while(|l| !end_program(l))
            // Of the M blocks only a pattern repeat has a step. Operator text can look like X/Y.
            .filter(|l| !l.starts_with('M') || l.starts_with("M02"))
            .any(|l| {
                warning::words(l.as_bytes())
                    .take_while(|&(c, n)| {
                        c != b'G' || !matches!(warning::int::<u8>(n), Some(4 | 92))
                    })
                    .any(|(c, n)| {
                        let digits = n
                            .strip_prefix(b"-")
                            .or_else(|| n.strip_prefix(b"+"))
                            .unwrap_or(n);
                        matches!(c, b'X' | b'Y')
                            && digits.len() > 1
                            && digits[0] == b'0'
                            && digits.iter().all(u8::is_ascii_digit)
                    })
            });
        Self {
            out: DrillFile::default(),
            warnings: Warnings::default(),
            metric: false,
            int_digits: 2,
            dec_digits: 4,
            digits_declared: false,
            leading_kept: false,
            zeros_declared: false,
            leading_zero_seen,
            generator: Generator::Unknown,
            in_header: false,
            tools: HashMap::new(),
            tool_plated: HashMap::new(),
            comment_plated: HashMap::new(),
            comment_sizes: HashMap::new(),
            tool: 0,
            current_type: None,
            current_protection: ViaProtection::default(),
            tool_protection: HashMap::new(),
            current_function: None,
            tool_functions: HashMap::new(),
            functions: Vec::new(),
            file_function: None,
            pos: Point::ZERO,
            incremental: false,
            motion: Motion::Drill,
            forced: None,
            assumed: None,
            zero: Point::ZERO,
            pattern: None,
            pattern_offset: Point::ZERO,
            plunged: false,
            has_blocks: false,
            max_holes: MAX_HOLES,
            given: false,
            guessed: false,
            has_integers: false,
            tool_order: Vec::new(),
            routes: 0,
            routing: false,
        }
    }

    fn set_units(&mut self, metric: bool) {
        if self.given {
            return;
        }
        self.metric = metric;
        if !self.digits_declared {
            (self.int_digits, self.dec_digits) = if metric { (3, 3) } else { (2, 4) };
        }
    }

    /// Handles one line; false at the end of the program.
    fn line(&mut self, line: &str) -> bool {
        if line.is_empty() {
            return true;
        }
        if let Some(comment) = line.strip_prefix(';') {
            self.comment(comment.trim());
            return true;
        }
        let data = block(line);
        let upper = data.as_ref();
        self.has_blocks |= !upper.is_empty();
        if end_program(upper) {
            return false;
        }
        if upper.starts_with("METRIC") || upper.starts_with("INCH") {
            self.unit_line(upper);
            return true;
        }
        match upper {
            "M48" => self.in_header = true,
            "%" | "M95" => self.in_header = false,
            "M71" => self.set_units(true),
            "M72" => self.set_units(false),
            "M15" => {
                self.plunged = !matches!(self.motion, Motion::Drill);
                self.routing = false;
            }
            // Tool up ends the routed path, so later bare coordinates are drill hits again. A
            // tool that went down and up without a cut left a round hole.
            "M16" | "M17" => {
                self.set_motion(Motion::Drill);
                if std::mem::take(&mut self.plunged) {
                    self.push(self.pos, self.pos, None);
                }
            }
            "M25" => {
                self.pattern = Some((self.out.holes.len(), None));
                self.pattern_offset = Point::ZERO;
            }
            "M01" => {
                if let Some((start, None)) = self.pattern {
                    self.pattern = Some((start, Some(self.out.holes.len())));
                }
            }
            "M08" => self.pattern = None,
            _ if upper.starts_with("ICI") => {
                self.incremental = upper.contains("ON");
            }
            _ if upper.starts_with('T') => self.tool_line(&upper[1..]),
            _ if upper.starts_with('R') => self.repeat(&upper[1..]),
            _ if upper.starts_with("M02") => self.repeat_pattern(&upper[3..], 1),
            _ if upper.starts_with("G93") => {
                // Zero set: later absolute coordinates are relative to this point.
                if let Some(zero) = self.step(&upper[3..]) {
                    self.zero = zero;
                }
            }
            _ if upper.starts_with(['X', 'Y', 'G'])
                || matches!(self.motion, Motion::Arc { .. }) && upper.starts_with(['I', 'J']) =>
            {
                self.coordinates(upper);
            }
            // Operator messages (`M45`, `M47`) and canned text (`M97`, `M98`) carry text, not
            // geometry.
            _ if !self.in_header
                && !["M4", "M97", "M98"].iter().any(|m| upper.starts_with(m))
                && upper.contains(['X', 'Y']) =>
            {
                self.unsupported();
            }
            _ => {}
        }
        true
    }

    /// One counted warning per kind of dropped program line that carries coordinates.
    fn unsupported(&mut self) {
        self.warnings.warn(
            "gerber.drill.unsupported",
            "program lines with coordinates in unsupported codes are not drawn",
        );
    }

    /// Whether every coordinate in `s` is a number. If not, its block is skipped and counted.
    fn numbers_are_valid(&mut self, s: &str) -> bool {
        let valid = warning::words(s.as_bytes()).all(|(c, n)| match c {
            // A decimal comma would cut the number in two.
            b',' => false,
            b'X' | b'Y' | b'I' | b'J' | b'A' => {
                let n = n.strip_prefix(b"-").or(n.strip_prefix(b"+")).unwrap_or(n);
                n.iter().any(u8::is_ascii_digit)
                    && !n.contains(&b'-')
                    && !n.contains(&b'+')
                    && n.split(|&c| c == b'.').count() < 3
            }
            _ => true,
        });
        if !valid {
            self.warnings.warn(
                "gerber.drill.bad-number",
                "program lines with a coordinate that is no number are skipped",
            );
        }
        valid
    }

    /// The X and Y words of `s` as a step, whatever the distance mode; `None` when they are no
    /// numbers.
    fn step(&mut self, s: &str) -> Option<Point> {
        if !self.numbers_are_valid(s) {
            return None;
        }
        let incremental = std::mem::replace(&mut self.incremental, true);
        let step = self.read_xy(s, Point::ZERO);
        self.incremental = incremental;
        Some(step)
    }

    /// `M02X#Y#`, or `R<n>M02X#Y#`: the pattern between `M25` and `M01` repeated `n` times, each
    /// offset from the last copy. Mirrored or swapped repeats (`M70`, `M80`, `M90`) are not
    /// drawn, but the next copy counts from them.
    fn repeat_pattern(&mut self, rest: &str, n: usize) {
        // Without a step a copy would lie on the last one.
        if !rest.contains(['X', 'Y']) {
            if rest.contains('M') {
                self.unsupported();
            }
            return;
        }
        let Some((start, Some(end))) = self.pattern else {
            self.unsupported();
            return;
        };
        let Some(step) = self.step(rest) else {
            return;
        };
        let mirrored = rest.contains('M');
        if mirrored {
            self.unsupported();
        }
        if mirrored || start == end {
            self.pattern_offset = shift(self.pattern_offset, step, n);
            return;
        }
        // Each copy of a routed path is a path of its own.
        let copied = self.out.holes[start..end].iter().filter_map(|h| h.route);
        let (first, last) = copied.fold((u32::MAX, 0), |(a, b), r| (a.min(r), b.max(r)));
        for _ in 0..n {
            self.pattern_offset = shift(self.pattern_offset, step, 1);
            let moved = (self.routes + 1).saturating_sub(first);
            if first <= last {
                self.routes = last + moved;
            }
            for k in start..end {
                if self.at_limit() {
                    return;
                }
                let h = &self.out.holes[k];
                let copy = Drilled {
                    start: shift(h.start, self.pattern_offset, 1),
                    end: shift(h.end, self.pattern_offset, 1),
                    route: h.route.map(|r| r + moved),
                    ..h.clone()
                };
                self.out.holes.push(copy);
                let function = self.functions.get(k).copied().flatten();
                self.functions.push(function);
            }
        }
    }

    fn comment(&mut self, comment: &str) {
        if let Some(a) = attribute(comment) {
            if let Some(f) = function_value(a) {
                self.file_function = Some(f);
            } else if let Some((name, value)) = a.split_once(',')
                && name.eq_ignore_ascii_case("TA.AperFunction")
            {
                // Uppercasing first would turn short Unicode escapes into long ones.
                let f = crate::gerber::x2_unescape(value);
                self.current_type = layers::plating_from_function(&f);
                self.current_function = layers::hole_from_function(&f);
                // A one-sided type does not name its side, which is then taken to be the top.
                self.current_protection = layers::via_type_from_function(&f)
                    .map(|kind| ViaProtection::from_ipc4761(kind, Side::Top))
                    .unwrap_or_default();
            } else if a.eq_ignore_ascii_case("TD") || a.eq_ignore_ascii_case("TD.AperFunction") {
                self.current_type = None;
                self.current_function = None;
                self.current_protection = ViaProtection::default();
            }
            return;
        }
        let c = comment.to_ascii_uppercase();
        if c.contains("TYPE=NON_PLATED") || c.contains("TYPE=NPTH") {
            self.current_type = Some(false);
        } else if c.contains("TYPE=PLATED") || c.contains("TYPE=PTH") {
            self.current_type = Some(true);
        } else if let Some(f) = c.strip_prefix("FILE_FORMAT=")
            && let Some((a, b)) = f.split_once(':')
        {
            self.declare_digits(a, b);
        } else if let Some(f) = c.strip_prefix("FORMAT={") {
            // KiCad: FORMAT={3:3/ absolute / metric / suppress trailing zeros}
            let mut parts = f.trim_end_matches('}').split('/').map(str::trim);
            if let Some((a, b)) = parts.next().and_then(|d| d.split_once(':')) {
                self.declare_digits(a, b);
            }
            for p in parts {
                match p {
                    "SUPPRESS LEADING ZEROS" => self.declare_zeros(false),
                    "SUPPRESS TRAILING ZEROS" | "KEEP ZEROS" => self.declare_zeros(true),
                    _ => {}
                }
            }
        } else if let Some(rest) = c.strip_prefix('T')
            && let digits = rest.bytes().take_while(u8::is_ascii_digit).count()
            && digits > 0
            && rest[digits..].starts_with(' ')
        {
            // Allegro: ;T03 Holesize 1. = 0.203200 … PLATED MM Quantity = 224
            let n: u32 = rest[..digits].parse().unwrap_or(0);
            self.tool_order.push(n);
            let words: Vec<&str> = rest[digits..].split_whitespace().collect();
            if words.contains(&"NON_PLATED") || words.contains(&"NONPLATED") {
                self.comment_plated.insert(n, false);
            } else if words.contains(&"PLATED") {
                self.comment_plated.insert(n, true);
            }
            // The diameter, for programs that define no tools.
            let size = words
                .iter()
                .position(|w| *w == "=")
                .and_then(|k| warning::finite(words.get(k + 1)?));
            let unit = words.iter().find_map(|w| match *w {
                "MM" => Some(NM_PER_MM),
                "MIL" | "MILS" => Some(NM_PER_MIL),
                "INCH" | "INCHES" => Some(NM_PER_INCH),
                _ => None,
            });
            if let (Some(size), Some(unit)) = (size, unit) {
                self.comment_sizes.insert(n, to_coord(size * unit));
            }
        } else if ["LEADER:", "HEADER:", "CODE  :", "FILE  :", "DESIGN:"]
            .iter()
            .any(|k| c.starts_with(k))
        {
            self.generator = Generator::Allegro;
        } else if c.contains("EAGLE") {
            self.generator = Generator::Eagle;
        }
    }

    fn declare_digits(&mut self, a: &str, b: &str) {
        if self.given {
            return;
        }
        if let (Ok(a), Ok(b)) = (a.trim().parse::<usize>(), b.trim().parse::<usize>()) {
            self.int_digits = a.min(9);
            self.dec_digits = b.min(9);
            self.digits_declared = true;
        }
    }

    fn declare_zeros(&mut self, leading_kept: bool) {
        if self.given {
            return;
        }
        self.leading_kept = leading_kept;
        self.zeros_declared = true;
    }

    fn unit_line(&mut self, upper: &str) {
        self.set_units(upper.starts_with("METRIC"));
        for field in upper.split(',').skip(1).map(str::trim) {
            match field {
                "LZ" => self.declare_zeros(true),
                "TZ" => self.declare_zeros(false),
                // An explicit `000.000` pattern.
                _ => {
                    if let Some((a, b)) = field.split_once('.')
                        && a.bytes().chain(b.bytes()).all(|c| c == b'0')
                        && !self.given
                    {
                        self.int_digits = a.len().min(9);
                        self.dec_digits = b.len().min(9);
                        self.digits_declared = true;
                    }
                }
            }
        }
    }

    fn to_nm(&self) -> f64 {
        if self.metric { NM_PER_MM } else { NM_PER_INCH }
    }

    /// Decodes one coordinate value.
    fn number(&mut self, text: &[u8]) -> Coord {
        if !text.contains(&b'.') {
            self.guessed |= !self.zeros_declared || !self.digits_declared;
            if !self.zeros_declared {
                self.assume_format();
            } else if !self.digits_declared && text.iter().any(|c| matches!(c, b'1'..=b'9')) {
                self.assume_digits();
            }
            self.has_integers = true;
        }
        let v = warning::fixed_point(text, self.int_digits, self.dec_digits, self.leading_kept)
            * self.to_nm();
        if v.abs() > COORD_LIMIT as f64 {
            self.warnings.warn(
                "gerber.drill.coordinate-range",
                "coordinates beyond 100 m are clamped",
            );
        }
        to_coord(v)
    }

    /// Picks the format for integer coordinates when the file does not declare its zero
    /// suppression: the generator's documented default digits, and leading zeros kept when
    /// any number is written with one (otherwise leading zeros omitted).
    fn assume_format(&mut self) {
        // Only a file that declares neither its digits nor its zeros has a format to guess
        // as a whole (and to retry with another one).
        let undeclared = !self.digits_declared;
        if let Some(f) = self.forced.filter(|_| undeclared) {
            (self.int_digits, self.dec_digits) = (f.int_digits, f.dec_digits);
            self.leading_kept = f.leading_kept;
            self.zeros_declared = true;
            self.digits_declared = true;
            self.assumed = Some(Format {
                metric: self.metric,
                ..f
            });
            return;
        }
        let generator = match self.generator {
            Generator::Allegro => {
                if !self.digits_declared {
                    (self.int_digits, self.dec_digits) = if self.metric { (4, 4) } else { (2, 5) };
                }
                "Allegro default"
            }
            Generator::Eagle => "Eagle default",
            Generator::Unknown => "Excellon default",
        };
        self.leading_kept = self.leading_zero_seen;
        self.zeros_declared = true;
        self.digits_declared = true;
        self.assumed = undeclared.then_some(Format {
            metric: self.metric,
            int_digits: self.int_digits,
            dec_digits: self.dec_digits,
            leading_kept: self.leading_kept,
        });
        self.warnings.info(
            "gerber.drill.undeclared-format",
            format!(
                "coordinate format not declared; read as {} {}:{} with {} zeros omitted ({generator}{})",
                if self.metric { "METRIC" } else { "INCH" },
                self.int_digits,
                self.dec_digits,
                if self.leading_kept { "trailing" } else { "leading" },
                if self.leading_zero_seen {
                    ", numbers are written with leading zeros"
                } else {
                    ""
                },
            ),
        );
    }

    /// Takes the usual digits for integers of a file that declares its zeros but not its digits.
    /// That is common and usually right, so it is not reported; a set checks it against the
    /// artwork.
    fn assume_digits(&mut self) {
        if let Some(f) = self.forced {
            (self.int_digits, self.dec_digits) = (f.int_digits, f.dec_digits);
            self.digits_declared = true;
        }
        self.assumed = Some(Format {
            metric: self.metric,
            int_digits: self.int_digits,
            dec_digits: self.dec_digits,
            leading_kept: self.leading_kept,
        });
    }

    fn tool_line(&mut self, rest: &str) {
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        let n: u32 = rest[..digits].parse().unwrap_or(0);
        let after = &rest[digits..];
        if let Some(ci) = after.find('C') {
            // 0 when it cannot be read; reported at the first hole. A comma is a decimal point.
            let value = &after[ci + 1..];
            let end = value
                .find(|c: char| !c.is_ascii_digit() && !matches!(c, '.' | ','))
                .unwrap_or(value.len());
            let value = value[..end].trim_end_matches(',').replace(',', ".");
            let dia = warning::finite(&value).map_or(0, |v| to_coord(v * self.to_nm()));
            self.tools.insert(n, dia);
            self.tool_order.push(n);
            self.tool_protection.insert(n, self.current_protection);
            match self.current_function {
                Some(function) => self.tool_functions.insert(n, function),
                None => self.tool_functions.remove(&n),
            };
            if let Some(t) = self.current_type {
                self.tool_plated.insert(n, t);
            } else {
                // A redefined tool does not inherit a cleared aperture attribute.
                self.tool_plated.remove(&n);
            }
            // Outside the header a definition also selects the tool.
            if !self.in_header {
                self.tool = n;
                self.routing = false;
            }
        } else {
            // A header holds no bare tool selection: one ends a header not closed by `%`.
            self.in_header = false;
            self.select(&rest[..digits]);
        }
        // Coordinates in the same block are drilled with the tool.
        if after.contains(['X', 'Y'])
            && let Some(k) = after.find(['X', 'Y', 'G'])
        {
            if after.contains('C') {
                self.tool = n;
            }
            self.coordinates(&after[k..]);
        }
    }

    /// Selects the tool with these digits. Four digits may be a tool and its compensation index
    /// (`T0302`): then the first two count, unless the whole number is a tool.
    fn select(&mut self, digits: &str) {
        self.routing = false;
        let n: u32 = digits.parse().unwrap_or(0);
        let known = |n| self.tools.contains_key(&n) || self.comment_sizes.contains_key(&n);
        self.tool = if digits.len() == 4 && !known(n) && known(n / 100) {
            n / 100
        } else {
            n
        };
    }

    /// The diameter of the selected tool, from its definition or else a comment.
    fn diameter(&self) -> Option<Coord> {
        self.tools
            .get(&self.tool)
            .or_else(|| self.comment_sizes.get(&self.tool))
            .copied()
    }

    /// The diameter for `count` holes, or `None` when they are dropped; reports what is wrong
    /// with it.
    fn checked_diameter(&mut self, count: usize) -> Option<Coord> {
        let Some(d) = self.diameter() else {
            self.undefined_tool(count);
            return None;
        };
        if d > MAX_DIAMETER {
            self.warnings.warn_repeated(
                "gerber.drill.tool-diameter",
                format!(
                    "holes of tool T{}, which is wider than {} mm, are dropped",
                    self.tool,
                    MAX_DIAMETER / 1_000_000
                ),
                count,
            );
            return None;
        }
        if d <= 0 {
            self.warnings.warn_repeated(
                "gerber.drill.tool-diameter",
                format!("tool T{} has no diameter above 0", self.tool),
                count,
            );
        }
        Some(d)
    }

    /// Reads the X and Y words of `s` into a position, starting from `from`. In incremental
    /// mode the values are steps.
    fn read_xy(&mut self, s: &str, from: Point) -> Point {
        let mut p = from;
        for (c, v) in warning::words(s.as_bytes()) {
            if !matches!(c, b'X' | b'Y') {
                continue;
            }
            let v = self.number(v);
            let axis = if c == b'X' { &mut p.x } else { &mut p.y };
            let base = if c == b'X' { from.x } else { from.y };
            let zero = if c == b'X' { self.zero.x } else { self.zero.y };
            *axis =
                if self.incremental { base + v } else { v + zero }.clamp(-COORD_LIMIT, COORD_LIMIT);
        }
        p
    }

    /// The value of the first word with `letter` in `s`.
    fn value(&mut self, s: &str, letter: u8) -> Option<Coord> {
        let (_, v) = warning::words(s.as_bytes()).find(|(c, _)| *c == letter)?;
        Some(self.number(v))
    }

    fn undefined_tool(&mut self, count: usize) {
        self.warnings.warn_repeated(
            "gerber.drill.undefined-tool",
            format!(
                "holes drilled with undefined tool T{} are dropped",
                self.tool
            ),
            count,
        );
    }

    /// Stop expansion as soon as the output is full, including within an arc.
    fn at_limit(&mut self) -> bool {
        if self.out.holes.len() >= self.max_holes {
            let message = if self.max_holes < MAX_HOLES {
                "the drill files of the set have too many holes together; the rest is dropped"
                    .to_owned()
            } else {
                format!("more than {MAX_HOLES} holes; the rest is dropped")
            };
            self.warnings.warn("gerber.drill.limit", message);
            return true;
        }
        false
    }

    /// Adds a piece of the routed path, a new one when the last has ended.
    fn cut(&mut self, start: Point, end: Point) {
        if !std::mem::replace(&mut self.routing, true) {
            self.routes += 1;
        }
        self.push(start, end, Some(self.routes));
    }

    /// Whether the holes of a tool are plated, when the file says so for the tool.
    fn plating(&self, tool: u32) -> Option<bool> {
        let of = |map: &HashMap<u32, bool>| map.get(&tool).copied();
        of(&self.tool_plated).or_else(|| of(&self.comment_plated))
    }

    fn push(&mut self, start: Point, end: Point, route: Option<u32>) {
        let Some(diameter) = self.checked_diameter(1) else {
            return;
        };
        if self.at_limit() {
            return;
        }
        self.functions
            .push(self.tool_functions.get(&self.tool).copied());
        self.out.holes.push(Drilled {
            start,
            end,
            diameter,
            plated: self.plating(self.tool),
            tool: self.tool,
            route,
            protection: self
                .tool_protection
                .get(&self.tool)
                .copied()
                .unwrap_or_default(),
        });
    }

    /// `R<n>X<dx>Y<dy>`: the last hole repeated `n` more times, each step relative. `R<n>M02`
    /// repeats the pattern.
    fn repeat(&mut self, rest: &str) {
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        let n: usize = rest[..digits].parse().unwrap_or(0);
        let rest = &rest[digits..];
        if let Some(step) = rest.strip_prefix("M02") {
            self.repeat_pattern(step, n);
            return;
        }
        if !rest.is_empty() && !rest.starts_with(['X', 'Y']) {
            self.unsupported();
            return;
        }
        let Some(step) = self.step(rest) else {
            return;
        };
        // A tool that is not usable emits no holes, so the output limit cannot stop this run.
        // Advance each axis in one step, preserving the position for the next command.
        if self.diameter().is_none_or(|d| d > MAX_DIAMETER) {
            self.pos = shift(self.pos, step, n);
            self.checked_diameter(n);
            return;
        }
        for _ in 0..n {
            if self.at_limit() {
                return;
            }
            self.pos = shift(self.pos, step, 1);
            self.push(self.pos, self.pos, None);
        }
    }

    fn set_motion(&mut self, motion: Motion) {
        // A standalone mode can end a cut without moving the tool.
        if matches!(motion, Motion::Rapid | Motion::Drill) {
            self.routing = false;
        }
        self.motion = motion;
    }

    fn coordinates(&mut self, upper: &str) {
        // Distance and motion modes may share a block (G91G01X...).
        // Parse complete numeric codes so G1 is a line but G10 is not.
        let mut cmd = upper;
        let mut supported = true;
        while let Some(rest) = cmd.strip_prefix('G') {
            let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
            match rest[..digits].parse::<u8>() {
                Ok(0) => self.set_motion(Motion::Rapid),
                Ok(1) => self.set_motion(Motion::Linear),
                Ok(n @ (2 | 3)) => self.set_motion(Motion::Arc { ccw: n == 3 }),
                Ok(5) => self.set_motion(Motion::Drill),
                // Without cutter compensation the tool runs on the path as written.
                Ok(40) => {}
                Ok(n @ (90 | 91)) => self.incremental = n == 91,
                Ok(85) => break,
                // The X of a dwell is a time, and a preset moves nothing.
                Ok(4 | 92) => {
                    if upper.contains(['X', 'Y']) {
                        self.unsupported();
                    }
                    return;
                }
                _ => supported = false,
            }
            cmd = &rest[digits..];
        }
        // A mode may also follow the coordinates.
        while let Some((head, mode)) = cmd.rsplit_once('G').filter(|(h, _)| !h.is_empty()) {
            match mode {
                "5" | "05" => self.set_motion(Motion::Drill),
                "90" | "91" => self.incremental = mode == "91",
                _ => break,
            }
            cmd = head;
        }
        // So may a tool, for the holes after this one.
        let (cmd, next_tool) = match cmd.split_once('T') {
            Some((head, tool)) if head.contains(['X', 'Y']) => (head, Some(tool)),
            _ => (cmd, None),
        };
        self.hit(cmd, supported);
        if let Some(tool) = next_tool {
            let digits = tool.bytes().take_while(u8::is_ascii_digit).count();
            self.warnings.warn(
                "gerber.drill.unsupported",
                "a tool written after coordinates is selected for the next hole",
            );
            self.select(&tool[..digits]);
            if tool.contains(['X', 'Y']) {
                self.unsupported();
            }
        }
    }

    /// Drills, moves or cuts to the coordinates of a block without its modes. A block that is
    /// not `supported` only moves to its first position.
    fn hit(&mut self, cmd: &str, supported: bool) {
        // A header holds no coordinates: they end a header not closed by `%`.
        if cmd.contains(['X', 'Y']) {
            self.in_header = false;
        }
        if !self.numbers_are_valid(cmd) {
            return;
        }
        // The only code between two positions that is read is the slot, `G85`.
        let (head, slot) = match cmd.split_once('G') {
            None => (cmd, None),
            Some((a, code)) => {
                let end = code
                    .strip_prefix("85")
                    .filter(|b| !b.contains('G') && !b.starts_with(|c: char| c.is_ascii_digit()));
                (a, Some(end))
            }
        };
        if !supported || slot == Some(None) {
            if cmd.contains(['X', 'Y']) {
                self.unsupported();
                self.pos = self.read_xy(head, self.pos);
                self.plunged = false;
            }
            return;
        }
        if let Some(Some(end)) = slot {
            let start = self.read_xy(head, self.pos);
            let end = self.read_xy(end, start);
            self.pos = end;
            self.plunged = false;
            self.routing = false;
            self.push(start, end, None);
            return;
        }
        // A standalone mode selection has no movement. An arc with only
        // centre offsets, however, returns to its start after a full circle.
        if !(cmd.contains(['X', 'Y'])
            || matches!(self.motion, Motion::Arc { .. }) && cmd.contains(['I', 'J']))
        {
            return;
        }
        let from = self.pos;
        let to = self.read_xy(cmd, from);
        self.pos = to;
        self.plunged = false;
        match self.motion {
            Motion::Drill => self.push(to, to, None),
            Motion::Rapid => {}
            Motion::Linear => self.cut(from, to),
            Motion::Arc { ccw } => self.arc(cmd, from, to, ccw),
        }
    }

    /// A routed arc, as a chain of straight slots no further than [`ARC_TOLERANCE`] from it.
    fn arc(&mut self, cmd: &str, from: Point, to: Point, ccw: bool) {
        if self.at_limit() {
            return;
        }
        let center = if let Some(r) = self.value(cmd, b'A') {
            center_from_radius(from, to, r.abs() as f64, ccw)
        } else {
            let i = self.value(cmd, b'I').unwrap_or(0);
            let j = self.value(cmd, b'J').unwrap_or(0);
            Point::new(from.x + i, from.y + j)
        };
        let radius = from.distance(center);
        let a0 = ((from.y - center.y) as f64).atan2((from.x - center.x) as f64);
        let a1 = ((to.y - center.y) as f64).atan2((to.x - center.x) as f64);
        let mut sweep = a1 - a0;
        let tau = std::f64::consts::TAU;
        if ccw {
            while sweep <= 0.0 {
                sweep += tau;
            }
        } else {
            while sweep >= 0.0 {
                sweep -= tau;
            }
        }
        if from != to && (sweep.abs() - tau).abs() < 1e-12 {
            sweep = 0.0;
        }
        let n = ecad_model::geometry::arc_steps(radius, sweep.to_degrees(), ARC_TOLERANCE);
        if self.diameter().is_none_or(|d| d > MAX_DIAMETER) {
            self.checked_diameter(n);
            return;
        }
        let mut prev = from;
        for k in 1..=n {
            if self.at_limit() {
                return;
            }
            let p = if k == n {
                to
            } else {
                let a = a0 + sweep * k as f64 / n as f64;
                warning::point(
                    center.x as f64 + radius * a.cos(),
                    center.y as f64 + radius * a.sin(),
                )
            };
            self.cut(prev, p);
            prev = p;
        }
    }

    fn finish(mut self, options: &ReadOptions<'_>, text: &str) -> ReadDrill {
        let functions = [self.file_function.as_deref(), options.job_function];
        let stated = functions
            .iter()
            .flatten()
            .find_map(|f| layers::plating_from_function(f));
        self.out.plated = stated.or_else(|| layers::plating_from_name(options.name));
        let from_function = functions
            .iter()
            .flatten()
            .find_map(|f| layers::layer_pair_from_function(f));
        self.out.layers = from_function.or_else(|| layers::layer_pair_from_name(options.name));
        let pair_from_name = from_function.is_none() && self.out.layers.is_some();
        let file = self.out.plated;
        let mut facts = Vec::with_capacity(self.out.holes.len());
        for (h, function) in self
            .out
            .holes
            .iter_mut()
            .zip(std::mem::take(&mut self.functions))
        {
            let plating = if h.plated.or(stated).is_some() {
                Evidence::Stated
            } else if file.is_some() {
                Evidence::Inferred
            } else {
                Evidence::Unknown
            };
            facts.push(HoleFacts { function, plating });
            h.plated = h.plated.or(file);
        }
        if self.tools.is_empty() && self.comment_sizes.is_empty() && !self.out.holes.is_empty() {
            self.warnings
                .warn("gerber.drill.no-tools", "no tool definitions found");
        }
        let mut listed = HashSet::new();
        for number in std::mem::take(&mut self.tool_order) {
            let known = self.tools.get(&number).or(self.comment_sizes.get(&number));
            if let Some(&diameter) = known
                && listed.insert(number)
            {
                self.out.tools.push(Tool {
                    number,
                    diameter,
                    plated: self.plating(number).or(file),
                });
            }
        }
        self.out.format = self.has_integers.then_some(Format {
            metric: self.metric,
            int_digits: self.int_digits,
            dec_digits: self.dec_digits,
            leading_kept: self.leading_kept,
        });
        self.out.format_assumed = self.guessed;
        self.out.warnings = self.warnings.into_vec_of(text.as_bytes());
        ReadDrill {
            file: self.out,
            function: self.file_function,
            facts,
            assumed: self.assumed,
            pair_from_name,
        }
    }
}

/// `p` moved by `n` steps, inside the coordinate range.
fn shift(p: Point, step: Point, n: usize) -> Point {
    let n = Coord::try_from(n).unwrap_or(Coord::MAX);
    let advance = |v: Coord, delta: Coord| {
        v.saturating_add(delta.saturating_mul(n))
            .clamp(-COORD_LIMIT, COORD_LIMIT)
    };
    Point::new(advance(p.x, step.x), advance(p.y, step.y))
}

/// The centre of an arc of radius `r` from `from` to `to`, on the side that makes the arc at
/// most a half turn in the given direction. A radius shorter than half the chord is taken as
/// half the chord.
fn center_from_radius(from: Point, to: Point, r: f64, ccw: bool) -> Point {
    let (dx, dy) = ((to.x - from.x) as f64, (to.y - from.y) as f64);
    let chord = dx.hypot(dy);
    let (mx, my) = (from.x as f64 + dx / 2.0, from.y as f64 + dy / 2.0);
    if chord == 0.0 {
        return from;
    }
    let h = (r * r - chord * chord / 4.0).max(0.0).sqrt();
    // The unit normal to the left of the chord.
    let (nx, ny) = (-dy / chord, dx / chord);
    // Counter-clockwise short arcs have their centre on the left of the chord.
    let side = if ccw { 1.0 } else { -1.0 };
    warning::point(mx + side * h * nx, my + side * h * ny)
}

#[cfg(test)]
fn read_named(name: &str, bytes: &[u8], job_function: Option<&str>) -> DrillFile {
    let options = ReadOptions {
        name,
        job_function,
        format: None,
    };
    read_with(bytes, &options)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_kicad_style_drills() {
        let text = "M48\n; DRILL file\n; FORMAT={-:-/ absolute / metric / decimal}\n\
            ;#@! TF.FileFunction,Plated,1,2,PTH\nFMAT,2\nMETRIC\n; #@! TA.AperFunction,Plated,PTH,ViaDrill\n\
            T1C0.400\nT2C1.000\n%\nG90\nG05\nT1\nX10.0Y5.0\nX12.5Y5.0\nT2\nX20.0Y20.0G85X22.0Y20.0\nM30\n";
        let d = read(text);
        assert_eq!(d.plated, Some(true));
        assert_eq!(d.holes.len(), 3);
        assert_eq!(d.holes[0].diameter, 400_000);
        assert_eq!(d.holes[1].start, Point::new(12_500_000, 5_000_000));
        assert_eq!(d.holes[2].end, Point::new(22_000_000, 20_000_000));
    }

    #[test]
    fn reads_implicit_decimals() {
        // INCH with leading zeros kept, 2.4: X0125 = 01.25 → 1.25 inch? No: LZ pads right to
        // six digits: 012500 → 01.2500.
        let d = read("M48\nINCH,LZ\nT1C0.0320\n%\nT1\nX0125Y-005\nM30\n");
        assert_eq!(d.holes[0].start.x, (1.25 * 25_400_000.0) as Coord);
        assert_eq!(d.holes[0].start.y, -(0.5 * 25_400_000.0) as Coord);
        let d = read("M48\nMETRIC,TZ\nT1C0.8\n%\nT1\nX1000Y-500\nM30\n");
        assert_eq!(d.holes[0].start.x, 1_000_000);
    }

    #[test]
    fn spaces_in_unit_declarations_do_not_trigger_format_guessing() {
        for (zeros, digits) in [("TZ", "012500"), ("LZ", "125")] {
            let d = read(&format!(
                "M48\nMETRIC, {zeros}, 00.0000\nT1C0.6\n%\nT1\nX{digits}Y0\nM30\n"
            ));
            assert!(d.warnings.is_empty(), "{:?}", d.warnings);
            let expected = if zeros == "TZ" { 1.25 } else { 12.5 };
            assert_eq!(d.holes[0].start, Point::from_mm(expected, 0.0));
        }
    }
}

#[cfg(test)]
mod review_tests {
    use super::*;

    fn codes(d: &DrillFile) -> Vec<&str> {
        d.warnings.iter().map(|w| &*w.code).collect()
    }

    /// GB1: repeats along X, Y and both, one after another, and after a tool change.
    #[test]
    fn repeat_codes_add_holes() {
        let d = read(
            "M48\nMETRIC,TZ\nT1C0.4\nT2C1.2\n%\nT1\nX2000Y3000\nR4X1500\nR2Y-1000\nT2\n\
             X-4000Y0\nR03X250Y500\nM30\n",
        );
        let holes: Vec<_> = d.holes.iter().map(|h| (h.start, h.diameter)).collect();
        let p = Point::from_mm;
        assert_eq!(
            holes,
            [
                (p(2., 3.), 400_000),
                (p(3.5, 3.), 400_000),
                (p(5., 3.), 400_000),
                (p(6.5, 3.), 400_000),
                (p(8., 3.), 400_000),
                (p(8., 2.), 400_000),
                (p(8., 1.), 400_000),
                (p(-4., 0.), 1_200_000),
                (p(-3.75, 0.5), 1_200_000),
                (p(-3.5, 1.), 1_200_000),
                (p(-3.25, 1.5), 1_200_000),
            ]
        );
        // Absurd repeat counts are capped.
        let d = read(
            "M48\nMETRIC,TZ\nT01C0.5\n%\nT01\nX0Y0\nR4000000000X1\nG03I1000000\nJ1000000\nM30\n",
        );
        assert_eq!(d.holes.len(), MAX_HOLES);
        assert_eq!(codes(&d), ["gerber.drill.limit"]);
        // Once for the repeat and once per skipped arc, not per segment.
        assert_eq!(d.warnings[0].count, 3);
    }

    #[test]
    fn undefined_tool_repeats_skip_the_run_but_advance_the_position() {
        let d =
            read("METRIC,TZ\nT1C0.5\nT2\nX1.0Y1.0\nR4000000000X-10000.0Y1.0\nT1\nG91\nX1.0\nM30\n");
        assert_eq!(codes(&d), ["gerber.drill.undefined-tool"]);
        assert_eq!(d.warnings[0].count, 4_000_000_001);
        assert_eq!(d.holes.len(), 1);
        assert_eq!(
            d.holes[0].start,
            Point::new(-COORD_LIMIT + 1_000_000, COORD_LIMIT)
        );

        let d = read(&format!("METRIC,TZ\nT2\nX0Y0\nR{}X1\nM30\n", usize::MAX));
        assert_eq!(d.warnings[0].count, usize::MAX);
    }

    #[test]
    fn zero_detection_ignores_inline_comments_and_trailing_programs() {
        let d = read("METRIC\nT1C0.5\nX125Y5 ; moved from X0125\nM30\nX0125Y005\n");
        assert_eq!(d.holes.len(), 1);
        assert_eq!(d.holes[0].start, Point::new(125_000, 5_000));
    }

    #[test]
    fn numbered_modal_blocks_preserve_distance_and_motion_independently() {
        let d = read(
            "N10 M48\nN20 METRIC,TZ\nN30 T1 C0.5\nN40 %\nN50 T1\n\
            N60 G90 G0 X 1000 Y 2000\nN70 G91 G1 X3000\nN80 Y1000\n\
            N90 G90 X5000\nN100 G5 X6000\nN110 G91 X1000G85 Y-2000\nN120 M30\n",
        );
        assert!(d.warnings.is_empty(), "{:?}", d.warnings);
        let spans: Vec<_> = d.holes.iter().map(|h| (h.start, h.end)).collect();
        let p = Point::from_mm;
        assert_eq!(
            spans,
            [
                (p(1., 2.), p(4., 2.)),
                (p(4., 2.), p(4., 3.)),
                (p(4., 3.), p(5., 3.)),
                (p(6., 3.), p(6., 3.)),
                (p(7., 3.), p(7., 1.)),
            ]
        );
        let d = read("METRIC,TZ\nT1C0.5\nG0X1000Y1000\nG3X2000Y2000J1000\nG10X5000\nM30\n");
        assert!(d.holes.len() > 2);
        assert_eq!(d.holes.last().unwrap().end, p(2., 2.));
        assert_eq!(codes(&d), ["gerber.drill.unsupported"]);
    }

    #[test]
    fn messages_dwells_and_presets_do_not_rescale_holes() {
        for line in [
            "N5 M47 INDEX 002",
            "M45X005",
            "M97Y00",
            "M98X08",
            "G04X050",
            "G90G92Y007",
        ] {
            let d = read(&format!("METRIC\nT1C0.5\nX125Y5\n{line}\nY10\nM30\n"));
            assert_eq!(d.holes.len(), 2, "{line}");
            assert_eq!(d.holes[0].start, Point::new(125_000, 5_000), "{line}");
            assert_eq!(d.holes[1].start, Point::new(125_000, 10_000), "{line}");
            assert!(!d.format.unwrap().leading_kept, "{line}");
        }
        let d = read("METRIC\nT1C0.5\nM25\nX125Y5\nM01\nM02X001\nM08\nM30\n");
        assert_eq!(d.holes[1].start, Point::from_mm(126., 500.));
    }

    #[test]
    fn malformed_signs_do_not_rescale_holes() {
        let reference = read("METRIC\nT1C0.5\nX125Y5\nY10\nM30\n");
        for line in ["X0-1", "Y+00+", "X-01-2"] {
            let d = read(&format!("METRIC\nT1C0.5\nX125Y5\n{line}\nY10\nM30\n"));
            assert_eq!(d.holes, reference.holes, "{line}");
            assert_eq!(d.format, reference.format, "{line}");
            assert_eq!(
                codes(&d),
                ["gerber.drill.undeclared-format", "gerber.drill.bad-number"],
                "{line}"
            );
        }
    }

    #[test]
    fn park_coordinates_end_format_detection_and_drilling() {
        let d = read("METRIC\nT1C0.5\nX125Y5\nn40 m30 x00001 y00002\nX0125Y005\n");
        assert_eq!(d.holes.len(), 1);
        assert_eq!(d.holes[0].start, Point::new(125_000, 5_000));
        assert_eq!(codes(&d), ["gerber.drill.undeclared-format"]);
    }

    #[test]
    fn deleting_an_unrelated_attribute_preserves_drill_plating_and_protection() {
        let d = read(
            "METRIC,TZ\n; #@! TA.AperFunction,Plated,PTH,ViaDrill,VII\n\
            ; #@! TD.N\nT1C0.4\nX1000\n; #@! TD.AperFunction\nT2C0.6\nX2000\nM30\n",
        );
        assert_eq!(d.holes[0].plated, Some(true));
        assert!(d.holes[0].protection.capped);
        assert_eq!(d.holes[1].plated, None);
        assert!(d.holes[1].protection.is_none());
    }

    #[test]
    fn redefined_tool_uses_the_current_plating_attributes() {
        let d = read_named(
            "board-PTH.drl",
            b"METRIC,TZ\n; #@! TA.AperFunction,NonPlated,NPTH\n\
            T1C0.4\nX1000Y1000\n; #@! TD\nT1C0.6\nX2000\nM30\n",
            None,
        );
        assert_eq!(d.holes[0].plated, Some(false));
        assert_eq!(d.holes[1].plated, Some(true));
    }

    #[test]
    fn route_modes_are_modal_and_a_slot_can_start_at_the_current_position() {
        let d = read("METRIC\nT1C0.5\nG01\nX1.0\nY2.0\nG03\nG05X3.0\nG85Y4.0\nM30\n");
        assert!(d.warnings.is_empty(), "{:?}", d.warnings);
        let spans: Vec<_> = d.holes.iter().map(|h| (h.start, h.end)).collect();
        let p = Point::from_mm;
        assert_eq!(
            spans,
            [
                (Point::ZERO, p(1.0, 0.0)),
                (p(1.0, 0.0), p(1.0, 2.0)),
                (p(3.0, 2.0), p(3.0, 2.0)),
                (p(3.0, 2.0), p(3.0, 4.0)),
            ]
        );
    }

    #[test]
    fn a_standalone_mode_ends_a_cut_without_drilling() {
        for mode in ["G00", "G05", "G90G5"] {
            let d = read(&format!(
                "METRIC\nT1C0.5\nG01X1.0\nY2.0\n{mode}\nG01Y3.0\nX4.0\nM30\n"
            ));
            let routes: Vec<_> = d.holes.iter().map(|h| h.route).collect();
            assert_eq!(routes, [1, 1, 2, 2].map(Some), "{mode}");
            assert_eq!(d.holes[2].start, d.holes[1].end);
            assert_eq!(d.warnings, []);
        }
    }

    #[test]
    fn tool_up_ends_the_routed_path() {
        for up in ["M16", "M17"] {
            let d = read(&format!(
                "M48\nMETRIC\nT1C1.0\nT2C0.5\n%\nG90\nT1\nG00X0.0Y0.0\nM15\nG01X10.0Y0.0\n{up}\n\
                 T2\nX20.0Y0.0\nX30.0Y0.0\nM30\n"
            ));
            let p = Point::from_mm;
            let spans: Vec<_> = d.holes.iter().map(|h| (h.start, h.end)).collect();
            assert_eq!(
                spans,
                [
                    (Point::ZERO, p(10.0, 0.0)),
                    (p(20.0, 0.0), p(20.0, 0.0)),
                    (p(30.0, 0.0), p(30.0, 0.0)),
                ],
                "{up}"
            );
        }
    }

    #[test]
    fn small_routed_circles_keep_their_shape() {
        for route in ["G03I0.01", "G03\nI0.01", "G02\nJ-0.01"] {
            let d = read(&format!("METRIC\nT1C0.1\nG00X1.0Y1.0\n{route}\nM30\n"));
            assert_eq!(d.holes.len(), 4, "{route}");
            assert_eq!(d.holes[3].end, Point::from_mm(1.0, 1.0));
            assert!(d.holes.iter().all(|h| h.start != h.end));
        }
    }

    /// G4-9: numbers written with a sign still show their leading zeros.
    #[test]
    fn leading_zeros_of_negative_numbers() {
        let d = read("M48\nINCH\nT1C0.03\n%\nT1\nX-0125Y-005\nM30\n");
        assert_eq!(d.holes[0].start, Point::new(-31_750_000, -12_700_000));
        let d = read("M48\nINCH\nT1C0.03\n%\nT1\nX+0125Y+005\nM30\n");
        assert_eq!(d.holes[0].start, Point::new(31_750_000, 12_700_000));
    }

    /// G4-10: `G93` zero set moves absolute coordinates; `M02X#Y#` repeats the pattern
    /// between `M25` and `M01`; other dropped lines with coordinates are reported.
    #[test]
    fn zero_set_and_pattern_repeats() {
        let d = read("M48\nMETRIC\nT1C0.6\n%\nG93X100.0Y100.0\nT1\nX10.0Y10.0\nM30\n");
        assert_eq!(d.holes[0].start, Point::from_mm(110.0, 110.0));
        assert!(d.warnings.is_empty(), "{:?}", d.warnings);
        let d = read(
            "M48\nMETRIC\nT1C0.6\n%\nT1\nM25\nX10.0Y10.0\nX12.0Y10.0\nM01\n\
             M02X50.0Y0.0\nM02X50.0Y0.0\nM08\nX0.0Y0.0\nM30\n",
        );
        let xs: Vec<f64> = d.holes.iter().map(|h| h.start.x as f64 / 1e6).collect();
        assert_eq!(xs, [10.0, 12.0, 60.0, 62.0, 110.0, 112.0, 0.0]);
        assert!(d.warnings.is_empty(), "{:?}", d.warnings);
        let d = read("M48\nMETRIC\nT1C0.6\n%\nT1\nX1.0Y1.0\nM02X5.0Y0M70\nG81X2.0Y2.0\nM30\n");
        assert_eq!(d.holes.len(), 1);
        assert_eq!(codes(&d), ["gerber.drill.unsupported"]);
    }

    /// G4-11: a header not closed by `%` ends at the first tool selection or coordinate.
    #[test]
    fn a_header_without_its_end() {
        let d = read("M48\nMETRIC\nT1C0.6\nT2C1.0\nT1\nX10.0Y10.0\nT2\nX20.0Y20.0\nM30\n");
        assert_eq!(d.holes.len(), 2);
        assert_eq!(d.holes[1].diameter, 1_000_000);
        assert!(d.warnings.is_empty(), "{:?}", d.warnings);
    }

    /// GB2: plating is per tool, sticky for `;TYPE=`, from `TA.AperFunction` and from Allegro
    /// tool comments; file names only count as whole tokens.
    #[test]
    fn plating_is_decided_per_tool() {
        let kicad = "M48\n; #@! TF.FileFunction,MixedPlating,1,2\nFMAT,2\nMETRIC\n\
            ; #@! TA.AperFunction,Plated,PTH,ViaDrill\nT1C0.400\n\
            ; #@! TA.AperFunction,Plated,PTH,ComponentDrill\nT2C1.000\n\
            ; #@! TA.AperFunction,NonPlated,NPTH,ComponentDrill\nT3C3.200\n%\nG90\nG05\n\
            T1\nX10.0Y-10.0\nT2\nX20.0Y-10.0\nT3\nX30.0Y-10.0\nM30\n";
        let altium = "M48\n;FILE_FORMAT=4:4\nMETRIC,LZ\n;TYPE=PLATED\nT1F00S00C0.3000\n\
            T2F00S00C0.9000\n;TYPE=NON_PLATED\nT3F00S00C3.2000\n%\nT01\nX00100000Y00100000\n\
            T02\nX002Y001\nT03\nX0030Y0010\nM30\n";
        for text in [kicad, altium] {
            let d = read(text);
            let plated: Vec<_> = d.holes.iter().map(|h| h.plated).collect();
            assert_eq!(plated, [Some(true), Some(true), Some(false)], "{text}");
        }
        let allegro = "M48\nMETRIC\nT03C.2032\nT06C.5\n\
            ;T03 Holesize 1. = 0.203200 Tolerance = +0.076200/-0.076200 PLATED MM Quantity = 1\n\
            ;T06 Holesize 4. = 0.500000 Tolerance = +0.050800/-0.050800 NON_PLATED MM Quantity = 1\n\
            %\nG90\nT03\nX00459200Y00181440\nT06\nX00016400Y00474000\nM30\n";
        let d = read_named("b-1-8.drl", allegro.as_bytes(), None);
        let plated: Vec<_> = d.holes.iter().map(|h| h.plated).collect();
        assert_eq!(plated, [Some(true), Some(false)]);
        assert_eq!(d.layers, Some((1, 8)));
        let plain = "M48\nMETRIC\nT1C1.0\n%\nT1\nX1.0Y1.0\nM30\n";
        for (name, plated) in [
            ("depth.drl", None),
            ("board-NPTH.drl", Some(false)),
            ("board-PTH.drl", Some(true)),
            ("npth/board.drl", None),
        ] {
            let d = read_named(name, plain.as_bytes(), None);
            assert_eq!(d.plated, plated, "{name}");
            assert_eq!(d.holes[0].plated, plated, "{name}");
        }
        let d = read_named("x.drl", plain.as_bytes(), Some("NonPlated,1,4,NPTH"));
        assert_eq!(d.holes[0].plated, Some(false));
        assert_eq!(d.layers, Some((1, 4)));
    }

    /// GB13: undeclared formats follow the generator default and say so.
    #[test]
    fn undeclared_formats_are_assumed_and_reported() {
        let allegro = "M48\nMETRIC\nT01C.1\n;LEADER: 12 \n;HEADER: \n%\nG90\nT01\nX00459200Y00181440\nR07Y-00025400\nM30\n";
        let d = read(allegro);
        assert_eq!(d.holes[0].start, Point::new(45_920_000, 18_144_000));
        assert_eq!(d.holes[1].start.y, 18_144_000 - 2_540_000);
        assert_eq!(d.warnings.len(), 1);
        assert_eq!(d.warnings[0].code, "gerber.drill.undeclared-format");
        assert_eq!(d.warnings[0].severity, ecad_model::Severity::Info);
        assert!(d.warnings[0].message.contains("4:4"));
        // Numbers written with a leading zero keep their leading zeros.
        let d = read("M48\nMETRIC\nT1C1.0\n%\nT1\nX0125Y005\nM30\n");
        assert_eq!(d.holes[0].start, Point::new(12_500_000, 5_000_000));
        // And without one they omit them.
        let d = read("M48\nMETRIC\nT1C1.0\n%\nT1\nX125Y5\nM30\n");
        assert_eq!(d.holes[0].start, Point::new(125_000, 5_000));
        // Declared files and decimal coordinates say nothing.
        let warnings = read("M48\nMETRIC,TZ\nT1C1.0\n%\nT1\nX125Y5\nM30\n").warnings;
        assert!(warnings.is_empty(), "{warnings:?}");
        let warnings = read("M48\nMETRIC\nT1C1.0\n%\nT1\nX1.25Y5.0\nM30\n").warnings;
        assert!(warnings.is_empty(), "{warnings:?}");
    }

    /// GB13: `M71`/`M72` switch the default digits too; `ICI` makes coordinates relative.
    #[test]
    fn unit_codes_and_incremental_input() {
        let d = read("M48\nM71\nT1C1.0\n%\nT1\nX012345Y001000\nM30\n");
        assert_eq!(d.holes[0].start, Point::new(12_345_000, 1_000_000));
        let d = read("M48\nMETRIC\nICI,ON\nT1C1.0\n%\nT1\nX10.0Y10.0\nX1.0\nX1.0\nM30\n");
        let xs: Vec<_> = d.holes.iter().map(|h| h.start.x).collect();
        assert_eq!(xs, [10_000_000, 11_000_000, 12_000_000]);
    }

    /// GB12: a tool defined in the body is also selected; undefined tools are reported.
    #[test]
    fn body_tool_definitions_select_the_tool() {
        let d = read("M72\nT01C0.0280\nX010000Y010000\nT02C0.0400\nX020000Y010000\nM30\n");
        let dia: Vec<_> = d.holes.iter().map(|h| h.diameter).collect();
        assert_eq!(dia, [711_200, 1_016_000]);
        let d = read("M48\nMETRIC\nT1C1.0\n%\nT2\nX1.0Y1.0\nX2.0Y1.0\nM30\n");
        assert!(d.holes.is_empty(), "{:?}", d.holes);
        assert_eq!(d.warnings.len(), 1);
        assert_eq!(d.warnings[0].code, "gerber.drill.undefined-tool");
        assert_eq!(d.warnings[0].count, 2);
    }

    /// GB10: routed lines and arcs, with or without `M15`.
    #[test]
    fn routed_paths_follow_lines_and_arcs() {
        // tests/fixtures/drill/linear-route.drl: two lines without M15.
        let d =
            read("M48\nINCH,TZ\nT1C0.25\n%\nG90\nT1\nG00X0Y0\nG01X2500Y2500\nG01X5000Y0\nM30\n");
        assert_eq!(d.holes.len(), 2);
        assert_eq!(d.holes[1].end, Point::new(12_700_000, 0));
        // tests/fixtures/drill/arc-route.drl: every slot of the four arcs stays on its circle.
        let d = read(
            "M48\nINCH,TZ\nT1C0.25\n%\nG90\nT1\nG00X0Y0\nG02X2500Y2500A2500\nG03X5000Y5000A2500\n\
             G00X7500Y0\nG02X10000Y2500I2500J0\nG03X12500Y5000I0J2500\nM30\n",
        );
        assert!(d.holes.len() > 8);
        let r = 6_350_000.0;
        let first_center = Point::new(6_350_000, 0);
        for h in d
            .holes
            .iter()
            .take_while(|h| h.end.y <= 6_350_000 && h.end.x <= 6_350_000)
        {
            assert!((h.end.distance(first_center) - r).abs() < 2.0, "{h:?}");
        }
        assert_eq!(
            d.holes.last().unwrap().end,
            Point::new(31_750_000, 12_700_000)
        );
        // The review's probe: arcs with M15/M16, then a drill hit after G05.
        let d = read(
            "M48\nMETRIC\nT1C1.0\n%\nT1\nG00X10.0Y10.0\nM15\nG03X20.0Y10.0A5.0\nM16\n\
             G00X30.0Y10.0\nM15\nG01X40.0Y10.0\nG02X50.0Y10.0A5.0\nM16\nG05\nX60.0Y10.0\nM30\n",
        );
        let c1 = Point::new(15_000_000, 10_000_000);
        let c2 = Point::new(45_000_000, 10_000_000);
        let mid = |h: &Drilled| {
            Point::new(
                i64::midpoint(h.start.x, h.end.x),
                i64::midpoint(h.start.y, h.end.y),
            )
        };
        let arcs: Vec<_> = d.holes.iter().filter(|h| h.start != h.end).collect();
        for h in &arcs {
            let dist = if h.end.x <= 20_000_000 {
                mid(h).distance(c1)
            } else if h.start.x >= 40_000_000 {
                mid(h).distance(c2)
            } else {
                continue;
            };
            assert!((dist - 5_000_000.0).abs() < 10_001.0, "{h:?}");
        }
        // The first arc goes below its chord (counter-clockwise from the left end), the
        // second above (clockwise).
        assert!(d.holes[0].end.y < 10_000_000);
        assert!(
            arcs.iter()
                .any(|h| h.start.x > 40_000_000 && h.end.y > 10_000_000)
        );
        assert_eq!(
            d.holes.last().unwrap().start,
            Point::new(60_000_000, 10_000_000)
        );
        assert_eq!(
            d.holes.last().unwrap().end,
            Point::new(60_000_000, 10_000_000)
        );
    }

    /// GB3, GB8, GB28: odd bytes and absurd formats do not panic.
    #[test]
    fn malformed_drill_files_do_not_panic() {
        let d = read("\u{feff}M48\nMETRIC\nT1C1.0\n%\nT1\nX10.0Y10.0 ; trou n\u{b0}1\nM30\n");
        assert_eq!(d.holes[0].start, Point::new(10_000_000, 10_000_000));
        let d = read("M48\n;FILE_FORMAT=3000000000:4\nMETRIC,LZ\nT1C1.0\n%\nT1\nX1Y1\nM30\n");
        assert_eq!(codes(&d), ["gerber.drill.coordinate-range"]);
        let d = read_bytes(b"M48\nMETRIC\nT1C1.0\n%\nT1\nX1\xe9.0Y1.0\nM30\n");
        assert_eq!(d.holes.len(), 1);
        // An empty NPTH file is not a problem.
        let warnings = read("M48\nMETRIC\n%\nM30\n").warnings;
        assert!(warnings.is_empty(), "{warnings:?}");
    }
}
