//! Telling which board layer a fabrication file draws.

use ecad_model::layer::{Layer, Side};

/// What a file is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    /// A Gerber file for this layer, when it can be told.
    Gerber(Option<Layer>),
    /// An Excellon drill file; `plated` when the name or attributes say.
    Drill {
        /// Whether the holes are plated.
        plated: Option<bool>,
    },
    /// Neither.
    Unknown,
}

/// Identifies a file from its contents (X2 attributes first) and then its name.
pub fn identify(name: &str, text: &str) -> FileKind {
    let head: String = text.chars().take(4096).collect();
    let lower_name = name.to_ascii_lowercase();
    let is_gerber =
        head.contains("%FS") || head.contains("%MO") || head.contains("G04") && head.contains("D0");
    let is_drill = !is_gerber
        && (head.trim_start().starts_with("M48")
            || head.lines().any(|l| {
                let l = l.trim().to_ascii_uppercase();
                l.starts_with("METRIC")
                    || l.starts_with("INCH")
                    || (l.starts_with('T')
                        && l.contains('C')
                        && l[1..].starts_with(|c: char| c.is_ascii_digit()))
            }));
    if is_drill {
        let mut plated = None;
        let up = head.to_ascii_uppercase();
        if up.contains("NONPLATED") || up.contains("NON_PLATED") || lower_name.contains("npth") {
            plated = Some(false);
        } else if up.contains(",PLATED") || up.contains("TYPE=PLATED") || lower_name.contains("pth")
        {
            plated = Some(true);
        }
        return FileKind::Drill { plated };
    }
    if !is_gerber {
        return FileKind::Unknown;
    }
    if let Some(layer) = from_file_function(&head) {
        return FileKind::Gerber(Some(layer));
    }
    FileKind::Gerber(from_name(&lower_name))
}

fn side(v: Option<&str>) -> Side {
    if v.is_some_and(|s| s.eq_ignore_ascii_case("Bot")) {
        Side::Bottom
    } else {
        Side::Top
    }
}

fn from_file_function(head: &str) -> Option<Layer> {
    let line = head.lines().find(|l| l.contains("TF.FileFunction,"))?;
    let start = line.find("TF.FileFunction,")? + "TF.FileFunction,".len();
    let body = line[start..].trim_end_matches(['%', '*', '\r']);
    let body = body.split('*').next().unwrap_or(body);
    let v: Vec<&str> = body.split(',').collect();
    let kind = v.first()?.to_ascii_lowercase();
    Some(match kind.as_str() {
        "copper" => {
            let n: u8 = v
                .get(1)
                .and_then(|l| l.trim_start_matches(['L', 'l']).parse().ok())
                .unwrap_or(1);
            match v.get(2).map(|s| s.to_ascii_lowercase()) {
                Some(s) if s == "top" => Layer::Copper(0),
                Some(s) if s == "bot" => Layer::Copper(255),
                _ => Layer::Copper(n.saturating_sub(1).max(1)),
            }
        }
        "soldermask" => Layer::SolderMask(side(v.get(1).copied())),
        "legend" => Layer::Silkscreen(side(v.get(1).copied())),
        "paste" => Layer::SolderPaste(side(v.get(1).copied())),
        "glue" => Layer::Adhesive(side(v.get(1).copied())),
        "profile" => Layer::BoardOutline,
        "assemblydrawing" | "component" => Layer::Fabrication(side(v.get(1).copied())),
        "keep-out" | "keepout" => Layer::KeepOut,
        "plated" | "nonplated" | "drillmap" => Layer::Drill,
        _ => return None,
    })
}

