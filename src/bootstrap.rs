//! The command line, and the life of the agent from its start to its exit.

use std::ffi::OsString;
use std::io;
use std::sync::Arc;
use std::time::{Duration, Instant};
use std::{env, panic, process, thread};

use fastframe_instance::{Claim, Slot};
use serde_json::json;
use tracing::level_filters::LevelFilter;
use tracing_appender::rolling::{RollingFileAppender, Rotation};
use windows::Win32::Foundation::{ERROR_INVALID_PARAMETER, WAIT_OBJECT_0};
use windows::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};
use windows::core::Owned;

use crate::config::ConfigStore;
use crate::install::APP_ID;
use crate::jobs::{JobRecord, JobStatus, Jobs};
use crate::options::Options;
use crate::pairing::Pairing;
use crate::paths::Paths;
use crate::rpc::Rpc;
use crate::server::{Server, ServerConfig};
use crate::sumatra::Sumatra;
use crate::ui::app::{self, Inbox, Services, UiEvent, UiHandle};
use crate::ui::dialogs::{self, DialogPairingUi};
use crate::updates::{Feed, Updater, apply_pending_at_startup};
use crate::{cert, install, paths, printers, strings};

const QUIT_LIMIT: Duration = Duration::from_secs(30);
const SERVER_STOP_LIMIT: Duration = Duration::from_secs(3);
/// With the limit above, less than `QUIT_LIMIT`.
const PRINT_END_LIMIT: Duration = Duration::from_secs(20);

#[derive(Debug, PartialEq)]
enum Command {
    /// Asks the running copy to quit and waits for its end.
    Quit,
    /// Removes what the agent left on the computer.
    Unregister,
    Run {
        /// Started by Windows or by the setup, not by the user.
        hidden: bool,
    },
}

fn parse(args: impl Iterator<Item = OsString>) -> Command {
    let args: Vec<_> = args.collect();
    let has = |name: &str| args.iter().any(|arg| arg == name);
    if has("--quit") {
        Command::Quit
    } else if has("--unregister") {
        Command::Unregister
    } else {
        Command::Run { hidden: has("--start-hidden") }
    }
}

/// Runs until the agent quits. The result is the exit code of the process.
pub fn main() -> i32 {
    strings::init("auto");
    match parse(env::args_os().skip(1)) {
        Command::Quit => i32::from(!quit_running_copy()),
        Command::Unregister => {
            // Not in a file: the log folder is deleted too.
            let _ = tracing_subscriber::fmt().with_writer(io::stderr).try_init();
            install::remove_registrations();
            install::unregister(&Paths::app(), &cert::untrust);
            0
        }
        Command::Run { hidden } => i32::from(!run(hidden)),
    }
}

/// True when no copy runs any more.
fn quit_running_copy() -> bool {
    // Free when no copy runs. Then this process holds the slot until it exits, right away.
    match Slot::new(APP_ID).claim("quit", |_| None) {
        Claim::First(_) => true,
        Claim::Running(pid) => pid.parse().is_ok_and(|pid| ended(pid, QUIT_LIMIT)),
        _ => false,
    }
}

/// The running copy answers another launch with its process id.
fn answer(request: &str, handle: &UiHandle) -> Option<String> {
    match request {
        "show" => handle.show(),
        "quit" => handle.quit(),
        "ping" => {}
        _ => return None,
    }
    Some(process::id().to_string())
}

/// True when the process `pid` ended within `limit`.
fn ended(pid: u32, limit: Duration) -> bool {
    unsafe {
        match OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            Ok(process) => WaitForSingleObject(*Owned::new(process), limit.as_millis() as u32) == WAIT_OBJECT_0,
            // The error for an id that no process has.
            Err(e) => e.code() == ERROR_INVALID_PARAMETER.to_hresult(),
        }
    }
}

