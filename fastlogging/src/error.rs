//! Error types.
//!
//! [`LoggingError`] is the error type returned by the logging API. It
//! implements [`std::error::Error`] and can be converted from the underlying I/O,
//! archive, syslog and channel errors.

use std::io;

#[allow(unused_imports)]
use serde::{Deserialize, Serialize};
use zip::result::ZipError;

use crate::{
    ClientTypeEnum, EncryptionMethod, LoggingTypeEnum, SyslogTypeEnum, callback::CallbackTypeEnum,
    console::ConsoleTypeEnum,
};

pub const EIO: i32 = 5;
pub const EINVAL: i32 = 22;
pub const EFAIL: i32 = 100;

#[derive(Debug, Clone, thiserror::Error, Deserialize, Serialize)]
pub enum LoggingError {
    #[error("I/O error ({kind}): {message}")]
    Io { kind: String, message: String },

    // Represents a failure to convert to UTF8 string.
    #[error("{0}")]
    Utf8Error(String),

    #[error("{0}")]
    SyslogError(String),

    #[error("{0}")]
    RecvError(String),

    #[error("{0}")]
    SendError(String),

    #[error("{0}: Failed to send {1} command: {2}")]
    SendCmdError(String, String, String),

    #[error("{0}: Failed to receive {1} answer: {2}")]
    RecvAswError(String, String, String),

    #[error("{0}")]
    InvalidValue(String),

    #[error("{0}")]
    InvalidFile(String),

    #[error("{0}: Invalid encryption {1:?}: {2}")]
    InvalidEncryption(String, EncryptionMethod, String),

    #[error("{0}: {1}")]
    JoinError(String, String),

    #[error("{0}")]
    ConfigError(String),

    #[error("{0}")]
    ArchiveError(String),
}

impl LoggingError {
    pub fn as_int(&self) -> i32 {
        match self {
            LoggingError::Io {
                kind: _,
                message: _,
            } => EIO,
            LoggingError::Utf8Error(_) => EINVAL,
            LoggingError::SyslogError(_) => EFAIL,
            LoggingError::RecvError(_) => EFAIL,
            LoggingError::SendError(_) => EFAIL,
            LoggingError::SendCmdError(_, _, _) => EFAIL,
            LoggingError::RecvAswError(_, _, _) => EFAIL,
            LoggingError::InvalidValue(_) => EINVAL,
            LoggingError::InvalidFile(_) => EINVAL,
            LoggingError::InvalidEncryption(_, _, _) => EINVAL,
            LoggingError::JoinError(_, _) => EFAIL,
            LoggingError::ConfigError(_) => EINVAL,
            LoggingError::ArchiveError(_) => EFAIL,
        }
    }
}

impl From<io::Error> for LoggingError {
    fn from(error: io::Error) -> Self {
        let kind = match error.kind() {
            io::ErrorKind::NotFound => "NotFound".to_string(),
            _ => error.kind().to_string(),
        };
        LoggingError::Io {
            kind,
            message: error.to_string(),
        }
    }
}

impl From<ZipError> for LoggingError {
    fn from(error: ZipError) -> Self {
        LoggingError::ArchiveError(error.to_string())
    }
}

#[cfg(target_family = "unix")]
impl From<syslog::Error> for LoggingError {
    fn from(error: syslog::Error) -> Self {
        LoggingError::SyslogError(error.to_string())
    }
}

#[cfg(target_family = "windows")]
impl From<eventlog::Error> for LoggingError {
    fn from(error: eventlog::Error) -> Self {
        LoggingError::SyslogError(error.to_string())
    }
}

impl From<flume::RecvError> for LoggingError {
    fn from(error: flume::RecvError) -> Self {
        LoggingError::RecvError(error.to_string())
    }
}

impl From<flume::SendError<u8>> for LoggingError {
    fn from(error: flume::SendError<u8>) -> Self {
        LoggingError::SendError(error.to_string())
    }
}

impl From<flume::SendError<LoggingTypeEnum>> for LoggingError {
    fn from(error: flume::SendError<LoggingTypeEnum>) -> Self {
        LoggingError::SendError(error.to_string())
    }
}

impl From<flume::SendError<ConsoleTypeEnum>> for LoggingError {
    fn from(error: flume::SendError<ConsoleTypeEnum>) -> Self {
        LoggingError::SendError(error.to_string())
    }
}

impl From<flume::SendError<SyslogTypeEnum>> for LoggingError {
    fn from(error: flume::SendError<SyslogTypeEnum>) -> Self {
        LoggingError::SendError(error.to_string())
    }
}

impl From<flume::SendError<CallbackTypeEnum>> for LoggingError {
    fn from(error: flume::SendError<CallbackTypeEnum>) -> Self {
        LoggingError::SendError(error.to_string())
    }
}

