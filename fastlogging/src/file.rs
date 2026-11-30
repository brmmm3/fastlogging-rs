//! File writer.
//!
//! The [`FileWriter`] writes log messages to plain, rotating or compressed log
//! files. [`FileWriterConfig`] controls the file name, rotation scheme and
//! optional compression, so logs can be archived with [`CompressionMethodEnum`].

use std::{
    fmt,
    fs::{File, OpenOptions, rename},
    io::{BufWriter, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, SystemTime},
};

use flume::{Receiver, RecvTimeoutError, Sender, bounded};
use parking_lot::RwLock;
use regex::Regex;
use zip::{ZipWriter, write::SimpleFileOptions};

use crate::{LoggingError, level2str};

const BACKLOG_MAX: usize = 1000;
const QUEUE_CAPACITY: usize = 10000;
const DEFAULT_DELAY: u64 = 3600;

#[derive(Debug, Clone)]
pub enum FileTypeEnum {
    Message((u8, String, String)), // level, domain,message
    Sync,                          // timeout
    Rotate,
    Stop,
}

#[derive(Debug, PartialEq, Clone, Copy, Serialize, Deserialize)]
pub enum CompressionMethodEnum {
    Store,
    Deflate,
    Zstd,
    Lzma,
}

impl From<CompressionMethodEnum> for zip::CompressionMethod {
    fn from(val: CompressionMethodEnum) -> Self {
        match val {
            CompressionMethodEnum::Store => zip::CompressionMethod::Stored,
            CompressionMethodEnum::Deflate => zip::CompressionMethod::Deflated,
            CompressionMethodEnum::Zstd => zip::CompressionMethod::Zstd,
            CompressionMethodEnum::Lzma => zip::CompressionMethod::Lzma,
        }
    }
}

impl From<i32> for CompressionMethodEnum {
    fn from(val: i32) -> Self {
        match val {
            0 => CompressionMethodEnum::Store,
            1 => CompressionMethodEnum::Deflate,
            2 => CompressionMethodEnum::Zstd,
            3 => CompressionMethodEnum::Lzma,
            _ => CompressionMethodEnum::Store,
        }
    }
}

#[repr(C)]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileWriterConfig {
    /// Only write log messages if enabled is true
    pub enabled: bool,
    /// Log level for filtering log messages
    pub level: u8,
    /// Optional filter log messages by domain
    pub domain_filter: Option<String>,
    /// Optional filter log messages by their contents
    pub message_filter: Option<String>,
    /// Path to log file
    pub path: PathBuf,
    /// Maximum size of log file. 0 means no size limit.
    size: usize,
    /// Maximum number of backup files.
    backlog: usize,
    /// Maximum log file age in seconds.
    timeout: Option<Duration>,
    /// Time when to backup log file.
    time: Option<SystemTime>,
    /// Compression method for backup files.
    compression: CompressionMethodEnum,
}

impl FileWriterConfig {
    pub fn new(
        level: u8,
        path: PathBuf,
        size: usize,
        backlog: usize,
        timeout: Option<Duration>,
        time: Option<SystemTime>,
        compression: Option<CompressionMethodEnum>,
    ) -> Result<Self, LoggingError> {
        if size > 0 || timeout.is_some() || time.is_some() {
            if backlog == 0 {
                return Err(LoggingError::InvalidValue(
                    "For rotating file logger backlog depth has to be set!".to_string(),
                ));
            } else if backlog > BACKLOG_MAX {
                return Err(LoggingError::InvalidValue(format!(
                    "For rotating file logger backlog depth {backlog} too big! Maximum value is {BACKLOG_MAX}."
                )));
            }
        }
        Ok(Self {
            enabled: true,
            level,
            domain_filter: None,
            message_filter: None,
            path,
            size,
            backlog,
            timeout,
            time,
            compression: compression.unwrap_or(CompressionMethodEnum::Store),
        })
    }
}

