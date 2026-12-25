mod auto_backup;
mod dedupe;

use anyhow::{Context, bail};
use clap::{Parser, Subcommand};
use fs2::FileExt;
use memnest::hook::HookFormat;
use memnest::models::{ChunkType, Importance, MemoryChunk, Metadata};
use memnest::{MemorySystem, config::Config};
use serde::Deserialize;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tracing::info;

#[derive(Parser, Debug)]
#[command(name = "memnest")]
#[command(version)]
#[command(about = "Persistent memory for AI coding agents")]
struct Cli {
    #[arg(long, default_value = "3111")]
    port: u16,

    #[arg(long, default_value = "127.0.0.1")]
    host: String,

    /// Deprecated no-op, accepted so existing service files keep starting.
    #[arg(long, hide = true)]
    viewer_port: Option<u16>,

    #[command(subcommand)]
    command: Option<CliCommand>,

    #[arg(long)]
    mcp: bool,

    #[arg(long)]
    data_dir: Option<String>,

    #[arg(long)]
    import_jsonl: Option<String>,

    #[arg(long)]
    doctor: bool,

    #[arg(long)]
    warmup_embedding: bool,

    #[arg(long)]
    backup_dir: Option<String>,

    #[arg(long)]
    restore_dir: Option<String>,

    #[arg(long)]
    force: bool,
}

#[derive(Subcommand, Debug)]
enum CliCommand {
    /// Search past conversations without a server or model. Try: memnest search --demo
    Search(memnest::watch::search::Args),
    /// Save selected working-file fingerprints or compare them on demand. Never checks solution correctness.
    Evidence {
        /// Local Memnest URL; defaults to MEMNEST_URL, then http://127.0.0.1:3111.
        #[arg(long)]
        url: Option<String>,
        /// Explicit workspace directory; defaults to the current directory.
        #[arg(long)]
        cwd: Option<PathBuf>,
        #[command(subcommand)]
        command: memnest::code_evidence::Command,
    },
    /// Report the running version, whether the local service is reachable, and where it stores data.
    Status {
        /// Read-only HTTP health and MCP capability checks (5 second total budget).
        #[arg(long)]
        diagnose: bool,
    },
    /// Answer a host's prompt hook with task cards, without a per-host extension.
    /// Reads the hook payload on stdin and writes the reply on stdout; never
    /// fails, so it cannot block a prompt.
    Hook {
        /// Address of the running service. Defaults to MEMNEST_URL, then http://127.0.0.1:3111.
        #[arg(long)]
        url: Option<String>,
        /// Reply shape. `auto` reads it from the payload.
        #[arg(long, value_enum, default_value_t = HookFormat::Auto)]
        format: HookFormat,
        /// Give up on the service after this long and inject nothing.
        #[arg(long, default_value_t = 2000)]
        timeout_ms: u64,
        /// Accepted and ignored: automatic recall was removed in 0.7.0, so every
        /// hook is task cards only. Kept so existing hook commands keep working.
        #[arg(long, hide = true)]
        no_recall: bool,
    },
    /// Find conversation turns stored more than once: re-reads of one transcript
    /// entry, and Claude Code's copies of pi turns. Only previews by default.
    Dedupe {
        /// Move the copies to the trash and rebuild the indexes. Stop the service first.
        #[arg(long)]
        apply: bool,
    },
    /// Print portable watcher positions as v2 JSON; no running server or memory DB is needed.
    WatchExport,
    /// Follow local session transcripts and store new turns automatically, so
    /// any host that writes one gets AutoLog without an extension.
    Watch {
        /// Address of the running service. Defaults to MEMNEST_URL, then http://127.0.0.1:3111.
        #[arg(long)]
        url: Option<String>,
        /// Transcript directory to follow. Repeatable; defaults to the known
        /// Claude Code, pi, and Codex locations.
        #[arg(long = "path")]
        paths: Vec<String>,
        /// Exit after one pass; with --backfill, replay all selected history without changing watch cursors.
        #[arg(long)]
        once: bool,
        /// Seconds between checks of the files in use, and between full listings where the system reports no changes.
        #[arg(long, default_value_t = 5)]
        interval: u64,
        /// Read new files from the start. With --once, replay even previously tracked files (explicit absolute --path required).
        #[arg(long)]
        backfill: bool,
        /// Preview eligible history without HTTP requests or state changes (not a DB coverage audit).
        #[arg(long, requires_all = ["backfill", "once"])]
        dry_run: bool,
    },
}

