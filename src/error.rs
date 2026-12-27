//! Why a group or an ODB++ job could not be read.

use std::{fmt, io};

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
    /// A Gerber job file that gives no board.
    Manifest {
        /// The job file.
        path: String,
        /// What is wrong with it.
        problem: JobProblem,
    },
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
    /// A damaged archive or compressed file. Holds the message.
    Damaged(String),
    /// An archive written in a way that is not supported: with a password, as ZIP64 or with
    /// another method of compression. Holds the message.
    Unsupported(String),
    /// An archive or compressed file with more bytes or files than allowed. Holds the message.
    TooLarge(String),
    /// The files that [`open_group`](crate::open_group), [`odb::open_job`](crate::odb::open_job) or
    /// [`odb::open_archive`](crate::odb::open_archive) cannot do without, and that are missing or
    /// cannot be read.
    Unreadable(Vec<FileFault>),
}

/// What is wrong with a Gerber job file. [`Display`](fmt::Display) gives the end of a sentence
/// that starts with the name of the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum JobProblem {
    /// It is not JSON.
    NotJson,
    /// It has no list of files.
    NoFileList,
    /// None of the files it lists was given.
    NoFilesPresent,
}

impl fmt::Display for JobProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NotJson => "must contain valid JSON",
            Self::NoFileList => "must list its fabrication layers in FilesAttributes",
            Self::NoFilesPresent => "has no available fabrication layers",
        })
    }
}

impl std::error::Error for JobProblem {}

/// A file that is missing or cannot be read. [`Display`](fmt::Display) gives the sentence.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct FileFault {
    /// The file, by the path it was asked for.
    pub path: String,
    /// Why the source could not read it, such as [`io::ErrorKind::PermissionDenied`]; `None` when
    /// it has no such file.
    pub kind: Option<io::ErrorKind>,
    /// What the source says about it; empty for a missing file.
    pub reason: String,
}

impl fmt::Display for FileFault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.kind {
            None => write!(f, "{} is missing", self.path),
            Some(_) => write!(f, "{} cannot be read: {}", self.path, self.reason),
        }
    }
}

impl From<FileFault> for Error {
    fn from(fault: FileFault) -> Self {
        Self::Unreadable(vec![fault])
    }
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
            Self::Manifest { path, problem } => write!(f, "{path} {problem}"),
            Self::Damaged(text) | Self::Unsupported(text) | Self::TooLarge(text) => {
                f.write_str(text)
            }
            Self::Unreadable(files) => {
                for (k, fault) in files.iter().enumerate() {
                    if k > 0 {
                        f.write_str("\n")?;
                    }
                    write!(f, "{fault}")?;
                }
                Ok(())
            }
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Manifest { problem, .. } => Some(problem),
            _ => None,
        }
    }
}

impl From<Error> for String {
    fn from(error: Error) -> Self {
        error.to_string()
    }
}
