//! Common setup and diagnostic checks for four-layer ODB++ jobs.

use super::odb_job::Rows;
use ecad_model::{Design, Severity};

/// Component layer, four coppers with dielectrics between them, and a through drill.
pub(super) const FOUR: Rows<'static> = &[
    ("COMP_+_TOP", "COMPONENT", ""),
    ("TOP", "SIGNAL", ""),
    ("D1", "DIELECTRIC", ""),
    ("L2", "SIGNAL", ""),
    ("D2", "DIELECTRIC", ""),
    ("L3", "SIGNAL", ""),
    ("D3", "DIELECTRIC", ""),
    ("BOT", "SIGNAL", ""),
    ("DRILL", "DRILL", "START_NAME=TOP\nEND_NAME=BOT"),
];

/// The severity and messages of the diagnostics with `code`.
pub(super) fn found<'d>(d: &'d Design, code: &str) -> Vec<(Severity, &'d str)> {
    d.diagnostics
        .iter()
        .filter(|x| x.code == code)
        .map(|x| (x.severity, x.message.as_str()))
        .collect()
}