#[derive(Debug, Deserialize)]
struct ImportRecord {
    id: Option<String>,
    project: Option<String>,
    document: Option<String>,
    text: Option<String>,
    embedding: Option<Vec<f32>>,
    metadata: Option<Metadata>,
    created_at: Option<String>,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // The store, its indexes, backups, and watcher state hold conversation text.
    // SAFETY: umask(2) only swaps the process file-mode mask and cannot fail.
    #[cfg(unix)]
    unsafe {
        libc::umask(0o077);
    }
    // The shipped services set RUST_LOG=info. Respect all custom directives,
    // including an explicit `info,tantivy=info` when debugging indexing.
    let filter = match std::env::var("RUST_LOG").as_deref() {
        Ok("info") => tracing_subscriber::EnvFilter::new("info,tantivy=warn"),
        _ => tracing_subscriber::EnvFilter::from_default_env(),
    };
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(filter)
        .init();

    let cli = Cli::parse();
    // `memnest status | head` closes the pipe early. The server keeps ignoring
    // the signal, or a client that hangs up would end it.
    // SAFETY: restores the default action before any other thread writes.
    #[cfg(unix)]
    if matches!(
        cli.command,
        Some(CliCommand::Search(_) | CliCommand::Status { .. })
    ) {
        unsafe {
            libc::signal(libc::SIGPIPE, libc::SIG_DFL);
        }
    }

    let mut config = Config {
        api_port: cli.port,
        api_host: cli.host.clone(),
        ..Default::default()
    };
    if cli.viewer_port.is_some() {
        eprintln!(
            "warning: --viewer-port is a deprecated no-op; every endpoint is served on --port ({})",
            cli.port
        );
    }
    if let Some(dir) = cli.data_dir {
        config.data_dir = PathBuf::from(dir);
    }

    if let Some(command) = &cli.command {
        match command {
            CliCommand::Search(args) => memnest::watch::search::run(args).await?,
            CliCommand::Evidence { url, cwd, command } => {
                let report =
                    memnest::code_evidence::run(command, url.as_deref(), cwd.as_deref()).await?;
                println!("{}", serde_json::to_string(&report)?);
            }
            // Runs on every prompt, so it stays off the paths that probe the
            // service, open the data directory, or load the embedder.
            CliCommand::Hook {
                url,
                format,
                timeout_ms,
                no_recall: _,
            } => {
                memnest::hook::run(url.as_deref(), *format, *timeout_ms).await;
            }
            // Talks to the service over HTTP like any other adapter, so it also
            // stays off the paths that open the data directory.
            CliCommand::WatchExport => {
                std::io::Write::write_all(
                    &mut std::io::stdout().lock(),
                    &memnest::watch::export_cursors(&config.data_dir)?,
                )?;
            }
            CliCommand::Dedupe { apply } => dedupe::run(config, *apply).await?,
            CliCommand::Watch {
                url,
                paths,
                once,
                interval,
                backfill,
                dry_run,
            } => {
                if *once && *backfill {
                    let report =
                        memnest::watch::import_history(url.as_deref(), paths, *dry_run).await?;
                    println!("{report}");
                } else {
                    memnest::watch::run(
                        url.as_deref(),
                        paths,
                        &config.data_dir,
                        *once,
                        *interval,
                        *backfill,
                    )
                    .await?;
                }
            }
            CliCommand::Status { diagnose } => {
                if *diagnose {
                    let host = if matches!(config.api_host.as_str(), "0.0.0.0" | "::") {
                        "localhost"
                    } else {
                        &config.api_host
                    };
                    let base = format!(
                        "http://{}:{}",
                        canonical_display_host(host),
                        config.api_port
                    );
                    let code = memnest::doctor::diagnose_service(&base).await;
                    println!(
                        "local capture: not inspected; use `status` with the watcher's --data-dir for its local heartbeat"
                    );
                    std::process::exit(code);
                }
                let host = canonical_display_host(&config.api_host);
                let state = service_state(&format!("http://{host}:{}", config.api_port)).await;
                println!("memnest v{}", env!("CARGO_PKG_VERSION"));
                // Report the address that was probed. "not reachable" alone is
                // ambiguous once --host or --port move the service.
                println!("service: {} at {}:{}", state, host, config.api_port);
                println!(
                    "{}",
                    memnest::watch::status_message(&config.data_dir, chrono::Utc::now())
                );
                println!("data dir: {}", config.data_dir.display());
                println!("{}", auto_backup::status(&config.data_dir));
            }
        }
        return Ok(());
    }

