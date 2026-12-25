//! One verified snapshot per UTC day, beside (never inside) the live store.
use super::{
    AUTO_MARKER, PACKED_DB, backup_data_dir, create_private_dir, private_file, rebuildable,
};
use anyhow::{Context, Result, ensure};
use chrono::{NaiveDate, Utc};
use memnest::MemorySystem;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::RwLock;

const RESERVE: u64 = 256 * 1024 * 1024;
const FAILED: &str = ".last-attempt-failed";

pub fn spawn(system: Arc<RwLock<MemorySystem>>) {
    tokio::spawn(async move {
        loop {
            // Keep the writer lock alive, but never hold an application lock
            // during VACUUM INTO. Its separate WAL reader allows writes.
            let running = system.clone();
            let result = tokio::task::spawn_blocking(move || {
                let source = running.blocking_read().config.data_dir.clone();
                run(&source, Utc::now().date_naive())
            })
            .await;
            match result {
                Ok(Ok(())) => {}
                Ok(Err(e)) => tracing::error!("automatic backup failed: {e:#}"),
                Err(e) => tracing::error!("automatic backup worker failed: {e}"),
            }
            tokio::time::sleep(std::time::Duration::from_secs(3600)).await;
        }
    });
}

fn root(source: &Path) -> Result<PathBuf> {
    let source = source.canonicalize()?;
    let mut name = source
        .file_name()
        .context("store has no parent")?
        .to_owned();
    name.push(".backups");
    let root = source.with_file_name(name);
    let meta = match root.symlink_metadata() {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(root),
        Err(e) => return Err(e.into()),
    };
    ensure!(meta.is_dir(), "{} is not a real directory", root.display());
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: geteuid only returns the process's effective user ID.
        ensure!(
            meta.uid() == unsafe { libc::geteuid() } && meta.mode() & 0o777 == 0o700,
            "{} must be owned by this user with mode 0700",
            root.display()
        );
    }
    Ok(root)
}

fn snapshots(root: &Path, cleanup: bool) -> Result<Vec<PathBuf>> {
    let mut completed = Vec::new();
    let staging =
        regex::Regex::new(r"^\.daily-[0-9]{4}-[0-9]{2}-[0-9]{2}\.backup-staging-[0-9a-f]{32}$")?;
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let path = entry.path();
        if !entry.file_type()?.is_dir()
            || !path
                .join(AUTO_MARKER)
                .symlink_metadata()
                .is_ok_and(|m| m.is_file())
        {
            continue;
        }
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if let Some(date) = name.strip_prefix("daily-")
            && date.len() == 10
            && date.parse::<NaiveDate>().is_ok()
            && [PACKED_DB, "memory.db"].iter().any(|name| {
                let database = path.join(name).symlink_metadata();
                database.is_ok_and(|m| m.is_file())
            })
        {
            completed.push(path);
        } else if cleanup && staging.is_match(&name) {
            // The writer lock excludes any in-progress automatic backup.
            fs::remove_dir_all(path)?;
        }
    }
    completed.sort();
    Ok(completed)
}

fn check_space(source: &Path, available: u64) -> Result<()> {
    let entries = walkdir::WalkDir::new(source)
        .min_depth(1)
        .into_iter()
        .filter_entry(|e| e.depth() != 1 || !rebuildable(&e.file_name().to_string_lossy()));
    // Include the WAL, exported cursor state and other files. Leave room for
    // SQLite scratch space and live writes even while all old backups remain.
    let mut needed = RESERVE;
    for entry in entries {
        needed = needed.saturating_add(entry?.metadata()?.len().saturating_mul(2));
    }
    ensure!(
        available >= needed,
        "insufficient disk space: need {needed} bytes, have {available}"
    );
    Ok(())
}

