//! Excellon drill files: tools, holes, slots and routed paths.

use std::collections::HashMap;

use ecad_model::geometry::{Coord, Point};

/// A drilled hole or slot.
#[derive(Debug, Clone, PartialEq)]
pub struct Drilled {
    /// Center, or the start of a slot.
    pub start: Point,
    /// End of a slot; equal to `start` for a round hole.
    pub end: Point,
    /// Tool diameter.
    pub diameter: Coord,
    /// Whether the hole wall is plated, when the file says.
    pub plated: Option<bool>,
}

/// The result of reading one drill file.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DrillFile {
    /// Holes and slots.
    pub holes: Vec<Drilled>,
    /// Whether the whole file is plated, from comments or attributes.
    pub plated: Option<bool>,
    /// Problems found while reading.
    pub warnings: Vec<String>,
}

/// Parses an Excellon drill file.
pub fn read(text: &str) -> DrillFile {
    let mut out = DrillFile::default();
    let mut to_nm = 25_400_000.0;
    let mut int_digits = 2usize;
    let mut dec_digits = 4usize;
    // `LZ` keeps leading zeros (trailing ones are dropped); `TZ` keeps trailing zeros.
    let mut leading_kept = false;
    let mut tools: HashMap<u32, Coord> = HashMap::new();
    let mut tool_plated: HashMap<u32, bool> = HashMap::new();
    let mut tool = 0u32;
    let mut pos = Point::ZERO;
    let mut incremental = false;
    let mut routing: Option<Point> = None;
    let mut route_mode_linear = false;
    let mut pending_type: Option<bool> = None;
    let mut explicit_format = false;

    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(comment) = line.strip_prefix(';') {
            let c = comment.trim().to_ascii_uppercase();
            if c.contains("TF.FILEFUNCTION") {
                if c.contains("NONPLATED") {
                    out.plated = Some(false);
                } else if c.contains("PLATED") {
                    out.plated = Some(true);
                }
            } else if c.contains("TYPE=NON_PLATED") || c.contains("TYPE=NPTH") {
                pending_type = Some(false);
            } else if c.contains("TYPE=PLATED") || c.contains("TYPE=PTH") {
                pending_type = Some(true);
            } else if let Some(f) = c.strip_prefix("FILE_FORMAT=")
                && let Some((a, b)) = f.split_once(':')
            {
                int_digits = a.trim().parse().unwrap_or(int_digits);
                dec_digits = b.trim().parse().unwrap_or(dec_digits);
                explicit_format = true;
            }
            continue;
        }
        let upper = line.to_ascii_uppercase();
        if upper.starts_with("METRIC") || upper.starts_with("INCH") {
            let metric = upper.starts_with("METRIC");
            to_nm = if metric { 1_000_000.0 } else { 25_400_000.0 };
            if !explicit_format {
                (int_digits, dec_digits) = if metric { (3, 3) } else { (2, 4) };
            }
            if upper.contains(",LZ") {
                leading_kept = true;
            } else if upper.contains(",TZ") {
                leading_kept = false;
            }
            // An explicit `000.000` pattern.
            if let Some(fmt) = upper
                .split(',')
                .find(|p| p.contains('.') && p.chars().all(|c| c == '0' || c == '.'))
            {
                let (a, b) = fmt.split_once('.').unwrap_or((fmt, ""));
                int_digits = a.len();
                dec_digits = b.len();
            }
            continue;
        }
        match upper.as_str() {
            "M71" => {
                to_nm = 1_000_000.0;
                continue;
            }
            "M72" => {
                to_nm = 25_400_000.0;
                continue;
            }
            "G90" => {
                incremental = false;
                continue;
            }
            "G91" => {
                incremental = true;
                continue;
            }
            "M15" => {
                routing = Some(pos);
                continue;
            }
            "M16" | "M17" | "G05" => {
                routing = None;
                continue;
            }
            _ => {}
        }
        let num = |s: &str| -> Coord {
            let v = if s.contains('.') {
                s.parse::<f64>().unwrap_or(0.0)
            } else {
                let neg = s.starts_with('-');
                let digits: String = s.chars().filter(char::is_ascii_digit).collect();
                let total = int_digits + dec_digits;
                let digits = if leading_kept && digits.len() < total {
                    format!("{digits:0<total$}")
                } else {
                    digits
                };
                let v = digits.parse::<f64>().unwrap_or(0.0) / 10f64.powi(dec_digits as i32);
                if neg { -v } else { v }
            };
            (v * to_nm).round() as Coord
        };
        // Tool definition in the header: T01C0.300 (possibly with F/S feeds).
        if let Some(rest) = upper.strip_prefix('T') {
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            let n: u32 = digits.parse().unwrap_or(0);
            let after = &rest[digits.len()..];
            if let Some(ci) = after.find('C') {
                let d: String = after[ci + 1..]
                    .chars()
                    .take_while(|c| c.is_ascii_digit() || *c == '.')
                    .collect();
                let dia = d.parse::<f64>().map_or(0, |v| (v * to_nm).round() as Coord);
                tools.insert(n, dia);
                if let Some(t) = pending_type.take() {
                    tool_plated.insert(n, t);
                }
            } else {
                tool = n;
            }
            continue;
        }
        let has_xy = upper.contains('X') || upper.contains('Y');
        if !has_xy || !(upper.starts_with('X') || upper.starts_with('Y') || upper.starts_with("G0"))
        {
            continue;
        }
        // A coordinate line, possibly a G85 slot, or a routing move.
        let mut cmd = upper.as_str();
        let mut mode: Option<u32> = None;
        if let Some(r) = cmd.strip_prefix("G00") {
            mode = Some(0);
            cmd = r;
        } else if let Some(r) = cmd.strip_prefix("G01") {
            mode = Some(1);
            cmd = r;
        }
        let read_xy = |s: &str, from: Point| -> Point {
            let mut p = if incremental {
                from
            } else {
                Point::new(from.x, from.y)
            };
            let b = s.as_bytes();
            let mut k = 0;
            while k < b.len() {
                let c = b[k];
                k += 1;
                let start = k;
                while k < b.len()
                    && (b[k].is_ascii_digit() || b[k] == b'-' || b[k] == b'+' || b[k] == b'.')
                {
                    k += 1;
                }
                let v = num(&s[start..k]);
                match c {
                    b'X' => p.x = if incremental { from.x + v } else { v },
                    b'Y' => p.y = if incremental { from.y + v } else { v },
                    _ => {}
                }
            }
            p
        };
        let diameter = tools.get(&tool).copied().unwrap_or(0);
        let plated = tool_plated.get(&tool).copied().or(out.plated);
        if let Some((a, b)) = cmd.split_once("G85") {
            let start = read_xy(a, pos);
            let end = read_xy(b, start);
            pos = end;
            out.holes.push(Drilled {
                start,
                end,
                diameter,
                plated,
            });
            continue;
        }
        let p = read_xy(cmd, pos);
        match mode {
            Some(0) => {
                pos = p;
                route_mode_linear = false;
            }
            Some(1) => {
                route_mode_linear = true;
                if routing.is_some() {
                    out.holes.push(Drilled {
                        start: pos,
                        end: p,
                        diameter,
                        plated,
                    });
                }
                pos = p;
            }
            _ => {
                if routing.is_some() && route_mode_linear {
                    out.holes.push(Drilled {
                        start: pos,
                        end: p,
                        diameter,
                        plated,
                    });
                } else if routing.is_none() {
                    out.holes.push(Drilled {
                        start: p,
                        end: p,
                        diameter,
                        plated,
                    });
                }
                pos = p;
            }
        }
    }
    if tools.is_empty() {
        out.warnings.push("no tool definitions found".to_owned());
    }
    out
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
}