    if let Some(path) = cli.backup_dir.as_deref() {
        backup_data_dir(&config.data_dir, Path::new(path), false)?;
        println!(
            "backup complete: {} -> {}",
            config.data_dir.display(),
            Path::new(path).display()
        );
        if let Some(warning) = backup_key_warning(Path::new(path)) {
            eprintln!("{warning}");
        }
        return Ok(());
    }

    if let Some(path) = cli.restore_dir.as_deref() {
        restore_data_dir(Path::new(path), &config.data_dir, cli.force)?;
        println!(
            "restore complete: {} -> {}",
            Path::new(path).display(),
            config.data_dir.display()
        );
        return Ok(());
    }

    if cli.warmup_embedding {
        let system = MemorySystem::new(config.clone()).await?;
        let _ = system
            .embedder
            .encode_document("memnest embedding warmup")?;
        println!(
            "embedding warmup complete: model={}, data_dir={}",
            config.embed_model,
            config.data_dir.display()
        );
        return Ok(());
    }

    if cli.doctor {
        println!("memnest doctor v{}", env!("CARGO_PKG_VERSION"));
        println!("  data dir: {:?}", config.data_dir);
        println!();
        let checks = memnest::doctor::run(&config).await?;
        let exit_code = memnest::doctor::print_report(&checks);
        std::process::exit(exit_code);
    }

    if !cli.mcp && cli.import_jsonl.is_none() {
        enforce_bind_safety(&config.api_host)?;
    }

    info!("Starting memnest v{}", env!("CARGO_PKG_VERSION"));
    info!("Data dir: {:?}", config.data_dir);

    let system = Arc::new(tokio::sync::RwLock::new(
        MemorySystem::new(config.clone()).await?,
    ));

    if let Some(path) = cli.import_jsonl.as_deref() {
        let imported_memories = import_jsonl(system.clone(), path).await?;
        println!("imported {} memories", imported_memories);
        return Ok(());
    }

    if cli.mcp {
        info!("MCP stdio server enabled");
        auto_backup::spawn(system.clone());
        memnest::server::mcp::run_stdio(system.clone()).await?;
        return Ok(());
    }

    // Kick off lifecycle pruning for expiring filtered data and trash GC.
    // Conversation AutoLog is retained until explicitly deleted.
    if config.enable_lifecycle {
        memnest::lifecycle::spawn_periodic_lifecycle(system.clone());
    } else {
        info!("lifecycle prune loop disabled (enable_lifecycle=false)");
    }

    // Start API server
    let app = memnest::server::create_router(system.clone());
    let addr = format!("{}:{}", config.api_host, config.api_port);
    info!("API server starting on http://{}", addr);

    let listener = tokio::net::TcpListener::bind(&addr).await?;
    auto_backup::spawn(system.clone());
    let server = axum::serve(listener, app);

    info!("memnest ready");

    tokio::select! {
        result = server => {
            result?;
        }
        _ = shutdown_signal() => {
            info!("received shutdown signal, saving indexes...");
            let sys = system.read().await;
            if let Err(e) = sys.save().await {
                tracing::error!("failed to save indexes: {}", e);
            } else {
                info!("indexes saved successfully");
            }
        }
    }