impl fmt::Display for FileWriterConfig {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

fn rotate_do(
    path: &Path,
    backlog: usize,
    compression: CompressionMethodEnum,
) -> Result<(), LoggingError> {
    for num in 1..backlog {
        let mut backlog_path_old = path.to_path_buf();
        backlog_path_old.set_extension(format!("log.{}", backlog - num - 1));
        if backlog_path_old.exists() {
            let mut backlog_path_new = path.to_path_buf();
            backlog_path_new.set_extension(format!("log.{}", backlog - num));
            rename(backlog_path_old, backlog_path_new)?;
        }
    }
    let mut backlog_path = path.to_path_buf();
    if compression == CompressionMethodEnum::Store {
        backlog_path.set_extension("log.1");
    } else {
        backlog_path.set_extension("log.1.gz");
    }
    // Compress current log file
    let file = File::open(path)?;
    let mut buffer = Vec::new();
    std::io::copy(&mut file.take(u64::MAX), &mut buffer)?;
    let zip_file = File::create(&backlog_path)?;
    let mut zip = ZipWriter::new(zip_file);
    let filename = path.file_name().unwrap().to_str().unwrap();
    let options = SimpleFileOptions::default()
        .compression_method(compression.into())
        .unix_permissions(0o755);
    zip.start_file(filename, options)?;
    zip.write_all(&buffer)?;
    zip.finish()?;
    Ok(())
}

fn file_writer_thread_worker(
    config: Arc<RwLock<FileWriterConfig>>,
    rx: Receiver<FileTypeEnum>,
    stop: Arc<AtomicBool>,
    sync_tx: Sender<u8>,
    default_delay: Duration,
) -> Result<(), LoggingError> {
    let path = config.read().path.clone();
    let mut create_time = SystemTime::now();
    let mut file = BufWriter::new(OpenOptions::new().create(true).append(true).open(&path)?);
    let mut size = file.seek(SeekFrom::End(0))? as usize;
    let newline = vec![b'\n'];
    loop {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let (max_size, backlog, timeout, time, compression) = {
            let c = config.read();
            (c.size, c.backlog, c.timeout, c.time, c.compression)
        };
        let mut deadline = create_time
            .checked_add(timeout.unwrap_or(default_delay))
            .unwrap_or_else(|| SystemTime::now().checked_add(default_delay).unwrap());
        if let Some(time) = time
            && time < deadline
        {
            deadline = time;
        }
        let to = deadline.duration_since(SystemTime::now()).unwrap();
        let message = match rx.recv_timeout(to) {
            Ok(m) => m,
            Err(err) => {
                if err == RecvTimeoutError::Disconnected {
                    break;
                }
                if timeout.is_none() && time.is_none() {
                    create_time = SystemTime::now();
                    continue;
                }
                FileTypeEnum::Rotate
            }
        };
        let rotate = match message {
            FileTypeEnum::Message((_level, domain, message)) => {
                let config_read = config.read();
                if !config_read.enabled {
                    continue;
                }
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
                file.write_all(message.as_bytes())?;
                let _ = file.write(&newline)?;
                size += message.len();
                false
            }
            FileTypeEnum::Rotate => true,
            FileTypeEnum::Sync => {
                sync_tx.send(1)?;
                false
            }
            FileTypeEnum::Stop => {
                break;
            }
        };
        if backlog > 0 && (rotate || (max_size > 0 && size > max_size)) {
            file.flush()?;
            drop(file);
            // Rotate
            if let Err(err) = rotate_do(&path, backlog, compression) {
                eprintln!("Failed to rotate log files: {path:?}\n  {err:?}");
            }
            create_time = SystemTime::now();
            file = BufWriter::new(OpenOptions::new().write(true).truncate(true).open(&path)?);
            size = 0;
        }
    }
    file.flush()?;
    Ok(())
}

fn file_writer_thread(
    config: Arc<RwLock<FileWriterConfig>>,
    rx: Receiver<FileTypeEnum>,
    stop: Arc<AtomicBool>,
    sync_tx: Sender<u8>,
) -> Result<(), LoggingError> {
    if let Err(err) = file_writer_thread_worker(
        config.clone(),
        rx,
        stop,
        sync_tx,
        Duration::from_secs(DEFAULT_DELAY),
    ) {
        eprintln!("Logging file worker crashed with error: {err:?}");
        eprintln!("{:#?}", config.read());
        Err(err)
    } else {
        Ok(())
    }
}

#[derive(Debug)]
pub struct FileWriter {
    pub(crate) config: Arc<RwLock<FileWriterConfig>>,
    tx: Sender<FileTypeEnum>,
    sync_rx: Receiver<u8>,
    thr: Option<JoinHandle<()>>,
    pub(crate) debug: u8,
}

impl FileWriter {
    pub fn new(config: FileWriterConfig, stop: Arc<AtomicBool>) -> Result<Self, LoggingError> {
        let config = Arc::new(RwLock::new(config));
        let (tx, rx) = bounded(QUEUE_CAPACITY);
        let (sync_tx, sync_rx) = bounded(1);
        Ok(Self {
            config: config.clone(),
            tx,
            sync_rx,
            thr: Some(
                thread::Builder::new()
                    .name("FileWriter".to_string())
                    .spawn(move || {
                        if let Err(err) = file_writer_thread(config, rx, stop, sync_tx) {
                            eprintln!("file_writer_thread failed: {err:?}");
                        }
                    })?,
            ),
            debug: 0,
        })
    }

