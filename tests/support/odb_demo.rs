//! Files common to the demo job with and without components.

#[path = "odb_files.rs"]
mod odb_files;
pub(super) use odb_files::as_files;

pub(super) const PATHS: [&str; 16] = [
    "matrix/matrix",
    "misc/info",
    "symbols/pad_custom/features",
    "steps/pcb/stephdr",
    "steps/pcb/profile",
    "steps/pcb/eda/data",
    "steps/pcb/layers/core/attrlist",
    "steps/pcb/layers/gnd/features",
    "steps/pcb/layers/top/features",
    "steps/pcb/layers/top/attrlist",
    "steps/pcb/layers/drill/features",
    "steps/pcb/layers/drill/tools",
    "steps/pcb/layers/bot/features",
    "steps/pcb/layers/smb/features",
    "steps/pcb/layers/smt/features",
    "steps/pcb/layers/sst/features",
];