    Ok(())
}

#[cfg(unix)]
async fn shutdown_signal() {
    let ctrl_c = tokio::signal::ctrl_c();
    let terminate = async {
        if let Ok(mut signal) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            signal.recv().await;
        } else {
            std::future::pending::<()>().await;
        }
    };

    tokio::select! {
        _ = ctrl_c => {}
        _ = terminate => {}
    }
}

#[cfg(not(unix))]
async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
}

fn canonical_display_host(host: &str) -> String {
    if matches!(host, "127.0.0.1" | "0.0.0.0" | "::" | "::1") {
        "localhost".to_string()
    } else if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host.to_string()
    }
}

/// Asks the service itself. An open port alone may belong to another program.
async fn service_state(base: &str) -> &'static str {
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(2))
        .build();
    let Ok(client) = client else {
        return "not checked";
    };
    let response = match client.get(format!("{base}/health")).send().await {
        Ok(response) => response,
        Err(error) if error.is_connect() => return "not reachable",
        Err(_) => return "WARNING: something answers, but not memnest,",
    };
    // With a token or a policy, /health may answer 401. That is memnest too.
    if response.status() == reqwest::StatusCode::UNAUTHORIZED {
        return "reachable";
    }
    match response.json::<serde_json::Value>().await {
        Ok(health) if health.get("embed_model").is_some() => "reachable",
        _ => "WARNING: another program uses the port",
    }
}

fn bind_is_safe(host: &str, token: Option<String>) -> bool {
    matches!(host, "127.0.0.1" | "localhost" | "::1")
        || memnest::server::normalize_token(token).is_some()
}

fn enforce_bind_safety(host: &str) -> anyhow::Result<()> {
    if bind_is_safe(host, std::env::var("MEMNEST_TOKEN").ok())
        || memnest::access::AccessControl::load()?.enabled()
    {
        return Ok(());
    }
    bail!(
        "refusing to bind to {host} without authentication; set MEMNEST_TOKEN or bind to 127.0.0.1"
    )
}

fn backup_data_dir(source: &Path, target: &Path, automatic: bool) -> anyhow::Result<()> {
    validate_source_target(source, target)?;
    if target.exists() {
        bail!("backup target already exists: {}", target.display());
    }
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)?;
    let staging = sibling_temp_path(target, "backup-staging");
    create_private_dir(&staging)?;
    let result = (|| -> anyhow::Result<()> {
        if automatic {
            private_file(&staging.join(AUTO_MARKER))?;
        }
        create_consistent_snapshot(source, &staging)?;
        validate_backup_dir(&staging)?;
        if automatic {
            pack_database(&staging)?;
        }
        #[cfg(unix)]
        std::fs::File::open(&staging)?.sync_all()?;
        std::fs::rename(&staging, target)?;
        #[cfg(unix)]
        std::fs::File::open(parent)?.sync_all()?;
        Ok(())
    })();
    if staging.exists() {
        let _ = std::fs::remove_dir_all(&staging);
    }
    result.with_context(|| format!("failed to backup {}", source.display()))
}

/// Daily backups keep the database compressed. The plain copy goes only after the
/// compressed one has been read back and matches it byte for byte.
fn pack_database(backup: &Path) -> anyhow::Result<()> {
    let plain = backup.join("memory.db");
    let packed = backup.join(PACKED_DB);
    let mut encoder = zstd::Encoder::new(private_file(&packed)?, 3)?;
    encoder.include_checksum(true)?;
    std::io::copy(&mut std::fs::File::open(&plain)?, &mut encoder)?;
    encoder.finish()?.sync_all()?;
    let unpacked = zstd::Decoder::new(std::fs::File::open(&packed)?)?;
    if !same_bytes(std::fs::File::open(&plain)?, unpacked)? {
        bail!("compressed backup does not match the database");
    }
    std::fs::remove_file(plain)?;
    Ok(())
}

