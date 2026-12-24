//! The command line, and the life of the agent from its start to its exit.

use std::ffi::OsString;
use std::io;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use std::{env, panic, process, thread};

use fastframe_autostart::START_HIDDEN;
use fastframe_instance::{Claim, Guard, Slot};
use fastframe_tray::Tray;
use serde_json::json;
use tracing::level_filters::LevelFilter;
use tracing_appender::rolling::{RollingFileAppender, Rotation};
use tracing_subscriber::fmt::writer::{BoxMakeWriter, MakeWriterExt};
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
use crate::server::Server;
use crate::sumatra::Sumatra;
use crate::ui::app::{self, Inbox, Services, UiEvent, UiHandle};
use crate::ui::dialogs::{self, DialogPairingUi};
use crate::updates::{Feed, Updater, apply_pending_at_startup};
use crate::{cert, install, paths, printers, strings};

const QUIT_LIMIT: Duration = Duration::from_secs(30);
const SERVER_STOP_LIMIT: Duration = Duration::from_secs(3);
const PRINT_END_LIMIT: Duration = Duration::from_secs(20);
// `--quit` waits for all of them.
const _: () = assert!(app::CHANGES_LIMIT.as_secs() + SERVER_STOP_LIMIT.as_secs() + PRINT_END_LIMIT.as_secs() < QUIT_LIMIT.as_secs());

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
        Command::Run { hidden: has(START_HIDDEN) }
    }
}

/// Runs until the agent quits. The result is the exit code of the process.
pub fn main() -> i32 {
    strings::init("auto");
    match parse(env::args_os().skip(1)) {
        Command::Quit => i32::from(!quit_running_copy()),
        Command::Unregister => {
            // Not in a file: the log folder is deleted too.
            let _ = tracing_subscriber::fmt().with_writer(io::stderr).log_internal_errors(false).try_init();
            install::remove_registrations();
            install::unregister(&Paths::app(), &cert::untrust);
            paths::clean_orphan_pdfs(&env::temp_dir(), Duration::ZERO);
            0
        }
        Command::Run { hidden } => i32::from(!run(hidden)),
    }
}

/// True when no copy runs any more.
fn quit_running_copy() -> bool {
    // Twice: a copy that ends during the first claim leaves it unanswered.
    for _ in 0..2 {
        // Free when no copy runs. Then this process holds the slot until it exits, right away, and a launch waits for that.
        match Slot::new(APP_ID).claim("quit", |request| reply(request, true, process::id())) {
            Claim::First(_) => return true,
            Claim::Running(pid) => return pid.parse().is_ok_and(|pid| ended(pid, QUIT_LIMIT)),
            Claim::Unanswered => {}
            _ => return false,
        }
    }
    false
}

/// Handles the request of another launch.
fn answer(request: &str, handle: &UiHandle) -> Option<String> {
    let quitting = handle.is_quitting();
    match request {
        "show" if !quitting => handle.show(),
        "quit" => handle.quit(),
        _ => {}
    }
    reply(request, quitting, process::id())
}

/// What this process answers to another launch: its id, marked when it is about to end. `None` for an unknown request.
fn reply(request: &str, quitting: bool, pid: u32) -> Option<String> {
    match request {
        "show" | "ping" if quitting => Some(format!("quitting {pid}")),
        "show" | "ping" | "quit" => Some(pid.to_string()),
        _ => None,
    }
}

/// The id of the copy that answered, when it is about to end.
fn quitting_pid(reply: &str) -> Option<u32> {
    reply.strip_prefix("quitting ")?.parse().ok()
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
    let (handle, inbox) = UiHandle::new();
    // Held until the process ends: `--quit` must not take a copy that still holds its files for one that ended.
    let _slot = match take_slot(hidden, &handle) {
        Ok(Some(guard)) => guard,
        Ok(None) => return true,
        Err(e) => {
            // Nobody asked for a start by Windows, so nobody waits for a message.
            if !hidden {
                dialogs::error(&strings::bootstrap_failed_to_start(&e));
            }
            return false;
        }
    };
    match start(&handle) {
        Ok(Some(agent)) => agent.run(handle, inbox),
        Ok(None) => {}
        Err(e) => {
            tracing::error!("Could not start: {e}");
            thread::spawn(move || {
                dialogs::error(&strings::bootstrap_failed_to_start(&e));
                handle.quit();
            });
            // Ends with the message, or at a `--quit` while it shows.
            inbox.wait_for_quit();
            return false;
        }
    }
    true
}

/// Makes this process the running copy. `None` when another one runs, which then got the request of this launch.
fn take_slot(hidden: bool, handle: &UiHandle) -> Result<Option<Guard>, String> {
    // Before the request below: the running copy needs it to open its panel in front.
    dialogs::share_foreground();
    let slot = Slot::new(APP_ID);
    // Windows starting a second copy must not open the panel of the first.
    let request = if hidden { "ping" } else { "show" };
    let mut unanswered = false;
    loop {
        let requests = handle.clone();
        match slot.claim(request, move |request| answer(request, &requests)) {
            Claim::First(guard) => return Ok(Some(guard)),
            Claim::Running(reply) => match quitting_pid(&reply) {
                None => return Ok(None),
                // Its place is free now.
                Some(pid) if ended(pid, QUIT_LIMIT) => {}
                Some(_) => return Err(strings::already_running().into()),
            },
            // A copy that ends during the claim leaves it unanswered: try once more.
            Claim::Unanswered if !unanswered => unanswered = true,
            Claim::Unanswered => return Err(strings::already_running().into()),
            _ => return Ok(None),
        }
    }
}