/// False when the agent could not start.
fn run(hidden: bool) -> bool {
    // Before the request below: the running copy needs it to open its panel in front.
    dialogs::share_foreground();
    let (handle, inbox) = UiHandle::new();
    let requests = handle.clone();
    // Windows starting a second copy must not open the panel of the first.
    let claim = Slot::new(APP_ID).claim(if hidden { "ping" } else { "show" }, move |request| answer(request, &requests));
    // Held until the message is closed too: `--quit` must not take a copy that still holds its files for one that ended.
    let (_slot, result) = match claim {
        Claim::First(guard) => (Some(guard), serve(handle, inbox)),
        Claim::Unanswered if !hidden => (None, Err(strings::already_running().into())),
        _ => return true,
    };
    if let Err(e) = &result {
        tracing::error!("Could not start: {e}");
        dialogs::error(&strings::bootstrap_failed_to_start(e));
    }
    result.is_ok()
}

/// The agent itself, from the first file it reads to the end of the last print.
fn serve(handle: UiHandle, inbox: Inbox) -> Result<(), String> {
    let paths = Paths::app();
    let restricted = paths.ensure_layout().map_err(|e| format!("{}: {e}", paths.root.display()))?;
    let exe = env::current_exe().map_err(|e| e.to_string())?;
    let (options, options_warning) = Options::load(exe.parent().ok_or("no folder for the executable")?);
    strings::init(&options.language);
    log_to_file(&paths, &options.log_level);
    tracing::info!("{} {} starting", strings::APP_NAME, env!("CARGO_PKG_VERSION"));
    for warning in restricted.err().into_iter().chain(options_warning) {
        tracing::warn!("{warning}");
    }

    let store = Arc::new(ConfigStore::new(paths.config()));
    let feed = Feed::app();
    if apply_pending_at_startup(&feed, &store) {
        tracing::info!("Leaving the place to the setup of the update");
        return Ok(());
    }
    paths::clean_orphan_pdfs(&env::temp_dir());
    let cert = cert::ensure(&paths)?;
    let tray = app::tray(&handle);
    store.on_save({
        let handle = handle.clone();
        move |config| handle.config_saved(config)
    });

    let jobs = jobs(&options, &handle);
    let rpc = Rpc {
        pairing: Pairing::new(store.clone(), Arc::new(DialogPairingUi), options.pairing_refusal_cooldown, options.pairing_prompt_timeout),
        printers: Arc::new(printers::Spooler),
        jobs: jobs.clone(),
        max_pdf_bytes: options.max_message_bytes,
    };
    let config = ServerConfig {
        ports: options.port_range,
        max_message_bytes: options.max_message_bytes,
        max_connections: options.max_active_connections,
        allow_insecure_origins: options.allow_insecure_origins,
    };
    let server = Arc::new(Server::start(config, &cert, Arc::new(rpc), store.clone())?);
    let port = server.port;
    tracing::info!("Listening on wss://127.0.0.1:{port}");
    thread::spawn({
        let store = store.clone();
        // Windows may ask the user to confirm, so the server does not wait for it.
        move || cert::sync_trust(&cert, &store, &cert::trust, &cert::untrust)
    });
    let watcher = printers::watch(printers::snapshot, Duration::from_secs(2), {
        let (server, handle) = (server.clone(), handle.clone());
        move || {
            server.broadcast_to_paired("printers.changed", json!({}));
            handle.send(UiEvent::PrintersChanged);
        }
    });
    let updater = Updater::new(
        Box::new(feed),
        Arc::new(handle.clone()),
        store.clone(),
        Box::new({
            let jobs = jobs.clone();
            move || jobs.has_active()
        }),
        Box::new({
            let handle = handle.clone();
            move || handle.quit()
        }),
    );
    updater.run_loop(options.update_initial_delay, options.update_check_interval);

    let services = Services {
        port,
        jobs: jobs.clone(),
        store,
        updater,
        logs: paths.logs(),
    };
    app::run(tray, handle, inbox, services);

    tracing::info!("Quitting");
    drop(watcher);
    // The watcher held the only other reference.
    if let Some(server) = Arc::into_inner(server) {
        server.stop(SERVER_STOP_LIMIT);
    }
    let start = Instant::now();
    loop {
        // Slept once in any case: the thread of the tray icon needs a moment to remove it.
        thread::sleep(Duration::from_millis(100));
        if !jobs.has_active() {
            break;
        }
        if start.elapsed() >= PRINT_END_LIMIT {
            tracing::warn!("Some prints did not end in time");
            break;
        }
    }
    tracing::info!("Stopped");
    Ok(())
}