/// The key stays in the backup so a restore can still open the vault. Anyone who
/// reads the backup can then decrypt the stored secrets, so say so once.
fn backup_key_warning(backup: &Path) -> Option<String> {
    backup.join("master.key").is_file().then(|| {
        format!(
            "warning: this backup contains the vault key ({}); store the backup like a password",
            backup.join("master.key").display()
        )
    })
}

fn restore_data_dir(source: &Path, target: &Path, force: bool) -> anyhow::Result<()> {
    let normalized: std::path::PathBuf = target.components().collect();
    let target = normalized.as_path();
    validate_source_target(source, target)?;
    if target.symlink_metadata().is_ok_and(|m| m.is_symlink()) {
        bail!("use the real directory, not a symlink, as the restore target");
    }
    if target.exists() && !target.is_dir() {
        bail!("data directory is not a directory: {}", target.display());
    }
    if target.exists()
        && std::fs::read_dir(target)
            .with_context(|| format!("cannot read data directory {}", target.display()))?
            .next()
            .is_some()
        && !force
    {
        bail!(
            "data directory is not empty: {}; pass --force to replace it",
            target.display()
        );
    }

    let _target_lock = memnest::acquire_writer_lock(target)
        .context("cannot restore while another memnest writer is active")?;
    let _watch_lock = memnest::acquire_watch_lock(target)
        .context("stop the watcher before restoring its cursor database")?;
    let _legacy_target_lock = acquire_legacy_writer_lock(target)?;
    let staging = sibling_temp_path(target, "restore-staging");
    create_private_dir(&staging)?;
    if let Err(error) =
        create_consistent_snapshot(source, &staging).and_then(|_| validate_backup_dir(&staging))
    {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(error)
            .with_context(|| format!("failed to stage restore from {}", source.display()));
    }

    let previous = sibling_temp_path(target, "restore-previous");
    let had_target = target.exists();
    if had_target {
        std::fs::rename(target, &previous)?;
    }
    if let Err(error) = std::fs::rename(&staging, target) {
        if had_target {
            let _ = std::fs::rename(&previous, target);
        }
        let _ = std::fs::remove_dir_all(&staging);
        return Err(error).context("failed to install staged restore");
    }
    if had_target {
        std::fs::remove_dir_all(previous)?;
    }
    Ok(())
}

fn acquire_legacy_writer_lock(target: &Path) -> anyhow::Result<Option<std::fs::File>> {
    let path = target.join(".writer.lock");
    if !path.exists() {
        return Ok(None);
    }
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)?;
    lock.try_lock_exclusive()
        .context("cannot restore while a legacy memnest writer is active")?;
    Ok(Some(lock))
}

/// Backups hold the plaintext store, so they stay owner-only like the data dir.
fn create_private_dir(path: &Path) -> anyhow::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    Ok(builder.create(path)?)
}

fn private_file(path: &Path) -> anyhow::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    Ok(options.open(path)?)
}

const AUTO_MARKER: &str = ".memnest-daily-backup";
const PACKED_DB: &str = "memory.db.zst";

fn rebuildable(name: &str) -> bool {
    matches!(name, "vectors" | "text_index" | "models")
        || name.starts_with(".vectors.")
        || name.starts_with(".text_index.")
}

