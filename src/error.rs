//! Why a group or an ODB++ job could not be read.

use std::fmt;

/// Why [`read_group`](crate::read_group) or a function of [`odb`](crate::odb) gave no result.
/// The other readers never fail; they report problems as diagnostics.
///
/// [`Display`](fmt::Display) gives a message for the user. An error also converts into that
/// message, so `?` works in a function that returns `Result<_, String>`.
///
/// ```
/// use gerber_tools::{Error, odb};
///
/// let error = odb::steps(&[], &odb::Options::default()).unwrap_err();
/// assert_eq!(error, Error::NotAJob);
/// assert_eq!(error.to_string(), "not an ODB++ job: no matrix/matrix file");
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// A group without files.
    NoFiles,
    /// A Gerber job file that is not the first file of its group.
    MisplacedJob,
    /// A Gerber job file that is damaged, or none of whose layers is among the files. Holds the
    /// message, which names the file.
    Manifest(String),
    /// The files hold no ODB++ job: there is no `matrix/matrix`.
    NotAJob,
    /// The matrix of an ODB++ job cannot be read, or names no step. Holds the message.
    Matrix(&'static str),
    /// The ODB++ job does not have the step asked for.
    MissingStep {
        /// The step asked for.
        wanted: String,
        /// The steps of the job, in matrix order.
        available: Vec<String>,
    },
    /// A damaged archive or compressed file, or one written in a way that is not supported.
    /// Holds the message.
    Archive(String),
    /// An archive or compressed file with more bytes or files than allowed. Holds the message.
    TooLarge(String),
    /// A file that [`open_group`](crate::open_group), [`odb::open_job`](crate::odb::open_job) or
    /// [`odb::open_archive`](crate::odb::open_archive) cannot do without is missing or cannot be
    /// read. Holds the message, which names the file.
    Unreadable(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoFiles => f.write_str("No fabrication files available"),
            Self::MisplacedJob => f.write_str("Expected a single Gerber job as the first document"),
            Self::NotAJob => f.write_str("not an ODB++ job: no matrix/matrix file"),
            Self::Matrix(text) => f.write_str(text),
            Self::MissingStep { wanted, available } => write!(
                f,
                "the job has no step `{wanted}`; it has {}",
                available.join(", ")
            ),
            Self::Manifest(text)
            | Self::Archive(text)
            | Self::TooLarge(text)
            | Self::Unreadable(text) => f.write_str(text),
        }
    }
}

impl std::error::Error for Error {}

impl From<Error> for String {
    fn from(error: Error) -> Self {
        error.to_string()
    }
}