fn from_name(name: &str) -> Option<Layer> {
    let ext = name.rsplit('.').next().unwrap_or("");
    let stem = name.strip_suffix(ext).unwrap_or(name);
    let has = |s: &str| stem.contains(s);
    // KiCad: <project>-F_Cu.gbr and friends.
    for (sep, side) in [
        ("f_", Side::Top),
        ("b_", Side::Bottom),
        ("f.", Side::Top),
        ("b.", Side::Bottom),
    ] {
        let k = |s: &str| has(&format!("-{sep}{s}")) || has(&format!("_{sep}{s}"));
        if k("cu") {
            return Some(if side == Side::Top {
                Layer::Copper(0)
            } else {
                Layer::Copper(255)
            });
        }
        if k("mask") {
            return Some(Layer::SolderMask(side));
        }
        if k("silk") {
            return Some(Layer::Silkscreen(side));
        }
        if k("paste") {
            return Some(Layer::SolderPaste(side));
        }
        if k("fab") {
            return Some(Layer::Fabrication(side));
        }
        if k("crtyd") || k("courtyard") {
            return Some(Layer::Courtyard(side));
        }
        if k("adhes") {
            return Some(Layer::Adhesive(side));
        }
    }
    if let Some(i) = stem.find("-in").or_else(|| stem.find("_in")) {
        let digits: String = stem[i + 3..]
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        if let Ok(n) = digits.parse::<u8>()
            && stem[i + 3 + digits.len()..].starts_with(['_', '.'])
        {
            return Some(Layer::Copper(n.max(1)));
        }
    }
    if has("edge_cuts") || has("edge.cuts") || has("outline") || has("profile") {
        return Some(Layer::BoardOutline);
    }
    // Protel / Altium extensions.
    let layer = match ext {
        "gtl" | "cmp" | "top" => Layer::Copper(0),
        "gbl" | "sol" | "bot" => Layer::Copper(255),
        "gto" | "plc" => Layer::Silkscreen(Side::Top),
        "gbo" | "pls" => Layer::Silkscreen(Side::Bottom),
        "gts" | "stc" => Layer::SolderMask(Side::Top),
        "gbs" | "sts" => Layer::SolderMask(Side::Bottom),
        "gtp" | "crc" => Layer::SolderPaste(Side::Top),
        "gbp" | "crs" => Layer::SolderPaste(Side::Bottom),
        "gko" | "gml" | "dim" | "gm" => Layer::BoardOutline,
        _ => {
            if let Some(n) = ext.strip_prefix("gm").and_then(|d| d.parse::<u8>().ok()) {
                Layer::Mechanical(n)
            } else if let Some(n) = ext.strip_prefix('g').and_then(|d| d.parse::<u8>().ok()) {
                Layer::Copper(n.max(1))
            } else {
                let n = ext.strip_prefix("gp").and_then(|d| d.parse::<u8>().ok())?;
                Layer::Copper(n.max(1))
            }
        }
    };
    Some(layer)
}

#[cfg(test)]
mod tests {
    use super::*;

    const G: &str = "%FSLAX46Y46*%\n%MOMM*%\n";

    #[test]
    fn x2_attributes_win() {
        let text = format!("%TF.FileFunction,Copper,L2,Inr*%\n{G}");
        assert_eq!(
            identify("anything.gbr", &text),
            FileKind::Gerber(Some(Layer::Copper(1)))
        );
        let text = format!("%TF.FileFunction,Soldermask,Bot*%\n{G}");
        assert_eq!(
            identify("x.gbr", &text),
            FileKind::Gerber(Some(Layer::SolderMask(Side::Bottom)))
        );
    }

    #[test]
    fn names() {
        assert_eq!(
            identify("board-F_Cu.gbr", G),
            FileKind::Gerber(Some(Layer::Copper(0)))
        );
        assert_eq!(
            identify("board-In2_Cu.gbr", G),
            FileKind::Gerber(Some(Layer::Copper(2)))
        );
        assert_eq!(
            identify("board-Edge_Cuts.gm1", G),
            FileKind::Gerber(Some(Layer::BoardOutline))
        );
        assert_eq!(
            identify("BOARD.GBO", G),
            FileKind::Gerber(Some(Layer::Silkscreen(Side::Bottom)))
        );
        assert_eq!(
            identify("BOARD.G2", G),
            FileKind::Gerber(Some(Layer::Copper(2)))
        );
        assert_eq!(
            identify("board-NPTH.drl", "M48\nMETRIC\nT1C1.0\n%\n"),
            FileKind::Drill {
                plated: Some(false)
            }
        );
        assert_eq!(identify("readme.txt", "hello"), FileKind::Unknown);
    }
}