    pub fn shutdown(&mut self) -> Result<(), LoggingError> {
        if let Some(thr) = self.thr.take() {
            self.tx.send(FileTypeEnum::Stop).map_err(|e| {
                LoggingError::SendCmdError(
                    "FileWriter".to_string(),
                    "STOP".to_string(),
                    e.to_string(),
                )
            })?;
            thr.join().map_err(|e| {
                LoggingError::JoinError(
                    "FileWriter".to_string(),
                    e.downcast_ref::<&str>().unwrap().to_string(),
                )
            })
        } else {
            Ok(())
        }
    }

    pub fn sync(&self, timeout: f64) -> Result<(), LoggingError> {
        self.tx.send(FileTypeEnum::Sync).map_err(|e| {
            LoggingError::SendCmdError("FileWriter".to_string(), "SYNC".to_string(), e.to_string())
        })?;
        self.sync_rx
            .recv_timeout(Duration::from_secs_f64(timeout))
            .map_err(|e| {
                LoggingError::RecvAswError(
                    "FileWriter".to_string(),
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

    pub fn set_rotate(
        &self,
        size: usize,
        backlog: usize,
        timeout: Option<Duration>,
        time: Option<SystemTime>,
        compression: Option<CompressionMethodEnum>,
    ) -> Result<(), LoggingError> {
        let mut config_write = self.config.write();
        config_write.size = size;
        config_write.backlog = backlog;
        config_write.timeout = timeout;
        config_write.time = time;
        config_write.compression = compression.unwrap_or(CompressionMethodEnum::Store);
        drop(config_write);
        self.sync(5.0)
    }

    pub fn rotate(&self) -> Result<(), LoggingError> {
        self.tx.send(FileTypeEnum::Rotate).map_err(|e| {
            LoggingError::SendError(format!(
                "Failed to rotate {:?}: {e:?}",
                self.config.read().path
            ))
        })
    }

    #[inline]
    pub fn send(&self, level: u8, domain: String, message: String) -> Result<(), LoggingError> {
        self.tx
            .send(FileTypeEnum::Message((level, domain, message)))
            .map_err(|e| {
                LoggingError::SendError(format!(
                    "FileWriter::send: Failed to send {} message: {e}",
                    level2str(level)
                ))
            })
    }
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        io::Read,
        path::PathBuf,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
        thread,
        time::Duration,
    };

    use flume::bounded;
    use parking_lot::RwLock;
    use tempfile::TempDir;
    use zip::ZipArchive;

    use super::{
        CompressionMethodEnum, FileTypeEnum, FileWriter, file_writer_thread_worker, rotate_do,
    };
    use crate::{DEBUG, FileWriterConfig, Logging, NOTSET};

    fn read_archive(path: &PathBuf) -> String {
        let file = fs::File::open(path).unwrap();
        let mut archive = ZipArchive::new(file).unwrap();
        let mut contents = String::new();
        archive
            .by_index(0)
            .unwrap()
            .read_to_string(&mut contents)
            .unwrap();
        contents
    }

    #[test]
    fn compression_method_conversions_and_config_validation() {
        assert_eq!(
            zip::CompressionMethod::from(CompressionMethodEnum::Store),
            zip::CompressionMethod::Stored
        );
        assert_eq!(
            zip::CompressionMethod::from(CompressionMethodEnum::Deflate),
            zip::CompressionMethod::Deflated
        );
        assert_eq!(
            zip::CompressionMethod::from(CompressionMethodEnum::Zstd),
            zip::CompressionMethod::Zstd
        );
        assert_eq!(
            zip::CompressionMethod::from(CompressionMethodEnum::Lzma),
            zip::CompressionMethod::Lzma
        );
        assert_eq!(CompressionMethodEnum::from(0), CompressionMethodEnum::Store);
        assert_eq!(
            CompressionMethodEnum::from(1),
            CompressionMethodEnum::Deflate
        );
        assert_eq!(CompressionMethodEnum::from(2), CompressionMethodEnum::Zstd);
        assert_eq!(CompressionMethodEnum::from(3), CompressionMethodEnum::Lzma);
        assert_eq!(
            CompressionMethodEnum::from(99),
            CompressionMethodEnum::Store
        );

        let path = PathBuf::from("file.log");
        assert!(FileWriterConfig::new(DEBUG, path.clone(), 1, 0, None, None, None).is_err());
        assert!(
            FileWriterConfig::new(
                DEBUG,
                path.clone(),
                0,
                0,
                Some(Duration::from_secs(1)),
                None,
                None
            )
            .is_err()
        );
        assert!(FileWriterConfig::new(DEBUG, path.clone(), 1, 1001, None, None, None).is_err());

        let config = FileWriterConfig::new(DEBUG, path, 0, 0, None, None, None).unwrap();
        assert!(config.to_string().contains("file.log"));
    }

    #[test]
    fn rotation_archives_contents_and_shifts_backlog() {
        let temp_dir = TempDir::with_prefix("fastlogging_rotate").unwrap();
        let path = temp_dir.path().join("rotate.log");
        fs::write(&path, "first").unwrap();
        rotate_do(&path, 3, CompressionMethodEnum::Store).unwrap();

        let first_backup = temp_dir.path().join("rotate.log.1");
        assert_eq!(read_archive(&first_backup), "first");

        fs::write(&path, "second").unwrap();
        rotate_do(&path, 3, CompressionMethodEnum::Store).unwrap();
        assert_eq!(read_archive(&temp_dir.path().join("rotate.log.2")), "first");
        assert_eq!(read_archive(&first_backup), "second");

        fs::write(&path, "compressed").unwrap();
        rotate_do(&path, 1, CompressionMethodEnum::Deflate).unwrap();
        assert_eq!(
            read_archive(&temp_dir.path().join("rotate.log.1.gz")),
            "compressed"
        );
    }

    #[test]
    fn file_writer_controls_filters_sync_rotate_and_shutdown() {
        let temp_dir = TempDir::with_prefix("fastlogging_writer_api").unwrap();
        let path = temp_dir.path().join("writer.log");
        let stop = Arc::new(AtomicBool::new(false));
        let config = FileWriterConfig::new(DEBUG, path.clone(), 0, 2, None, None, None).unwrap();
        let mut writer = FileWriter::new(config, stop).unwrap();

        assert!(writer.set_domain_filter(Some("[".into())).is_err());
        assert!(writer.set_message_filter(Some("[".into())).is_err());
        writer.set_domain_filter(Some("^allowed$".into())).unwrap();
        writer.set_message_filter(Some("^allowed$".into())).unwrap();
        writer
            .send(DEBUG, "blocked".into(), "filtered out".into())
            .unwrap();
        writer
            .send(DEBUG, "allowed".into(), "first message".into())
            .unwrap();
        writer.rotate().unwrap();
        writer.sync(1.0).unwrap();
        assert_eq!(
            read_archive(&path.with_extension("log.1")),
            "first message\n"
        );

        writer.set_message_filter(Some("^never$".into())).unwrap();
        writer
            .send(DEBUG, "allowed".into(), "filtered by message rule".into())
            .unwrap();
        writer.sync(1.0).unwrap();
        writer.set_message_filter(None).unwrap();
        writer.set_domain_filter(None).unwrap();
        writer.disable();
        writer
            .send(DEBUG, "allowed".into(), "disabled".into())
            .unwrap();
        writer.sync(1.0).unwrap();
        writer.enable();
        writer
            .send(DEBUG, "allowed".into(), "second message".into())
            .unwrap();
        writer.rotate().unwrap();
        writer.sync(1.0).unwrap();
        assert_eq!(
            read_archive(&path.with_extension("log.1")),
            "second message\n"
        );

        assert!(path.with_extension("log.1").exists());
        writer
            .set_rotate(0, 0, None, None, Some(CompressionMethodEnum::Store))
            .unwrap();

        writer.shutdown().unwrap();
        writer.shutdown().unwrap();
        assert!(
            writer
                .send(DEBUG, "domain".into(), "after shutdown".into())
                .is_err()
        );
        assert!(writer.sync(1.0).is_err());
    }

    #[test]
    fn file_writer_reports_sync_and_worker_failures() {
        let temp_dir = TempDir::with_prefix("fastlogging_writer_errors").unwrap();
        let path = temp_dir.path().join("errors.log");
        let mut writer = FileWriter::new(
            FileWriterConfig::new(DEBUG, path.clone(), 0, 0, None, None, None).unwrap(),
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap();
        writer.sync_rx = bounded(1).1;
        assert!(matches!(
            writer.sync(0.0),
            Err(crate::LoggingError::RecvAswError(_, _, _))
        ));
        writer.shutdown().unwrap();

        let mut writer = FileWriter::new(
            FileWriterConfig::new(DEBUG, path.clone(), 0, 0, None, None, None).unwrap(),
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap();
        writer.sync_rx = bounded(1).1;
        assert!(matches!(
            writer.sync(0.0),
            Err(crate::LoggingError::RecvAswError(_, _, _))
        ));
        writer.shutdown().unwrap();

        let mut writer = FileWriter::new(
            FileWriterConfig::new(DEBUG, path.clone(), 0, 0, None, None, None).unwrap(),
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap();
        let closed_tx = writer.tx.clone();
        writer.shutdown().unwrap();
        drop(closed_tx);
        assert!(writer.rotate().is_err());

        let mut writer = FileWriter::new(
            FileWriterConfig::new(DEBUG, path.clone(), 0, 0, None, None, None).unwrap(),
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap();
        let original_thread = writer.thr.take();
        drop(original_thread);
        writer.thr = Some(std::thread::spawn(|| panic!("simulated worker panic")));
        assert!(matches!(
            writer.shutdown(),
            Err(crate::LoggingError::JoinError(_, _))
        ));
    }

    #[test]
    fn worker_reacts_to_time_and_size_rotation_and_stop_messages() {
        let temp_dir = TempDir::with_prefix("fastlogging_worker_rotation").unwrap();
        let path = temp_dir.path().join("worker.log");
        fs::write(&path, "old").unwrap();
        let config = Arc::new(RwLock::new(
            FileWriterConfig::new(
                DEBUG,
                path.clone(),
                1,
                2,
                Some(Duration::from_millis(15)),
                None,
                None,
            )
            .unwrap(),
        ));
        let (tx, rx) = bounded(4);
        let (sync_tx, sync_rx) = bounded(1);
        let stop = Arc::new(AtomicBool::new(false));
        let worker = {
            let config = Arc::clone(&config);
            let stop = Arc::clone(&stop);
            std::thread::spawn(move || {
                file_writer_thread_worker(config, rx, stop, sync_tx, Duration::from_secs(1))
            })
        };

        std::thread::sleep(Duration::from_millis(25));
        assert!(path.with_extension("log.1").exists());
        tx.send(FileTypeEnum::Message((
            DEBUG,
            "domain".into(),
            "large message".into(),
        )))
        .unwrap();
        std::thread::sleep(Duration::from_millis(10));
        tx.send(FileTypeEnum::Sync).unwrap();
        sync_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert!(path.with_extension("log.1").exists());
        tx.send(FileTypeEnum::Stop).unwrap();
        worker.join().unwrap().unwrap();
    }

    #[test]
    fn worker_handles_deadline_overflow_and_rotation_failure() {
        let temp_dir = TempDir::with_prefix("fastlogging_worker_deadline").unwrap();
        let path = temp_dir.path().join("deadline.log");
        fs::write(&path, "existing").unwrap();
        let config = Arc::new(RwLock::new(
            FileWriterConfig::new(DEBUG, path.clone(), 0, 1, Some(Duration::MAX), None, None)
                .unwrap(),
        ));
        let (tx, rx) = bounded(2);
        let (sync_tx, sync_rx) = bounded(1);
        let stop = Arc::new(AtomicBool::new(false));
        let worker = {
            let config = Arc::clone(&config);
            let stop = Arc::clone(&stop);
            std::thread::spawn(move || {
                file_writer_thread_worker(config, rx, stop, sync_tx, Duration::from_secs(1))
            })
        };

        tx.send(FileTypeEnum::Sync).unwrap();
        sync_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        fs::create_dir(path.with_extension("log.1")).unwrap();
        tx.send(FileTypeEnum::Rotate).unwrap();
        tx.send(FileTypeEnum::Sync).unwrap();
        sync_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        tx.send(FileTypeEnum::Stop).unwrap();
        worker.join().unwrap().unwrap();
    }

    #[test]
    fn worker_exits_cleanly_when_its_input_is_disconnected() {
        let temp_dir = TempDir::with_prefix("fastlogging_worker_disconnect").unwrap();
        let config = Arc::new(RwLock::new(
            FileWriterConfig::new(
                DEBUG,
                temp_dir.path().join("disconnected.log"),
                0,
                0,
                None,
                None,
                None,
            )
            .unwrap(),
        ));
        let (tx, rx) = bounded(1);
        drop(tx);
        let (sync_tx, _sync_rx) = bounded(1);
        assert!(
            file_writer_thread_worker(
                config,
                rx,
                Arc::new(AtomicBool::new(false)),
                sync_tx,
                Duration::from_secs(1),
            )
            .is_ok()
        );
    }

    #[test]
    fn file() {
        let temp_dir = TempDir::with_prefix("fastlogging").unwrap();
        let log_file = temp_dir.path().join("file.log");
        let mut logging = Logging::new(
            NOTSET,
            "root",
            Some(vec![
                FileWriterConfig::new(DEBUG, log_file.clone(), 0, 0, None, None, None)
                    .unwrap()
                    .into(),
            ]),
            None,
            None,
        )
        .unwrap();
        logging.trace("Trace Message".to_string()).unwrap();
        logging.info("Info Message".to_string()).unwrap();
        logging.success("Success Message".to_string()).unwrap();
        logging.warning("Warning Message".to_string()).unwrap();
        logging.error("Error Message".to_string()).unwrap();
        logging.fatal("Fatal Message".to_string()).unwrap();
        logging.shutdown(false).unwrap();
        let _log_text = std::fs::read_to_string(&log_file).unwrap();
        temp_dir.close().unwrap();
    }

    #[test]
    fn default_rotation_timeout_can_expire_repeatedly_without_panicking() {
        let temp_dir = TempDir::with_prefix("fastlogging").unwrap();
        let config = Arc::new(RwLock::new(
            FileWriterConfig::new(
                DEBUG,
                temp_dir.path().join("file.log"),
                1,
                1,
                None,
                None,
                None,
            )
            .unwrap(),
        ));
        let (tx, rx) = bounded(1);
        let (sync_tx, sync_rx) = bounded(1);
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop);
        let worker = thread::spawn(move || {
            file_writer_thread_worker(config, rx, worker_stop, sync_tx, Duration::from_millis(10))
        });

        tx.send(super::FileTypeEnum::Sync).unwrap();
        sync_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        thread::sleep(Duration::from_millis(35));
        tx.send(super::FileTypeEnum::Sync).unwrap();
        sync_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        stop.store(true, Ordering::Relaxed);

        worker.join().unwrap().unwrap();
    }
}
