//! Files taken one after another from the source of a caller.

use std::borrow::Cow;
use std::io;

use ecad_model::files::SourceFiles;

/// The source a caller lends, for [`Tracked`](ecad_model::files::Tracked): a reference to a
/// source is not one itself.
pub(crate) struct Lent<'a>(pub(crate) &'a mut dyn SourceFiles);

impl SourceFiles for Lent<'_> {
    fn read(&mut self, path: &str) -> io::Result<Option<Cow<'_, [u8]>>> {
        self.0.read(path)
    }
}

/// Gives `take` the bytes of a file, without a copy of them.
///
/// # Errors
///
/// What to tell the user of a file that is missing or cannot be read.
pub(crate) fn with_file<T>(
    source: &mut dyn SourceFiles,
    path: &str,
    take: impl FnOnce(&[u8]) -> T,
) -> Result<T, String> {
    match source.read(path) {
        Ok(Some(bytes)) => Ok(take(&bytes)),
        Ok(None) => Err(format!("{path} is missing")),
        Err(e) => Err(format!("{path} cannot be read: {e}")),
    }
}