impl From<flume::SendError<crate::otel::OpenTelemetryTypeEnum>> for LoggingError {
    fn from(error: flume::SendError<crate::otel::OpenTelemetryTypeEnum>) -> Self {
        LoggingError::SendError(error.to_string())
    }
}

impl From<flume::SendError<ClientTypeEnum>> for LoggingError {
    fn from(error: flume::SendError<ClientTypeEnum>) -> Self {
        LoggingError::SendError(error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use std::io;

    use crate::{
        ClientTypeEnum, LoggingTypeEnum, SyslogTypeEnum, callback::CallbackTypeEnum,
        console::ConsoleTypeEnum, otel::OpenTelemetryTypeEnum,
    };

    use super::{EFAIL, EINVAL, EIO, LoggingError};

    #[test]
    fn error_codes_cover_every_variant() {
        let errors = [
            (
                LoggingError::Io {
                    kind: "Other".into(),
                    message: "io".into(),
                },
                EIO,
            ),
            (LoggingError::Utf8Error("utf8".into()), EINVAL),
            (LoggingError::SyslogError("syslog".into()), EFAIL),
            (LoggingError::RecvError("recv".into()), EFAIL),
            (LoggingError::SendError("send".into()), EFAIL),
            (
                LoggingError::SendCmdError("writer".into(), "STOP".into(), "send".into()),
                EFAIL,
            ),
            (
                LoggingError::RecvAswError("writer".into(), "SYNC".into(), "recv".into()),
                EFAIL,
            ),
            (LoggingError::InvalidValue("value".into()), EINVAL),
            (LoggingError::InvalidFile("file".into()), EINVAL),
            (
                LoggingError::InvalidEncryption(
                    "net".into(),
                    crate::EncryptionMethod::NONE,
                    "key".into(),
                ),
                EINVAL,
            ),
            (
                LoggingError::JoinError("thread".into(), "panic".into()),
                EFAIL,
            ),
            (LoggingError::ConfigError("config".into()), EINVAL),
            (LoggingError::ArchiveError("archive".into()), EFAIL),
        ];
        for (error, expected) in errors {
            assert_eq!(error.as_int(), expected, "{error}");
            assert!(!error.to_string().is_empty());
        }
    }

    #[test]
    fn io_and_archive_errors_convert() {
        let io_error = LoggingError::from(io::Error::new(io::ErrorKind::NotFound, "missing"));
        assert!(matches!(io_error, LoggingError::Io { kind, .. } if kind == "NotFound"));

        let archive_error = LoggingError::from(zip::result::ZipError::FileNotFound);
        assert!(matches!(archive_error, LoggingError::ArchiveError(_)));
    }

    #[test]
    fn channel_errors_convert_for_supported_message_types() {
        let (tx, rx) = flume::bounded::<u8>(1);
        drop(rx);
        let error = LoggingError::from(tx.send(1).unwrap_err());
        assert!(matches!(error, LoggingError::SendError(_)));

        let (tx, rx) = flume::bounded::<LoggingTypeEnum>(1);
        drop(rx);
        let error = LoggingError::from(tx.send(LoggingTypeEnum::Stop).unwrap_err());
        assert!(matches!(error, LoggingError::SendError(_)));

        let (tx, rx) = flume::bounded::<ConsoleTypeEnum>(1);
        drop(rx);
        let error = LoggingError::from(tx.send(ConsoleTypeEnum::Stop).unwrap_err());
        assert!(matches!(error, LoggingError::SendError(_)));

        let (tx, rx) = flume::bounded::<SyslogTypeEnum>(1);
        drop(rx);
        let error = LoggingError::from(tx.send(SyslogTypeEnum::Stop).unwrap_err());
        assert!(matches!(error, LoggingError::SendError(_)));

        let (tx, rx) = flume::bounded::<CallbackTypeEnum>(1);
        drop(rx);
        let error = LoggingError::from(tx.send(CallbackTypeEnum::Stop).unwrap_err());
        assert!(matches!(error, LoggingError::SendError(_)));

        let (tx, rx) = flume::bounded::<OpenTelemetryTypeEnum>(1);
        drop(rx);
        let error = LoggingError::from(tx.send(OpenTelemetryTypeEnum::Stop).unwrap_err());
        assert!(matches!(error, LoggingError::SendError(_)));

        let (tx, rx) = flume::bounded::<ClientTypeEnum>(1);
        drop(rx);
        let error = LoggingError::from(tx.send(ClientTypeEnum::Stop).unwrap_err());
        assert!(matches!(error, LoggingError::SendError(_)));

        let (tx, rx) = flume::bounded::<u8>(1);
        drop(tx);
        assert!(matches!(
            LoggingError::from(rx.recv().unwrap_err()),
            LoggingError::RecvError(_)
        ));
    }
}
