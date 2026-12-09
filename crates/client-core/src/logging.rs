//! Daily-rotated log files (7 kept) plus stderr, and exporting them.

use std::path::{Path, PathBuf};

use anyhow::Context;
use tracing_appender::non_blocking::WorkerGuard;
use tracing_appender::rolling::{Builder, Rotation};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

const PREFIX: &str = "plulistentogether.log";

/// `spec` is the `PLT_LOG` value; an invalid or missing one means `info`.
fn build_filter(spec: Option<&str>) -> EnvFilter {
    let filter = spec
        .and_then(|spec| EnvFilter::try_new(spec).ok())
        .unwrap_or_else(|| EnvFilter::new("info"));
    // The Discord crate warns, through `log`, every time it cannot find
    // Discord's socket; the app retries quietly, so that is not news.
    // The OAuth crate traces the authorization codes and tokens it handles,
    // so it never goes beyond `info`, whatever PLT_LOG says. Added last, so
    // that it wins over the user's own directives for these targets.
    filter
        .add_directive(
            "discord_rich_presence=off"
                .parse()
                .expect("a valid directive"),
        )
        .add_directive("librespot_oauth=info".parse().expect("a valid directive"))
}

/// Keep the returned guard alive for as long as logging should work.
/// The filter comes from `PLT_LOG` (default `info`).
pub fn init(dir: &Path) -> anyhow::Result<WorkerGuard> {
    std::fs::create_dir_all(dir)?;
    let appender = Builder::new()
        .rotation(Rotation::DAILY)
        .filename_prefix(PREFIX)
        .max_log_files(7)
        .build(dir)
        .context("creating the log file appender")?;
    let (writer, guard) = tracing_appender::non_blocking(appender);
    let filter = build_filter(std::env::var("PLT_LOG").ok().as_deref());
    tracing_subscriber::registry()
        .with(filter)
        .with(
            tracing_subscriber::fmt::layer()
                .with_ansi(false)
                .with_writer(writer),
        )
        .with(tracing_subscriber::fmt::layer().with_writer(std::io::stderr))
        .try_init()
        .map_err(|e| anyhow::anyhow!("logging already initialised: {e}"))?;
    Ok(guard)
}

/// Concatenates the log files, oldest first, into
/// `dest_dir/plulistentogether-logs-<YYYYMMDD-HHMMSS>.txt`.
pub fn export(dir: &Path, dest_dir: &Path) -> anyhow::Result<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with(PREFIX))
        })
        .collect();
    // The suffix is the date, so name order is age order.
    files.sort();
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    let dest = dest_dir.join(format!("plulistentogether-logs-{stamp}.txt"));
    let mut out = Vec::new();
    for f in files {
        out.extend(std::fs::read(&f).with_context(|| format!("reading {}", f.display()))?);
    }
    std::fs::write(&dest, out)?;
    Ok(dest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn export_concatenates_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let dest = tempfile::tempdir().unwrap();
        // Written newest first on purpose.
        std::fs::write(
            dir.path().join("plulistentogether.log.2026-12-02"),
            "SECOND\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("plulistentogether.log.2026-12-01"),
            "FIRST\n",
        )
        .unwrap();
        let out = export(dir.path(), dest.path()).unwrap();
        let text = std::fs::read_to_string(out).unwrap();
        assert!(text.find("FIRST").unwrap() < text.find("SECOND").unwrap());
    }

    #[test]
    fn oauth_trace_is_capped() {
        for spec in [
            "trace",
            "librespot_oauth=trace",
            "debug,librespot_oauth=debug",
        ] {
            let filter = build_filter(Some(spec)).to_string();
            assert!(filter.contains("librespot_oauth=info"), "{spec}: {filter}");
            assert!(
                !filter.contains("librespot_oauth=trace"),
                "{spec}: {filter}"
            );
            assert!(
                !filter.contains("librespot_oauth=debug"),
                "{spec}: {filter}"
            );
        }
        assert!(
            build_filter(None)
                .to_string()
                .contains("librespot_oauth=info")
        );
    }

    #[test]
    fn discord_library_stays_quiet() {
        // Its "pipe not found" warning would repeat every 30 s while Discord
        // is not running; whatever PLT_LOG says, it stays out of the logs.
        for spec in ["info", "debug", "plulistentogether=trace"] {
            let filter = build_filter(Some(spec)).to_string();
            assert!(filter.contains("discord_rich_presence=off"), "{filter}");
        }
        assert!(
            build_filter(None)
                .to_string()
                .contains("discord_rich_presence=off")
        );
    }
}
