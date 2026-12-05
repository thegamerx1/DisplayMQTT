use displaymqtt::{
    backend::{mock::MockBackend, Backend},
    config::{default_config_path, valid_id, Config},
    engine::{self, Engine},
    instance::InstanceGuard,
    model::Snapshot,
    mqtt::{self, RunContext},
    storage::RuntimeState,
    AppResult,
};
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

const USAGE: &str = "DisplayMQTT — Windows DDC/CI to MQTT bridge

Usage: displaymqtt [--config PATH] [--simulate] [ACTION]

Actions:
  --init           Generate/validate configuration and a stable installation ID
  --check-config   Validate an existing configuration without connecting
  --list           Enumerate monitors and read their DDC/CI state as JSON
  --forget ID      Forget a monitor locally; next agent start removes its discovery
  --help           Show this help
  --version        Show version

Default action: run the MQTT agent until Ctrl+C.
Options:
  --simulate       Explicit fake DDC backend for tests on any OS
  --simulate-offline-on-power-off
                   Simulate a monitor that loses DDC/CI after power off

Native hardware control is exclusively DDC/CI and requires Windows.
Default config: %LOCALAPPDATA%\\displaymqtt\\config.json on Windows.
";

#[derive(Default)]
struct Args {
    config: Option<PathBuf>,
    simulate: bool,
    off_disconnects: bool,
    init: bool,
    check: bool,
    list: bool,
    forget: Option<String>,
}
fn args() -> AppResult<Option<Args>> {
    let mut parsed = Args::default();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--help" | "-h" => {
                print!("{USAGE}");
                return Ok(None);
            }
            "--version" | "-V" => {
                println!("DisplayMQTT {}", env!("CARGO_PKG_VERSION"));
                return Ok(None);
            }
            "--config" => {
                parsed.config = Some(args.next().ok_or("--config requires a path")?.into())
            }
            "--simulate" => parsed.simulate = true,
            "--simulate-offline-on-power-off" => parsed.off_disconnects = true,
            "--init" => parsed.init = true,
            "--check-config" => parsed.check = true,
            "--list" => parsed.list = true,
            "--forget" => {
                parsed.forget = Some(args.next().ok_or("--forget requires a monitor ID")?)
            }
            _ => return Err(format!("Unknown argument {arg}; use --help").into()),
        }
    }
    if [
        parsed.init,
        parsed.check,
        parsed.list,
        parsed.forget.is_some(),
    ]
    .into_iter()
    .filter(|v| *v)
    .count()
        > 1
    {
        return Err("Select only one action".into());
    }
    if parsed.off_disconnects && !parsed.simulate {
        return Err("--simulate-offline-on-power-off requires --simulate".into());
    }
    Ok(Some(parsed))
}
fn backend(args: &Args) -> AppResult<Box<dyn Backend>> {
    if args.simulate {
        let mut backend = MockBackend::default();
        backend.off_disconnects = args.off_disconnects;
        return Ok(Box::new(backend));
    }
    #[cfg(windows)]
    {
        Ok(Box::new(
            displaymqtt::backend::windows::WindowsBackend::new(),
        ))
    }
    #[cfg(not(windows))]
    {
        Err(
            "Native DDC/CI requires Windows. Use --simulate explicitly for development on this OS"
                .into(),
        )
    }
}

