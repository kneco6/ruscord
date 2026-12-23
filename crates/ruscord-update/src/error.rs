use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// This build has no release keys, so it never updates.
    NotSetUp,
    /// The release page could not be reached, or did not answer as expected.
    Connection(String),
    /// Not signed by us, not what was signed, or not newer.
    Refused(String),
    /// Something on this PC: a full disk, a file in use.
    Io(String),
    /// Another Ruscord is busy with updates.
    Busy,
    /// Ruscord's own files are a mix of two versions. Start Discord without
    /// Ruscord; the next start tries again.
    HalfDone(String),
}

impl Error {
    /// For the person. `Display` is for the log.
    pub fn message(&self) -> &'static str {
        match self {
            Error::NotSetUp => "This version of Ruscord can't update itself.",
            Error::Connection(_) => "Couldn't download Ruscord. Check your connection.",
            Error::Refused(_) => "The download was damaged or changed, so it wasn't used.",
            Error::Io(_) => "Couldn't save the update. Check that there is free space, then try again.",
            Error::Busy => "Ruscord is already updating.",
            Error::HalfDone(_) => "The update didn't finish. Restart Discord to try again.",
        }
    }

    pub(crate) fn io(what: impl fmt::Display) -> impl FnOnce(std::io::Error) -> Error {
        move |e| Error::Io(format!("{what}: {e}"))
    }
}

pub(crate) fn refused<T>(why: impl Into<String>) -> Result<T, Error> {
    Err(Error::Refused(why.into()))
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Error::NotSetUp => f.write_str("no release keys in this build"),
            Error::Connection(e) => write!(f, "connection: {e}"),
            Error::Refused(e) => write!(f, "refused: {e}"),
            Error::Io(e) => f.write_str(e),
            Error::Busy => f.write_str("another Ruscord is updating"),
            Error::HalfDone(e) => write!(f, "half done: {e}"),
        }
    }
}

impl std::error::Error for Error {}
