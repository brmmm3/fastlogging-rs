//! Per-domain logger handles.
//!
//! The [`Logger`] is a lightweight cloneable handle that logs to an existing
//! [`Logging`](crate::Logging) instance from any thread. Use [`Logger::new_ext`]
//! to also embed thread name and id in each message.

use std::{
    thread,
    time::{Duration, Instant},
};

use flume::Sender;

use crate::{
    LoggingError, SUCCESS, TRACE,
    def::{CRITICAL, DEBUG, ERROR, EXCEPTION, FATAL, INFO, LoggingTypeEnum, WARNING},
};

#[repr(C)]
#[derive(Debug, Clone)]
pub struct Logger {
    pub(crate) level: u8,
    pub(crate) domain: String,
    pub(crate) tname: bool,
    pub(crate) tid: bool,
    tx: Option<Sender<LoggingTypeEnum>>,
}

impl Logger {
    pub fn new<S: Into<String>>(level: u8, domain: S) -> Self {
        Self {
            level,
            domain: domain.into(),
            tname: false,
            tid: false,
            tx: None,
        }
    }

    pub fn new_ext<S: Into<String>>(level: u8, domain: S, tname: bool, tid: bool) -> Self {
        Self {
            level,
            domain: domain.into(),
            tname,
            tid,
            tx: None,
        }
    }

    pub fn set_tx(&mut self, tx: Option<Sender<LoggingTypeEnum>>) {
        self.tx = tx;
    }

    pub fn flush(
        &self,
        timeout: f64, // Wait time in seconds. If 0 then wait endless.
    ) {
        if let Some(ref tx) = self.tx {
            let now = Instant::now();
            let sleep_time = Duration::from_millis(10);
            while !tx.is_empty() && (timeout == 0.0 || now.elapsed().as_secs_f64() < timeout) {
                thread::sleep(sleep_time);
            }
        }
    }

    pub fn set_level(&mut self, level: u8) {
        self.level = level;
    }

    pub fn level(&self) -> u8 {
        self.level
    }

    pub fn set_domain(&mut self, domain: &str) {
        self.domain = domain.to_string();
    }

    // Logging calls

    #[inline]
    fn log<S: Into<String>>(&self, level: u8, message: S) -> Result<(), LoggingError> {
        if let Some(ref tx) = self.tx {
            let message = format!("{}: {}", self.domain, message.into());
            return (if self.tname || self.tid {
                let tname = if self.tname {
                    thread::current().name().unwrap_or_default().to_string()
                } else {
                    "".to_string()
                };
                let tid = if self.tid { thread_id::get() as u32 } else { 0 };
                tx.send(LoggingTypeEnum::MessageExt((
                    level,
                    self.domain.clone(),
                    message,
                    tid,
                    tname,
                )))
            } else {
                tx.send(LoggingTypeEnum::Message((
                    level,
                    self.domain.clone(),
                    message,
                )))
            })
            .map_err(|e| LoggingError::SendError(format!("Failed to send message: {e}")));
        }
        Err(LoggingError::ConfigError(
            "Logger not registered at Logging instance. Call add_logger first.".to_string(),
        ))
    }

    pub fn trace<S: Into<String>>(&self, message: S) -> Result<(), LoggingError> {
        if self.level <= TRACE {
            self.log(TRACE, message)
        } else {
            Ok(())
        }
    }

    pub fn debug<S: Into<String>>(&self, message: S) -> Result<(), LoggingError> {
        if self.level <= DEBUG {
            self.log(DEBUG, message)
        } else {
            Ok(())
        }
    }

    pub fn info<S: Into<String>>(&self, message: S) -> Result<(), LoggingError> {
        if self.level <= INFO {
            self.log(INFO, message)
        } else {
            Ok(())
        }
    }

    pub fn success<S: Into<String>>(&self, message: S) -> Result<(), LoggingError> {
        if self.level <= SUCCESS {
            self.log(SUCCESS, message)
        } else {
            Ok(())
        }
    }

    pub fn warning<S: Into<String>>(&self, message: S) -> Result<(), LoggingError> {
        if self.level <= WARNING {
            self.log(WARNING, message)
        } else {
            Ok(())
        }
    }

    pub fn error<S: Into<String>>(&self, message: S) -> Result<(), LoggingError> {
        if self.level <= ERROR {
            self.log(ERROR, message)
        } else {
            Ok(())
        }
    }

    pub fn critical<S: Into<String>>(&self, message: S) -> Result<(), LoggingError> {
        if self.level <= CRITICAL {
            self.log(CRITICAL, message)
        } else {
            Ok(())
        }
    }

    pub fn fatal<S: Into<String>>(&self, message: S) -> Result<(), LoggingError> {
        if self.level <= FATAL {
            self.log(FATAL, message)
        } else {
            Ok(())
        }
    }

    pub fn exception<S: Into<String>>(&self, message: S) -> Result<(), LoggingError> {
        if self.level <= EXCEPTION {
            self.log(EXCEPTION, message)
        } else {
            Ok(())
        }
    }

    pub fn __repr__(&self) -> String {
        format!("Logger(level={} domain={})", self.level, self.domain)
    }

    pub fn __str__(&self) -> String {
        self.__repr__()
    }
}

impl PartialEq for Logger {
    fn eq(&self, other: &Self) -> bool {
        self.level == other.level
            && self.domain == other.domain
            && self.tname == other.tname
            && self.tid == other.tid
    }
}

#[cfg(test)]
mod tests {
    use flume::bounded;

    use crate::{LoggingError, def::LoggingTypeEnum};

    use super::Logger;

    #[test]
    fn logger_requires_registration_and_filters_by_level() {
        let mut logger = Logger::new(10, "unit");
        assert!(matches!(
            logger.info("ignored"),
            Err(LoggingError::ConfigError(_))
        ));
        assert_eq!(logger.__repr__(), "Logger(level=10 domain=unit)");
        assert_eq!(logger.__str__(), logger.__repr__());
        assert_eq!(logger.level(), 10);
        logger.set_domain("changed");
        logger.set_level(20);
        assert_eq!(logger.domain, "changed");
        assert_eq!(logger.level(), 20);

        let (tx, rx) = bounded(16);
        logger.set_tx(Some(tx));
        logger.trace("trace").unwrap();
        assert!(rx.is_empty());
        logger.info("info").unwrap();
        assert!(
            matches!(rx.recv().unwrap(), LoggingTypeEnum::Message((20, domain, message)) if domain == "changed" && message == "changed: info")
        );
    }

    #[test]
    fn extended_logger_sends_thread_metadata_and_all_levels() {
        let mut logger = Logger::new_ext(0, "extended", true, true);
        let (tx, rx) = bounded(16);
        logger.set_tx(Some(tx));

        logger.trace("trace").unwrap();
        logger.debug("debug").unwrap();
        logger.info("info").unwrap();
        logger.success("success").unwrap();
        logger.warning("warning").unwrap();
        logger.error("error").unwrap();
        logger.critical("critical").unwrap();
        logger.fatal("fatal").unwrap();
        logger.exception("exception").unwrap();

        for _ in 0..9 {
            assert!(
                matches!(rx.recv().unwrap(), LoggingTypeEnum::MessageExt((_, domain, _, tid, tname)) if domain == "extended" && tid > 0 && !tname.is_empty())
            );
        }

        let detached = Logger::new_ext(0, "detached", false, false);
        assert_eq!(logger, Logger::new_ext(0, "extended", true, true));
        assert_ne!(logger, detached);
        detached.flush(0.01);
    }
}