fn create_consistent_snapshot(source: &Path, target: &Path) -> anyhow::Result<()> {
    if source.join("watch-cursors.db").exists() && !source.join("watch-state.json").is_file() {
        bail!("cannot back up a cursor database without its watch header");
    }
    for entry in
        std::fs::read_dir(source).with_context(|| format!("failed to read {}", source.display()))?
    {
        let entry = entry?;
        let name = entry.file_name();
        let name_text = name.to_string_lossy();
        if name_text == "watch-state.json" {
            if entry.file_type()?.is_symlink() {
                bail!("refusing to back up symlinked watch state");
            }
            let mut state = private_file(&target.join("watch-state.json"))?;
            state.write_all(&memnest::watch::export_cursors(source)?)?;
            state.sync_all()?;
            continue;
        }
        if matches!(
            name_text.as_ref(),
            "watch-state.json.tmp"
                | "watch-cursors.db"
                | "watch-cursors.db-journal"
                | "watch-cursors.db-wal"
                | "watch-cursors.db-shm"
                | "memory.db"
                | "memory.db-wal"
                | "memory.db-shm"
                | "memory.db-journal"
                | PACKED_DB
                | AUTO_MARKER
                | ".writer.lock"
        ) || rebuildable(&name_text)
        {
            continue;
        }
        copy_entry(&entry.path(), &target.join(name))?;
    }

    let destination = target.join("memory.db");
    let packed = source.join(PACKED_DB);
    if packed.is_file() {
        let mut copy = private_file(&destination)?;
        std::io::copy(
            &mut zstd::Decoder::new(std::fs::File::open(&packed)?)?,
            &mut copy,
        )
        .with_context(|| format!("failed to unpack {}", packed.display()))?;
        copy.sync_all()?;
        return Ok(());
    }
    let database = source.join("memory.db");
    if !database.is_file() {
        bail!("backup source has no memory.db: {}", source.display());
    }
    // VACUUM INTO accepts an existing empty file, which keeps it 0600 instead of 0644.
    private_file(&destination)?;
    let connection = rusqlite::Connection::open_with_flags(
        &database,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
    )?;
    connection.execute(
        "VACUUM INTO ?1",
        rusqlite::params![destination.to_string_lossy().as_ref()],
    )?;
    Ok(())
}

fn copy_entry(source: &Path, target: &Path) -> anyhow::Result<()> {
    let metadata = std::fs::symlink_metadata(source)?;
    if metadata.file_type().is_symlink() {
        bail!(
            "refusing to copy symlink in data directory: {}",
            source.display()
        );
    }
    if metadata.is_dir() {
        create_private_dir(target)?;
        for entry in std::fs::read_dir(source)? {
            let entry = entry?;
            copy_entry(&entry.path(), &target.join(entry.file_name()))?;
        }
    } else if metadata.is_file() {
        // fs::copy would restore the source file's possibly permissive mode.
        let mut copy = private_file(target)?;
        std::io::copy(&mut std::fs::File::open(source)?, &mut copy)?;
        copy.sync_all()?;
    }
    Ok(())
}

fn same_bytes(left: impl std::io::Read, right: impl std::io::Read) -> std::io::Result<bool> {
    let mut left = BufReader::with_capacity(1 << 20, left);
    let mut right = BufReader::with_capacity(1 << 20, right);
    loop {
        let (a, b) = (left.fill_buf()?, right.fill_buf()?);
        let count = a.len().min(b.len());
        if a[..count] != b[..count] {
            return Ok(false);
        }
        if count == 0 {
            return Ok(a.len() == b.len());
        }
        left.consume(count);
        right.consume(count);
    }
}

fn validate_backup_dir(path: &Path) -> anyhow::Result<()> {
    let database = path.join("memory.db");
    let connection = rusqlite::Connection::open_with_flags(
        &database,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    let check: String = connection.query_row("PRAGMA quick_check", [], |row| row.get(0))?;
    if check != "ok" {
        bail!("SQLite quick_check failed: {check}");
    }

    let mut encrypted = Vec::new();
    if sqlite_table_exists(&connection, "secrets")? {
        let mut stmt = connection.prepare("SELECT key, value FROM secrets")?;
        let rows = stmt.query_map([], |row| {
            let key: String = row.get(0)?;
            let value: String = row.get(1)?;
            Ok((format!("secret:{key}"), value))
        })?;
        encrypted.extend(rows.collect::<rusqlite::Result<Vec<_>>>()?);
    }
    if !encrypted.is_empty() {
        let key = std::env::var("MEMNEST_MASTER_KEY")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .map(|value| value.trim().to_string())
            .or_else(|| std::fs::read_to_string(path.join("master.key")).ok())
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
            .ok_or_else(|| anyhow::anyhow!("backup contains vault rows but no master key"))?;
        memnest::crypto::validate_ciphertexts(&key, &encrypted)?;
    }
    Ok(())
}

fn sqlite_table_exists(connection: &rusqlite::Connection, table: &str) -> anyhow::Result<bool> {
    Ok(connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)",
        rusqlite::params![table],
        |row| row.get(0),
    )?)
}