fn run(source: &Path, today: NaiveDate) -> Result<()> {
    let root = root(source)?;
    if !root.try_exists()? {
        create_private_dir(&root)?;
    }
    let failed = root.join(FAILED);
    let result = (|| {
        let mut completed = snapshots(&root, true)?;
        let target = root.join(format!("daily-{today}"));
        if !completed.contains(&target) {
            check_space(source, fs2::available_space(&root)?)?;
            backup_data_dir(source, &target, true)?;
            tracing::info!("automatic backup complete: {}", target.display());
            completed.push(target);
        }
        // Never discard a good copy to make room for an unverified one.
        let Some((latest, older)) = completed.split_last() else {
            return Ok(());
        };
        for old in older {
            // An operator may have opened a snapshot as a live store.
            if old.join("vectors").try_exists()? || old.join("text_index").try_exists()? {
                continue;
            }
            // A lost store restarts empty, and its backup is valid too.
            if packed_size(latest) < packed_size(old) / 2 {
                tracing::warn!(
                    "keeping {} until you delete it: the newest backup is less than half its size",
                    old.display()
                );
                // Without the marker it is no longer a daily copy, so the new store
                // does not replace it later, once it has grown past half.
                fs::remove_file(old.join(AUTO_MARKER))?;
                continue;
            }
            fs::remove_dir_all(old)?;
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = private_file(&failed);
    } else if failed.try_exists()? {
        fs::remove_file(failed)?;
    }
    result
}

/// 0 for a backup from before compression, which the next one always replaces.
fn packed_size(backup: &Path) -> u64 {
    fs::metadata(backup.join(PACKED_DB)).map_or(0, |m| m.len())
}

pub fn status(source: &Path) -> String {
    let report = || -> Result<String> {
        let root = root(source)?;
        let completed =
            snapshots(&root, false).with_context(|| format!("no backups at {}", root.display()))?;
        let today = root.join(format!("daily-{}", Utc::now().date_naive()));
        let state = if root.join(FAILED).try_exists()? {
            "WARNING last attempt failed; see service logs; "
        } else if !completed.contains(&today) {
            "WARNING no backup yet today; "
        } else {
            ""
        };
        let latest = match completed.last() {
            Some(path) => format!("latest: {}", path.display()),
            None => format!("no completed backup in {}", root.display()),
        };
        // Set aside by `run` when a much smaller store took over.
        let kept: String = fs::read_dir(&root)?
            .filter_map(|entry| Some(entry.ok()?.path()))
            .filter(|path| path.join(PACKED_DB).is_file() && !completed.contains(path))
            .map(|path| {
                format!(
                    "\n  kept from a larger store: {} (delete it once nothing is missing)",
                    path.display()
                )
            })
            .collect();
        Ok(format!("{state}{latest}{kept}"))
    };
    let message = report().unwrap_or_else(|e| format!("WARNING {e:#}; see service logs"));
    format!(
        "automatic backup (daily UTC, keep 1): {message}\n  Backups may contain master.key. Same-disk backups do not protect against disk failure."
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{read_test_marker, write_test_database};
    use chrono::Days;

    #[test]
    fn daily_backups_only_rotate_after_success_and_restore() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let source = temp.path().join("live");
        write_test_database(&source, "first");
        let today = Utc::now().date_naive();
        let first = today - Days::new(3);
        let root = root(&source)?;
        let oldest = root.join(format!("daily-{first}"));
        assert!(check_space(&source, RESERVE).is_err());
        run(&source, first)?;
        rusqlite::Connection::open(source.join("memory.db"))?
            .execute("UPDATE marker SET value='next'", [])?;
        run(&source, first)?;
        // Compressed, and a damaged copy is refused instead of restored.
        assert!(oldest.join(PACKED_DB).is_file() && !oldest.join("memory.db").exists());
        let unpacked = temp.path().join("unpacked");
        crate::restore_data_dir(&oldest, &unpacked, false)?;
        assert_eq!(read_test_marker(&unpacked), "first");
        assert!(!unpacked.join(PACKED_DB).exists());
        let good_copy = fs::read(oldest.join(PACKED_DB))?;
        fs::write(oldest.join(PACKED_DB), &good_copy[..good_copy.len() / 2])?;
        assert!(crate::restore_data_dir(&oldest, &unpacked, true).is_err());
        assert_eq!(read_test_marker(&unpacked), "first");
        fs::write(oldest.join(PACKED_DB), good_copy)?;
        let manual = root.join("daily-1999-01-01");
        backup_data_dir(&source, &manual, false)?;
        assert!(manual.join("memory.db").is_file());
        for days in [2, 1] {
            run(&source, today - Days::new(days))?;
        }
        let good = snapshots(&root, false)?;
        assert_eq!(good.len(), 1);
        // Simulate a failed cursor export, then a retry on the same day.
        let cursor = source.join("watch-cursors.db");
        fs::write(&cursor, [])?;
        assert!(run(&source, today).is_err());
        assert!(status(&source).contains("last attempt failed"));
        assert_eq!(snapshots(&root, false)?, good);
        fs::remove_file(cursor)?;
        run(&source, today)?;
        assert!(!status(&source).contains("WARNING"));
        assert!(!oldest.exists() && manual.exists());
        let latest = root.join(format!("daily-{today}"));
        assert_eq!(snapshots(&root, false)?.len(), 1);
        let restored = temp.path().join("restored");
        crate::restore_data_dir(&latest, &restored, false)?;
        assert_eq!(read_test_marker(&restored), "next");
        assert!(!restored.join(AUTO_MARKER).exists());
        Ok(())
    }

    #[test]
    fn a_store_that_restarted_empty_does_not_push_out_the_good_backup() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let source = temp.path().join("live");
        write_test_database(&source, "good");
        let noise: String = (0..20_000)
            .map(|_| uuid::Uuid::new_v4().to_string())
            .collect();
        let db = rusqlite::Connection::open(source.join("memory.db"))?;
        db.execute("CREATE TABLE filler (text TEXT)", [])?;
        db.execute("INSERT INTO filler VALUES (?1)", [&noise])?;
        drop(db);
        let today = Utc::now().date_naive();
        let daily = |days| {
            root(&source)
                .unwrap()
                .join(format!("daily-{}", today - Days::new(days)))
        };
        run(&source, today - Days::new(3))?;
        fs::remove_dir_all(&source)?;
        write_test_database(&source, "empty");
        for days in [2, 1, 0] {
            run(&source, today - Days::new(days))?;
        }
        assert!(daily(3).exists() && daily(0).exists());
        assert!(!daily(2).exists() && !daily(1).exists());
        let restored = temp.path().join("restored");
        crate::restore_data_dir(&daily(3), &restored, false)?;
        assert_eq!(read_test_marker(&restored), "good");
        // The new store grows past half the size. The old backup still stays.
        let db = rusqlite::Connection::open(source.join("memory.db"))?;
        db.execute("CREATE TABLE filler (text TEXT)", [])?;
        db.execute("INSERT INTO filler VALUES (?1)", [noise])?;
        drop(db);
        run(&source, today + Days::new(1))?;
        assert!(daily(3).exists() && !daily(0).exists());
        assert!(status(&source).contains(&daily(3).display().to_string()));
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn daily_backup_rejects_a_symlinked_root() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let source = temp.path().join("data");
        write_test_database(&source, "live");
        let other = temp.path().join("other");
        create_private_dir(&other)?;
        std::os::unix::fs::symlink(&other, root(&source)?)?;
        assert!(run(&source, Utc::now().date_naive()).is_err());
        assert!(fs::read_dir(&other)?.next().is_none());
        Ok(())
    }
}
