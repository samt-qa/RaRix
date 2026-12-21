//! Errors as the window gets them: a code it has words for, and what the system said.

use std::io::ErrorKind;

use rarchive::Error;
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct Failure {
    pub code: &'static str,
    pub detail: Option<String>,
}

impl Failure {
    pub fn code(code: &'static str) -> Failure {
        Failure { code, detail: None }
    }

    pub fn other(detail: String) -> Failure {
        Failure { code: "other", detail: Some(detail) }
    }
}

impl From<Error> for Failure {
    fn from(e: Error) -> Failure {
        Failure::code(match e {
            Error::NotArchive => "notArchive",
            Error::OldFormat => "oldFormat",
            Error::Unsupported("missing volume") | Error::Corrupt("the first volume of the set is missing" | "a volume of the set is missing") => "missingVolume",
            Error::Unsupported(_) => "unsupported",
            Error::Corrupt(_) | Error::BadChecksum(_) => "damaged",
            Error::NeedPassword => "needPassword",
            Error::BadPassword => "badPassword",
            Error::Io(e) => match e.kind() {
                ErrorKind::StorageFull => "diskFull",
                // the second: a disc, or a write-protected card
                ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem => "denied",
                ErrorKind::NotFound => "notFound",
                ErrorKind::AlreadyExists => "exists",
                // open in another program: a sharing or a lock violation
                _ if cfg!(windows) && matches!(e.raw_os_error(), Some(32 | 33)) => "inUse",
                ErrorKind::InvalidInput if e.raw_os_error().is_none() => "unsafePath",
                _ => return Failure::other(e.to_string()),
            },
        })
    }
}