fn validate_source_target(source: &Path, target: &Path) -> anyhow::Result<()> {
    if !source.is_dir() {
        bail!("data directory does not exist: {}", source.display());
    }
    let source = canonical_candidate(source)?;
    let target = canonical_candidate(target)?;
    if source.starts_with(&target) || target.starts_with(&source) {
        bail!(
            "source and target directories must not overlap: {} and {}",
            source.display(),
            target.display()
        );
    }
    Ok(())
}

fn canonical_candidate(path: &Path) -> anyhow::Result<PathBuf> {
    let mut cursor = path;
    let mut tail = Vec::new();
    while !cursor.exists() {
        let name = cursor
            .file_name()
            .ok_or_else(|| anyhow::anyhow!("cannot resolve path {}", path.display()))?;
        tail.push(name.to_os_string());
        cursor = cursor
            .parent()
            .ok_or_else(|| anyhow::anyhow!("cannot resolve path {}", path.display()))?;
    }
    let mut resolved = std::fs::canonicalize(cursor)?;
    for part in tail.iter().rev() {
        resolved.push(part);
    }
    Ok(resolved)
}

fn sibling_temp_path(path: &Path, label: &str) -> PathBuf {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let name = path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("memnest");
    parent.join(format!(".{name}.{label}-{}", uuid::Uuid::new_v4().simple()))
}

async fn import_jsonl(
    system: Arc<tokio::sync::RwLock<MemorySystem>>,
    path: &str,
) -> anyhow::Result<usize> {
    let file = std::fs::File::open(path)?;
    let reader = BufReader::new(file);
    let sys = system.read().await;
    let mut count = 0usize;

    for line in reader.lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let rec: ImportRecord = serde_json::from_str(&line)?;
        let document =
            memnest::redaction::redact_text(&rec.document.or(rec.text).unwrap_or_default());
        if document.trim().is_empty() {
            continue;
        }
        let project = rec.project.unwrap_or_else(|| "default".to_string());
        let id = rec.id.unwrap_or_else(|| {
            format!(
                "import_{}",
                &uuid::Uuid::new_v4().to_string().replace('-', "")[..16]
            )
        });
        let created_at = parse_import_timestamp(rec.created_at.as_deref());
        // A vector of another dimension would leave the index unable to rebuild.
        let embedding = match rec.embedding {
            Some(v) if v.len() == sys.embedder.dim() => Some(v),
            _ => Some(sys.embedder.encode_document(&document)?),
        };
        let mut metadata = rec.metadata.unwrap_or(Metadata {
            chunk_type: ChunkType::AutoLog,
            importance: Importance::Log,
            ..Default::default()
        });
        metadata.raw_chunk = None;
        let chunk = MemoryChunk {
            id: id.clone(),
            project: project.clone(),
            document,
            embedding,
            metadata,
            created_at,
            updated_at: created_at,
        };
        sys.db.write().await.insert_chunk(&chunk)?;
        count += 1;
    }
    sys.sync_pending_indexes().await?;
    Ok(count)
}

