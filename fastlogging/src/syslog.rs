use std::{
    fmt,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use flume::{Receiver, SendError, Sender, bounded};
use parking_lot::RwLock;
use regex::Regex;
use syslog::{Facility, Formatter3164};

use crate::{CRITICAL, DEBUG, ERROR, EXCEPTION, INFO, LoggingError, SUCCESS, WARNING};

#[derive(Debug)]
pub enum SyslogTypeEnum {
    Message((u8, String, String)), // level, domain, message
    Sync(f64),                     // timeout
    Stop,
}

trait SyslogSink {
    fn debug(&mut self, message: String) -> Result<(), syslog::Error>;
    fn info(&mut self, message: String) -> Result<(), syslog::Error>;
    fn notice(&mut self, message: String) -> Result<(), syslog::Error>;
    fn warning(&mut self, message: String) -> Result<(), syslog::Error>;
    fn err(&mut self, message: String) -> Result<(), syslog::Error>;
    fn crit(&mut self, message: String) -> Result<(), syslog::Error>;
    fn alert(&mut self, message: String) -> Result<(), syslog::Error>;
}

struct SyslogLogger<B>(syslog::Logger<B, Formatter3164>)
where
    B: std::io::Write;

impl<B> SyslogSink for SyslogLogger<B>
where
    B: std::io::Write,
{
    fn debug(&mut self, message: String) -> Result<(), syslog::Error> {
        self.0.debug(message)
    }
    fn info(&mut self, message: String) -> Result<(), syslog::Error> {
        self.0.info(message)
    }
    fn notice(&mut self, message: String) -> Result<(), syslog::Error> {
        self.0.notice(message)
    }
    fn warning(&mut self, message: String) -> Result<(), syslog::Error> {
        self.0.warning(message)
    }
    fn err(&mut self, message: String) -> Result<(), syslog::Error> {
        self.0.err(message)
    }
    fn crit(&mut self, message: String) -> Result<(), syslog::Error> {
        self.0.crit(message)
    }
    fn alert(&mut self, message: String) -> Result<(), syslog::Error> {
        self.0.alert(message)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyslogWriterConfig {
    pub(crate) enabled: bool,
    pub(crate) level: u8, // Log level
    pub(crate) domain_filter: Option<String>,
    pub(crate) message_filter: Option<String>,
    #[serde(skip_serializing, skip_deserializing)]
    formatter: Formatter3164,
    pub(crate) debug: u8,
}

impl SyslogWriterConfig {
    pub fn new<S: Into<String>>(level: u8, hostname: Option<String>, pname: S, pid: u32) -> Self {
        Self {
            enabled: true,
            level,
            domain_filter: None,
            message_filter: None,
            formatter: Formatter3164 {
                facility: Facility::LOG_USER,
                hostname,
                process: pname.into(),
                pid,
            },
            debug: 0,
        }
    }
}

impl fmt::Display for SyslogWriterConfig {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

fn syslog_writer_thread(
    config: Arc<RwLock<SyslogWriterConfig>>,
    rx: Receiver<SyslogTypeEnum>,
    sync_tx: Sender<u8>,
    stop: Arc<AtomicBool>,
) -> Result<(), LoggingError> {
    syslog_writer_thread_with(config, rx, sync_tx, stop, |formatter| {
        syslog::unix(formatter).map(|writer| Box::new(SyslogLogger(writer)) as Box<dyn SyslogSink>)
    })
}

fn syslog_writer_thread_with<F>(
    config: Arc<RwLock<SyslogWriterConfig>>,
    rx: Receiver<SyslogTypeEnum>,
    sync_tx: Sender<u8>,
    stop: Arc<AtomicBool>,
    connect: F,
) -> Result<(), LoggingError>
where
    F: FnOnce(Formatter3164) -> Result<Box<dyn SyslogSink>, syslog::Error>,
{
    let mut writer = match connect(config.read().formatter.clone()) {
        Ok(w) => w,
        Err(err) => Err(LoggingError::SyslogError(format!(
            "impossible to connect to syslog: {err:?}"
        )))?,
    };
    loop {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        match rx.recv()? {
            SyslogTypeEnum::Message((level, domain, message)) => {
                let config_read = config.read();
                if let Some(ref domain_filter) = config_read.domain_filter {
                    let re = Regex::new(domain_filter).unwrap();
                    if !re.is_match(&domain) {
                        continue;
                    }
                }
                if let Some(ref message_filter) = config_read.message_filter {
                    let re = Regex::new(message_filter).unwrap();
                    if !re.is_match(&domain) {
                        continue;
                    }
                }
                match level {
                    DEBUG => writer.debug(message)?,
                    INFO => writer.info(message)?,
                    SUCCESS => writer.notice(message)?,
                    WARNING => writer.warning(message)?,
                    ERROR => writer.err(message)?,
                    CRITICAL => writer.crit(message)?,
                    EXCEPTION => writer.alert(message)?,
                    _ => {}
                }
            }
            SyslogTypeEnum::Sync(_) => {
                sync_tx.send(1)?;
            }
            SyslogTypeEnum::Stop => {
                break;
            }
        }
    }
    Ok(())
}

#[derive(Debug)]
pub struct SyslogWriter {
    pub(crate) config: Arc<RwLock<SyslogWriterConfig>>,
    tx: Sender<SyslogTypeEnum>,
    sync_rx: Receiver<u8>,
    thr: Option<JoinHandle<()>>,
    pub(crate) debug: u8,
}

impl SyslogWriter {
    pub fn new(config: SyslogWriterConfig, stop: Arc<AtomicBool>) -> Result<Self, LoggingError> {
        let config = Arc::new(RwLock::new(config));
        let (tx, rx) = bounded(1000);
        let (sync_tx, sync_rx) = bounded(1);
        Ok(Self {
            config: config.clone(),
            tx,
            sync_rx,
            thr: Some(
                thread::Builder::new()
                    .name("SyslogWriter".to_string())
                    .spawn(move || {
                        if let Err(err) = syslog_writer_thread(config, rx, sync_tx, stop) {
                            eprintln!("syslog_writer_thread failed: {err:?}");
                        }
                    })?,
            ),
            debug: 0,
        })
    }

    pub fn shutdown(&mut self) -> Result<(), LoggingError> {
        if let Some(thr) = self.thr.take() {
            self.tx.send(SyslogTypeEnum::Stop).map_err(|e| {
                LoggingError::SendCmdError(
                    "SyslogWriter".to_string(),
                    "STOP".to_string(),
                    e.to_string(),
                )
            })?;
            thr.join().map_err(|e| {
                LoggingError::JoinError(
                    "SyslogWriter".to_string(),
                    e.downcast_ref::<&str>().unwrap().to_string(),
                )
            })
        } else {
            Ok(())
        }
    }

    pub fn sync(&self, timeout: f64) -> Result<(), LoggingError> {
        self.tx.send(SyslogTypeEnum::Sync(timeout)).map_err(|e| {
            LoggingError::SendCmdError(
                "SyslogWriter".to_string(),
                "SYNC".to_string(),
                e.to_string(),
            )
        })?;
        self.sync_rx
            .recv_timeout(Duration::from_secs_f64(timeout))
            .map_err(|e| {
                LoggingError::RecvAswError(
                    "SyslogWriter".to_string(),
                    "SYNC".to_string(),
                    e.to_string(),
                )
            })?;
        Ok(())
    }

    pub fn enable(&self) {
        self.config.write().enabled = true;
    }

    pub fn disable(&self) {
        self.config.write().enabled = false;
    }

    pub fn set_enabled(&self, enabled: bool) {
        self.config.write().enabled = enabled;
    }

    pub fn set_level(&self, level: u8) {
        self.config.write().level = level;
    }

    pub fn set_domain_filter(&self, domain_filter: Option<String>) -> Result<(), regex::Error> {
        if let Some(ref message) = domain_filter {
            Regex::new(message)?;
        }
        self.config.write().domain_filter = domain_filter;
        Ok(())
    }

    pub fn set_message_filter(&self, message_filter: Option<String>) -> Result<(), regex::Error> {
        if let Some(ref message) = message_filter {
            Regex::new(message)?;
        }
        self.config.write().message_filter = message_filter;
        Ok(())
    }

    #[inline]
    pub fn send(
        &self,
        level: u8,
        domain: String,
        message: String,
    ) -> Result<(), SendError<SyslogTypeEnum>> {
        self.tx
            .send(SyslogTypeEnum::Message((level, domain, message)))
    }
}

#[cfg(test)]
mod tests {
    use std::{
        path::Path,
        sync::{Arc, atomic::AtomicBool},
        thread,
        time::Duration,
    };

    use flume::bounded;

    use crate::{DEBUG, ERROR, EXCEPTION, INFO, SUCCESS, WARNING};
    use syslog::Formatter3164;

    use super::{
        SyslogSink, SyslogTypeEnum, SyslogWriter, SyslogWriterConfig, syslog_writer_thread,
        syslog_writer_thread_with,
    };

    struct TestSink {
        fail: bool,
    }

    impl TestSink {
        fn check(&self) -> Result<(), syslog::Error> {
            if self.fail {
                Err(syslog::Error::Write(std::io::Error::other("write failed")))
            } else {
                Ok(())
            }
        }
    }

    impl SyslogSink for TestSink {
        fn debug(&mut self, _: String) -> Result<(), syslog::Error> {
            self.check()
        }
        fn info(&mut self, _: String) -> Result<(), syslog::Error> {
            self.check()
        }
        fn notice(&mut self, _: String) -> Result<(), syslog::Error> {
            self.check()
        }
        fn warning(&mut self, _: String) -> Result<(), syslog::Error> {
            self.check()
        }
        fn err(&mut self, _: String) -> Result<(), syslog::Error> {
            self.check()
        }
        fn crit(&mut self, _: String) -> Result<(), syslog::Error> {
            self.check()
        }
        fn alert(&mut self, _: String) -> Result<(), syslog::Error> {
            self.check()
        }
    }

    fn test_connector(
        fail: bool,
    ) -> impl FnOnce(Formatter3164) -> Result<Box<dyn SyslogSink>, syslog::Error> {
        move |_| Ok(Box::new(TestSink { fail }))
    }

    fn syslog_available() -> bool {
        Path::new("/dev/log").exists()
    }

    #[test]
    fn syslog_config_formats_and_writer_controls_cover_api() {
        if !syslog_available() {
            return;
        }

        let config =
            SyslogWriterConfig::new(DEBUG, Some("localhost".into()), "fastlogging-test", 42);
        assert!(config.to_string().contains("fastlogging-test"));

        let mut writer = SyslogWriter::new(config, Arc::new(AtomicBool::new(false))).unwrap();
        assert!(writer.set_domain_filter(Some("[".into())).is_err());
        assert!(writer.set_message_filter(Some("[".into())).is_err());
        writer.set_domain_filter(Some("^allowed$".into())).unwrap();
        writer.set_message_filter(Some("^allowed$".into())).unwrap();
        writer.set_level(INFO);
        writer.disable();
        writer.set_enabled(false);
        writer.enable();
        writer.set_enabled(true);

        writer
            .send(DEBUG, "blocked".into(), "filtered-domain".into())
            .unwrap();
        writer
            .set_message_filter(Some("^no-match$".into()))
            .unwrap();
        writer
            .send(INFO, "allowed".into(), "filtered-message".into())
            .unwrap();
        writer.set_message_filter(None).unwrap();
        for (level, message) in [
            (DEBUG, "debug"),
            (INFO, "info"),
            (SUCCESS, "success"),
            (WARNING, "warning"),
            (ERROR, "error"),
            (crate::CRITICAL, "critical"),
            (EXCEPTION, "exception"),
            (200, "ignored-level"),
        ] {
            writer
                .send(level, "allowed".into(), message.into())
                .unwrap();
        }
        writer.sync(1.0).unwrap();
        writer.shutdown().unwrap();
        writer.shutdown().unwrap();
        assert!(
            writer
                .send(INFO, "allowed".into(), "after shutdown".into())
                .is_err()
        );
        assert!(writer.sync(0.01).is_err());
    }

    #[test]
    fn syslog_worker_propagates_sync_and_receive_errors() {
        if !syslog_available() {
            return;
        }

        let config = Arc::new(parking_lot::RwLock::new(SyslogWriterConfig::new(
            DEBUG,
            None,
            "fastlogging-test",
            0,
        )));
        config.write().message_filter = Some("^no-match$".into());
        let (tx, rx) = bounded(1);
        let (sync_tx, sync_rx) = bounded(1);
        drop(sync_rx);
        let worker_config = Arc::clone(&config);
        let worker = thread::spawn(move || {
            syslog_writer_thread(worker_config, rx, sync_tx, Arc::new(AtomicBool::new(false)))
        });
        tx.send(SyslogTypeEnum::Sync(0.1)).unwrap();
        assert!(matches!(
            worker.join().unwrap(),
            Err(crate::LoggingError::SendError(_))
        ));

        let (tx, rx) = bounded(1);
        drop(tx);
        let (sync_tx, _sync_rx) = bounded(1);
        let result = syslog_writer_thread(config, rx, sync_tx, Arc::new(AtomicBool::new(false)));
        assert!(matches!(result, Err(crate::LoggingError::RecvError(_))));
    }

    #[test]
    fn syslog_connection_failure_is_converted_to_logging_error() {
        let config = Arc::new(parking_lot::RwLock::new(SyslogWriterConfig::new(
            DEBUG,
            None,
            "fastlogging-test",
            0,
        )));
        let (_tx, rx) = bounded(1);
        let (sync_tx, _sync_rx) = bounded(1);
        let result = syslog_writer_thread_with(
            config,
            rx,
            sync_tx,
            Arc::new(AtomicBool::new(false)),
            |_| {
                Err(syslog::Error::Initialization(Box::new(
                    std::io::Error::other("unavailable"),
                )))
            },
        );
        assert!(matches!(result, Err(crate::LoggingError::SyslogError(_))));
    }

    #[test]
    fn syslog_worker_maps_all_severities_and_returns_write_errors() {
        let config = Arc::new(parking_lot::RwLock::new(SyslogWriterConfig::new(
            DEBUG,
            None,
            "fastlogging-test",
            0,
        )));
        for level in [
            DEBUG,
            INFO,
            SUCCESS,
            WARNING,
            ERROR,
            crate::CRITICAL,
            EXCEPTION,
            200,
        ] {
            let (tx, rx) = bounded(2);
            let (sync_tx, sync_rx) = bounded(1);
            let worker_config = Arc::clone(&config);
            let worker = thread::spawn(move || {
                syslog_writer_thread_with(
                    worker_config,
                    rx,
                    sync_tx,
                    Arc::new(AtomicBool::new(false)),
                    test_connector(false),
                )
            });
            tx.send(SyslogTypeEnum::Message((
                level,
                "domain".into(),
                "message".into(),
            )))
            .unwrap();
            tx.send(SyslogTypeEnum::Sync(1.0)).unwrap();
            sync_rx.recv_timeout(Duration::from_secs(1)).unwrap();
            tx.send(SyslogTypeEnum::Stop).unwrap();
            assert!(worker.join().unwrap().is_ok());
        }

        for (message, expected) in [
            ("debug", DEBUG),
            ("info", INFO),
            ("success", SUCCESS),
            ("warning", WARNING),
            ("error", ERROR),
            ("critical", crate::CRITICAL),
            ("exception", EXCEPTION),
        ] {
            let (tx, rx) = bounded(1);
            let (sync_tx, _sync_rx) = bounded(1);
            let worker_config = Arc::clone(&config);
            let worker = thread::spawn(move || {
                syslog_writer_thread_with(
                    worker_config,
                    rx,
                    sync_tx,
                    Arc::new(AtomicBool::new(false)),
                    test_connector(true),
                )
            });
            tx.send(SyslogTypeEnum::Message((
                expected,
                "domain".into(),
                message.into(),
            )))
            .unwrap();
            assert!(matches!(
                worker.join().unwrap(),
                Err(crate::LoggingError::SyslogError(_))
            ));
        }
    }

    #[test]
    fn syslog_worker_stop_flag_and_message_filter_paths() {
        let config = Arc::new(parking_lot::RwLock::new(SyslogWriterConfig::new(
            DEBUG,
            None,
            "fastlogging-test",
            0,
        )));
        let (tx, rx) = bounded(4);
        let (sync_tx, sync_rx) = bounded(1);
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop);
        let worker = thread::spawn(move || syslog_writer_thread(config, rx, sync_tx, worker_stop));

        tx.send(SyslogTypeEnum::Message((
            DEBUG,
            "domain".into(),
            "filtered by message rule".into(),
        )))
        .unwrap();
        tx.send(SyslogTypeEnum::Sync(1.0)).unwrap();
        sync_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        tx.send(SyslogTypeEnum::Stop).unwrap();
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        assert!(worker.join().unwrap().is_ok());
    }

    #[test]
    fn syslog_writer_reports_join_failure_and_disconnected_sync_channel() {
        let config = SyslogWriterConfig::new(DEBUG, None, "test", 0);
        let mut writer = SyslogWriter::new(config, Arc::new(AtomicBool::new(false))).unwrap();
        let (panic_tx, panic_rx) = bounded(1);
        writer.tx = panic_tx;
        writer.thr = Some(thread::spawn(move || {
            let _ = panic_rx.recv();
            panic!("syslog worker panic");
        }));
        assert!(matches!(
            writer.shutdown(),
            Err(crate::LoggingError::JoinError(_, _))
        ));

        let config = SyslogWriterConfig::new(DEBUG, None, "test", 0);
        let mut writer = SyslogWriter::new(config, Arc::new(AtomicBool::new(false))).unwrap();
        let (_sync_tx, sync_rx) = bounded(1);
        writer.sync_rx = sync_rx;
        assert!(matches!(
            writer.sync(0.0),
            Err(crate::LoggingError::RecvAswError(_, _, _))
        ));
        writer.shutdown().unwrap();
    }
}