fn jobs(options: &Options, handle: &UiHandle) -> Arc<Jobs> {
    let engine = Sumatra { exe: paths::sumatra(), timeout: options.max_run };
    let handle = handle.clone();
    let changed = move |job: &JobRecord| {
        handle.send(UiEvent::JobsChanged);
        if job.status == JobStatus::Failed {
            let error = job.error.clone().unwrap_or_default();
            tracing::warn!("Printing on {} failed: {error}", job.printer);
            handle.send(UiEvent::JobFailed { printer: job.printer.clone(), error });
        }
    };
    Jobs::new(Arc::new(engine), env::temp_dir(), options.max_jobs_per_connection, options.max_queued_jobs, Box::new(changed))
}

/// One file per day, 14 kept. The agent also works without a log.
fn log_to_file(paths: &Paths, level: &str) {
    let file = RollingFileAppender::builder().rotation(Rotation::DAILY).filename_prefix("printagent").filename_suffix("log").max_log_files(14).build(paths.logs());
    if let Ok(file) = file {
        let _ = tracing_subscriber::fmt().with_max_level(log_level(level)).with_writer(file).try_init();
        // There is no console to read a panic on.
        panic::set_hook(Box::new(|info| tracing::error!("{info}")));
    }
}

/// The names the .NET agent accepted, so an existing `appsettings.json` keeps its meaning.
fn log_level(name: &str) -> LevelFilter {
    match name.to_ascii_lowercase().as_str() {
        "verbose" => LevelFilter::TRACE,
        "debug" => LevelFilter::DEBUG,
        "warning" => LevelFilter::WARN,
        "error" | "fatal" => LevelFilter::ERROR,
        _ => LevelFilter::INFO,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_line() {
        let parse = |args: &[&str]| parse(args.iter().map(OsString::from));
        assert_eq!(parse(&[]), Command::Run { hidden: false });
        assert_eq!(parse(&["--start-hidden"]), Command::Run { hidden: true });
        assert_eq!(parse(&["--quit"]), Command::Quit);
        assert_eq!(parse(&["--unregister"]), Command::Unregister);
        assert_eq!(parse(&["--unregister", "--quit"]), Command::Quit);
        for other in ["--Quit", "-quit", "quit", "--quit=1", "--unregister ", "/unregister", "--start-hidden2", ""] {
            assert_eq!(parse(&[other]), Command::Run { hidden: false }, "{other}");
        }
    }

    #[test]
    fn log_levels() {
        for (name, level) in [
            ("Verbose", LevelFilter::TRACE),
            ("debug", LevelFilter::DEBUG),
            ("Information", LevelFilter::INFO),
            ("Warning", LevelFilter::WARN),
            ("Error", LevelFilter::ERROR),
            ("Fatal", LevelFilter::ERROR),
            ("loud", LevelFilter::INFO),
            ("", LevelFilter::INFO),
        ] {
            assert_eq!(log_level(name), level, "{name}");
        }
    }

    #[test]
    fn the_end_of_a_process_is_seen() {
        assert!(!ended(std::process::id(), Duration::ZERO));
        let mut child = std::process::Command::new("cmd").args(["/c", "exit"]).spawn().unwrap();
        assert!(ended(child.id(), Duration::from_secs(30)));
        child.wait().unwrap();
        // Windows process ids are multiples of 4.
        assert!(ended(u32::MAX - 2, Duration::ZERO));
    }

    #[test]
    fn the_test_page_is_a_whole_pdf() {
        let pdf = include_bytes!("../assets/test-page.pdf");
        assert!(pdf.starts_with(b"%PDF-") && pdf.ends_with(b"%%EOF"));
    }
}