fn parse_import_timestamp(value: Option<&str>) -> chrono::DateTime<chrono::Utc> {
    let Some(value) = value.map(str::trim).filter(|value| !value.is_empty()) else {
        return chrono::Utc::now();
    };

    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(value) {
        return dt.with_timezone(&chrono::Utc);
    }
    if let Ok(dt) = chrono::NaiveDateTime::parse_from_str(value, "%Y-%m-%dT%H:%M:%S%.f") {
        return dt.and_utc();
    }
    if let Ok(dt) = chrono::NaiveDateTime::parse_from_str(value, "%Y-%m-%d %H:%M:%S") {
        return dt.and_utc();
    }
    if let Ok(dt) = chrono::NaiveDateTime::parse_from_str(value, "%Y-%m-%d %H:%M") {
        return dt.and_utc();
    }
    chrono::Utc::now()
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn write_test_database(path: &Path, value: &str) {
        std::fs::create_dir_all(path).unwrap();
        let connection = rusqlite::Connection::open(path.join("memory.db")).unwrap();
        connection
            .execute_batch("CREATE TABLE marker (value TEXT NOT NULL);")
            .unwrap();
        connection
            .execute(
                "INSERT INTO marker (value) VALUES (?1)",
                rusqlite::params![value],
            )
            .unwrap();
    }

    pub(super) fn read_test_marker(path: &Path) -> String {
        rusqlite::Connection::open(path.join("memory.db"))
            .unwrap()
            .query_row("SELECT value FROM marker", [], |row| row.get(0))
            .unwrap()
    }

    #[test]
    fn backup_rejects_overlaps_and_omits_rebuildable_indexes() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("data");
        write_test_database(&source, "source");
        std::fs::create_dir_all(source.join("vectors")).unwrap();
        std::fs::write(source.join("vectors/index.hnsw"), "derived").unwrap();

        assert!(backup_data_dir(&source, &source.join("nested-backup"), false).is_err());
        let backup = temp.path().join("backup");
        backup_data_dir(&source, &backup, false).unwrap();
        assert_eq!(read_test_marker(&backup), "source");
        assert!(!backup.join("vectors").exists());
        assert!(backup_key_warning(&backup).is_none());
        let watcher = memnest::acquire_watch_lock(&source).unwrap();
        assert!(
            restore_data_dir(&backup, &source, true)
                .unwrap_err()
                .to_string()
                .contains("stop the watcher")
        );
        drop(watcher);
        std::fs::write(source.join("master.key"), "key").unwrap();
        let keyed = temp.path().join("keyed-backup");
        backup_data_dir(&source, &keyed, false).unwrap();
        assert!(
            backup_key_warning(&keyed)
                .unwrap()
                .contains("store the backup like a password")
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&backup), 0o700);
            assert_eq!(mode(&backup.join("memory.db")), 0o600);
            assert_eq!(mode(&keyed.join("master.key")), 0o600);
        }
    }

    #[test]
    fn failed_restore_keeps_existing_target_and_valid_restore_swaps_it() {
        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join("target");
        write_test_database(&target, "old");
        let invalid = temp.path().join("invalid");
        std::fs::create_dir_all(&invalid).unwrap();
        std::fs::write(invalid.join("memory.db"), "not sqlite").unwrap();

        assert!(restore_data_dir(&invalid, &target, true).is_err());
        assert_eq!(read_test_marker(&target), "old");

        let source = temp.path().join("source");
        write_test_database(&source, "new");
        let active_writer = memnest::acquire_writer_lock(&target).unwrap();
        assert!(restore_data_dir(&source, &target, true).is_err());
        assert_eq!(read_test_marker(&target), "old");
        drop(active_writer);
        assert!(restore_data_dir(&source, &target, false).is_err());
        restore_data_dir(&source, &target, true).unwrap();
        assert_eq!(read_test_marker(&target), "new");
    }

    #[test]
    fn history_preview_requires_one_shot_backfill() {
        assert!(Cli::try_parse_from(["memnest", "watch", "--dry-run"]).is_err());
        assert!(Cli::try_parse_from(["memnest", "watch", "--backfill", "--dry-run"]).is_err());
        assert!(
            Cli::try_parse_from(["memnest", "watch", "--backfill", "--once", "--dry-run"]).is_ok()
        );
    }

    #[test]
    fn display_hosts_are_safe_for_addresses() {
        assert_eq!(canonical_display_host("127.0.0.1"), "localhost");
        assert_eq!(canonical_display_host("0.0.0.0"), "localhost");
        assert_eq!(canonical_display_host("192.168.1.20"), "192.168.1.20");
        assert_eq!(canonical_display_host("2001:db8::1"), "[2001:db8::1]");
    }

    #[test]
    fn external_bind_requires_non_empty_token() {
        assert!(!bind_is_safe("0.0.0.0", None));
        assert!(!bind_is_safe("0.0.0.0", Some("   ".into())));
        assert!(bind_is_safe("0.0.0.0", Some(" token ".into())));
        assert!(bind_is_safe("127.0.0.1", None));
    }
}
