//! Rolling log file in `%LOCALAPPDATA%\icue-mqtt-bridge\logs`.

use std::path::{Path, PathBuf};

use tracing_appender::non_blocking::WorkerGuard;
use tracing_appender::rolling::{RollingFileAppender, Rotation};
use tracing_subscriber::fmt::writer::MakeWriterExt;

use crate::config::data_dir;

/// Folder that holds the log files.
pub fn log_dir() -> PathBuf {
    data_dir().join("logs")
}

/// Starts logging: one file per day, the last 14 are kept. With `console`
/// the same lines also go to stderr (CLI commands). Keep the returned guard
/// alive; dropping it flushes the file.
///
/// The level comes from `ICUE_MQTT_BRIDGE_LOG` (`trace`, `debug`, `info`,
/// `warn`, `error`), default `info`.
pub fn init(dir: &Path, console: bool) -> Option<WorkerGuard> {
    let level = match std::env::var("ICUE_MQTT_BRIDGE_LOG")
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "trace" => tracing::Level::TRACE,
        "debug" => tracing::Level::DEBUG,
        "warn" => tracing::Level::WARN,
        "error" => tracing::Level::ERROR,
        _ => tracing::Level::INFO,
    };
    let appender = std::fs::create_dir_all(dir).ok().and_then(|()| {
        RollingFileAppender::builder()
            .rotation(Rotation::DAILY)
            .filename_prefix("icue-mqtt-bridge")
            .filename_suffix("log")
            .max_log_files(14)
            .build(dir)
            .ok()
    });
    match appender {
        Some(appender) => {
            let (file, guard) = tracing_appender::non_blocking(appender);
            let builder = tracing_subscriber::fmt()
                .with_max_level(level)
                .with_ansi(false)
                .with_target(false);
            let result = if console {
                builder.with_writer(file.and(std::io::stderr)).try_init()
            } else {
                builder.with_writer(file).try_init()
            };
            result.ok().map(|()| guard)
        }
        None => {
            let _ = tracing_subscriber::fmt()
                .with_max_level(level)
                .with_ansi(false)
                .with_target(false)
                .with_writer(std::io::stderr)
                .try_init();
            None
        }
    }
}