#[tokio::main]
async fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    if let Err(error) = execute().await {
        eprintln!("DisplayMQTT: {error}");
        std::process::exit(1);
    }
}
async fn execute() -> AppResult<()> {
    let Some(args) = args()? else {
        return Ok(());
    };
    let path = match &args.config {
        Some(path) => path.clone(),
        None => default_config_path()?,
    };
    if args.check && !path.exists() {
        return Err("Configuration does not exist; use --init first".into());
    }
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| std::path::Path::new("."));
    std::fs::create_dir_all(parent)?;
    let lock_identity =
        std::fs::canonicalize(parent)?.join(path.file_name().ok_or("Invalid config path")?);
    let _config_guard = InstanceGuard::acquire(
        &parent.join("config.lock"),
        &lock_identity.to_string_lossy(),
    )?;
    let mut config = Config::load_or_create(&path)?;
    if let Some(ca) = &config.ca_certificate_path {
        if ca.is_relative() {
            config.ca_certificate_path = Some(parent.join(ca));
        }
    }
    let _identity_guard =
        InstanceGuard::acquire(&parent.join("instance.lock"), &config.instance_id)?;
    mqtt::options(&config)?; // Validate CA material even for --check-config.
    if args.init || args.check {
        println!(
            "Configuration valid: {}\nInstanceId: {}\nClient ID: {}\nTopics: {}",
            path.display(),
            config.instance_id,
            config.effective_client_id(),
            config.effective_base_topic()
        );
        return Ok(());
    }
    let state_path = parent.join("runtime-state.json");
    let mut runtime = RuntimeState::load(&state_path)?;
    if runtime
        .instance_id
        .as_ref()
        .is_some_and(|id| id != &config.instance_id)
    {
        return Err("Runtime state belongs to another InstanceId. Keep the installation identity, or use a separate config directory for a new installation".into());
    }
    runtime.instance_id = Some(config.instance_id.clone());
    if let Some(id) = &args.forget {
        if !valid_id(id) {
            return Err("Invalid monitor ID".into());
        }
        if runtime.forgotten_monitors.len() >= 512 {
            return Err("Forgotten-monitor limit reached; review runtime-state.json".into());
        }
        runtime.snapshot.monitors.remove(id);
        runtime.forgotten_monitors.insert(id.clone());
        runtime.save(&state_path)?;
        println!("Forgot {id}. Start the agent to reconcile discovery. A forgotten monitor stays ignored until its ID is removed from forgotten_monitors in runtime-state.json.");
        return Ok(());
    }
    let backend = backend(&args)?;
    let config = Arc::new(config);
    if args.list {
        let mut engine = Engine::new(backend, config, Snapshot::default());
        engine.rescan(&runtime.forgotten_monitors);
        engine.poll();
        println!("{}", serde_json::to_string_pretty(&engine.snapshot)?);
        if let Some(error) = engine.snapshot.backend_error {
            return Err(error.into());
        }
        return Ok(());
    }
    if args.simulate {
        log::warn!("SIMULATION MODE: no physical monitor is being controlled");
    }
    if runtime.snapshot.monitors.len() > config.max_monitors {
        return Err(
            "Persisted monitor count exceeds MaxMonitors; raise the limit or forget old monitors"
                .into(),
        );
    }
    let runtime = Arc::new(Mutex::new(runtime));
    let epoch = Arc::new(AtomicU64::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let worker = engine::spawn(
        config.clone(),
        backend,
        runtime.clone(),
        state_path.clone(),
        epoch.clone(),
        stop.clone(),
    );
    let (shutdown_tx, shutdown) = tokio::sync::watch::channel(false);
    let signal_stop = stop.clone();
    let signal_task = tokio::spawn(async move {
        if let Err(error) = shutdown_signal().await {
            log::error!("Cannot listen for shutdown signals: {error}");
        }
        signal_stop.store(true, Ordering::Release);
        shutdown_tx.send_replace(true);
    });
    let result = mqtt::run(RunContext {
        config,
        runtime,
        state_path,
        snapshots: worker.snapshots,
        commands: worker.commands,
        results: worker.results,
        epoch,
        stop: stop.clone(),
        shutdown,
    })
    .await;
    stop.store(true, Ordering::Release);
    signal_task.abort();
    // Native DDC/CI calls cannot be cancelled safely. Wait briefly for the owner
    // to release handles; OS process cleanup remains the fallback for a stuck driver.
    for _ in 0..10 {
        if worker.thread.is_finished() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    if worker.thread.is_finished() {
        let _ = worker.thread.join();
    } else {
        log::warn!("DDC worker remains in a native call; exiting without waiting indefinitely");
    }
    result
}

#[cfg(not(windows))]
async fn shutdown_signal() -> std::io::Result<()> {
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    tokio::select! { result = tokio::signal::ctrl_c() => result, _ = terminate.recv() => Ok(()) }
}
#[cfg(windows)]
async fn shutdown_signal() -> std::io::Result<()> {
    let mut close = tokio::signal::windows::ctrl_close()?;
    let mut shutdown = tokio::signal::windows::ctrl_shutdown()?;
    let mut interrupt = tokio::signal::windows::ctrl_break()?;
    tokio::select! { result = tokio::signal::ctrl_c() => result, _ = close.recv() => Ok(()), _ = shutdown.recv() => Ok(()), _ = interrupt.recv() => Ok(()) }
}