/// The parts of the agent that run until it quits.
struct Agent {
    tray: Option<Tray>,
    services: Services,
    /// Taken out to be stopped, whoever else still refers to it.
    server: Arc<Mutex<Option<Server>>>,
    /// Watches the printers until it is dropped.
    watcher: Sender<()>,
}

/// Starts everything but the panel. `None` when the setup of an update takes over.
fn start(handle: &UiHandle) -> Result<Option<Agent>, String> {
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
        return Ok(None);
    }
    // A full TEMP folder takes long to list.
    thread::spawn(|| paths::clean_orphan_pdfs(&env::temp_dir(), Duration::from_secs(24 * 3600)));
    let cert = cert::ensure(&paths)?;
    let tray = app::tray(handle);
    store.on_save({
        let handle = handle.clone();
        move |config| handle.config_saved(config)
    });

    let jobs = jobs(&options, handle);
    let rpc = Rpc {
        pairing: Pairing::new(store.clone(), Arc::new(DialogPairingUi), options.pairing_refusal_cooldown, options.pairing_prompt_timeout),
        printers: Arc::new(printers::Spooler),
        jobs: jobs.clone(),
        max_pdf_bytes: options.max_message_bytes,
    };
    let server = Server::start(&options, &cert, Arc::new(rpc), store.clone())?;
    let port = server.port;
    let server = Arc::new(Mutex::new(Some(server)));
    tracing::info!("Listening on wss://127.0.0.1:{port}");
    thread::spawn({
        let store = store.clone();
        // Windows may ask the user to confirm, so the server does not wait for it.
        move || cert::sync_trust(&cert, &store, &cert::trust, &cert::untrust)
    });
    let watcher = printers::watch(printers::snapshot, Duration::from_secs(2), {
        let (server, handle) = (server.clone(), handle.clone());
        move || {
            if let Some(server) = &*crate::lock(&server) {
                server.broadcast_to_paired("printers.changed", json!({}));
            }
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

    let services = Services { port, jobs, store, updater, logs: paths.logs() };
    Ok(Some(Agent { tray, services, server, watcher }))
}

impl Agent {
    /// Runs until the user quits, then until the last print ends.
    fn run(self, handle: UiHandle, inbox: Inbox) {
        let jobs = self.services.jobs.clone();
        app::run(self.tray, handle, inbox, self.services);

        tracing::info!("Quitting");
        drop(self.watcher);
        let server = crate::lock(&self.server).take();
        if let Some(server) = server {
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
                jobs.discard();
                break;
            }
        }
        tracing::info!("Stopped");
    }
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

/// One file per day, 14 kept, and the console in a debug build. The agent also works without a log.
fn log_to_file(paths: &Paths, level: &str) {
    let file = RollingFileAppender::builder().rotation(Rotation::DAILY).filename_prefix("printagent").filename_suffix("log").max_log_files(14).build(paths.logs());
    if let Ok(file) = file {
        let writer = if cfg!(debug_assertions) { BoxMakeWriter::new(file.and(io::stderr)) } else { BoxMakeWriter::new(file) };
        let _ = tracing_subscriber::fmt().with_max_level(log_level(level)).with_writer(writer).log_internal_errors(false).try_init();
        // A release build has no console to read a panic on.
        panic::set_hook(Box::new(|info| tracing::error!("{info}")));
    }
}

/// The names the .NET agent accepted, so an existing `appsettings.json` keeps its meaning.
fn log_level(name: &str) -> LevelFilter {
    match name.to_ascii_lowercase().as_str() {
        // Never TRACE: the WebSocket library would log the documents.
        "verbose" | "debug" => LevelFilter::DEBUG,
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
    fn the_setup_agrees_with_the_agent() {
        let setup = include_str!("../installer/PrintAgent.nsi");
        assert!(setup.contains(&format!("!define UNINSTALL_KEY \"{}\"", install::UNINSTALL_KEY)));
        assert!(setup.contains(&format!("PrintAgent.exe\" {START_HIDDEN}'")));
        let wait = setup.split_once("WaitForSingleObject(p r1, i ").and_then(|(_, rest)| rest.split_once(')')).unwrap().0;
        assert!(Duration::from_millis(wait.parse().unwrap()) > QUIT_LIMIT, "{wait}");
    }

    #[test]
    fn slot_replies() {
        for request in ["show", "ping"] {
            let running = reply(request, false, 1234).unwrap();
            assert_eq!(quitting_pid(&running), None, "the launch leaves");
            let quitting = reply(request, true, 1234).unwrap();
            assert_eq!(quitting_pid(&quitting), Some(1234), "the launch waits, then starts");
        }
        for quitting in [false, true] {
            assert_eq!(reply("quit", quitting, 1234).unwrap(), "1234");
            assert_eq!(reply("other", quitting, 1234), None);
        }
        for text in ["", "quitting", "quitting ", "quitting x", "ok"] {
            assert_eq!(quitting_pid(text), None, "{text}");
        }
    }

    #[test]
    fn a_launch_answers_with_what_it_does() {
        let (handle, _inbox) = UiHandle::new();
        assert_eq!(answer("show", &handle), Some(process::id().to_string()));
        assert_eq!(answer("quit", &handle), Some(process::id().to_string()));
        assert!(quitting_pid(&answer("ping", &handle).unwrap()).is_some());
    }

    #[test]
    fn log_levels() {
        for (name, level) in [
            ("Verbose", LevelFilter::DEBUG),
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
