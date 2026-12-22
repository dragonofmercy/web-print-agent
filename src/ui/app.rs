//! The app that lives in the notification area, with or without its panel.

use std::collections::HashMap;
use std::convert::Infallible;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;

use eframe::{NativeOptions, Renderer};
use egui::{IconData, ViewportBuilder};
use fastframe_autostart::Start;
use fastframe_notifications as toast;
use fastframe_shell::window::Geometry;
use fastframe_shell::{Closed, Headless, Lease, Resident, Shell, Waker};
use fastframe_tray::{Config as TrayConfig, Event, MenuItem, Tray};
use fastframe_ui::TableState;

use super::dialogs;
use super::panel::{Panel, fonts};
use super::state::{Click, Effect, Page, State, Toast};
pub use super::state::{UiEvent, UpdateState};
use crate::config::{Config, ConfigStore};
use crate::conn::Connection;
use crate::install::{APP_ID, autostart};
use crate::jobs::Jobs;
use crate::printers::{Printer, Printers, Spooler};
use crate::strings;
use crate::sumatra::PrintOptions;
use crate::updates::{UpdateUi, Updater};

const TEST_PAGE: &[u8] = include_bytes!("../../assets/test-page.pdf");

enum Message {
    Event(UiEvent),
    Show,
    Quit,
    InstallUpdate,
    Config(Config),
    Printers(Vec<Printer>),
    /// The agent starts with Windows.
    Autostart(bool),
}

/// Reaches the app from any thread, with or without a window.
#[derive(Clone)]
pub struct UiHandle {
    messages: Sender<Message>,
    waker: Waker,
}

impl UiHandle {
    /// The receiver goes to `run`, which handles what was sent before it too.
    pub fn new() -> (Self, Inbox) {
        let (messages, inbox) = mpsc::channel();
        (Self { messages, waker: Waker::default() }, Inbox(inbox))
    }

    fn post(&self, message: Message) {
        // Fails only once the app quits.
        let _ = self.messages.send(message);
        self.waker.wake();
    }

    pub fn send(&self, event: UiEvent) {
        self.post(Message::Event(event));
    }

    pub fn show(&self) {
        self.post(Message::Show);
    }

    pub fn quit(&self) {
        self.post(Message::Quit);
    }

    pub fn config_saved(&self, config: &Config) {
        self.post(Message::Config(config.clone()));
    }
}

impl UpdateUi for UiHandle {
    fn ready(&self, version: &str) {
        self.send(UiEvent::Update(UpdateState::Ready(version.into())));
    }

    fn up_to_date(&self) {
        self.send(UiEvent::Update(UpdateState::UpToDate));
    }

    fn failed(&self) {
        self.send(UiEvent::Update(UpdateState::Failed));
    }

    fn busy(&self) {
        self.send(UiEvent::Update(UpdateState::Busy));
    }
}

pub struct Inbox(Receiver<Message>);

/// The parts of the agent that the panel acts on.
pub struct Services {
    pub port: u16,
    pub jobs: Arc<Jobs>,
    pub store: Arc<ConfigStore>,
    pub updater: Arc<Updater>,
    pub logs: PathBuf,
}

/// The icon in the notification area. `None` when Windows refuses it: a second launch still opens the panel.
pub fn tray(handle: &UiHandle) -> Option<Tray> {
    let waker = handle.waker.clone();
    let config = TrayConfig {
        id: APP_ID,
        title: strings::APP_NAME.into(),
        // Always asked at 32 px on Windows.
        icon: |_| include_bytes!(concat!(env!("OUT_DIR"), "/icon-32.rgba")).to_vec(),
        template_icon: None,
        themed_icon: false,
        menu: vec![
            MenuItem::action("open", strings::tray_open()),
            MenuItem::Separator,
            MenuItem::action("updates", strings::tray_check_for_updates()),
            MenuItem::action("logs", strings::tray_open_logs()),
            MenuItem::Separator,
            MenuItem::action("quit", strings::tray_quit()),
        ],
    };
    Tray::spawn(config, move || waker.wake())
}

/// Runs without a window until the user quits, then takes the tray icon away.
pub fn run(tray: Option<Tray>, handle: UiHandle, inbox: Inbox, services: Services) {
    // Read before the first window needs them.
    thread::spawn(fonts);
    let waker = handle.waker.clone();
    let app = App::new(tray, handle, inbox, services);
    let Ok(()) = Shell::new(app, &waker).start_hidden(true).run(|lease| {
        open_window(lease);
        Ok::<_, Infallible>(())
    });
}

/// Opens one panel and returns when it closes. A failure is shown once, and the agent goes on: an error returned to the shell
/// would end the app.
fn open_window(lease: Lease<App>) {
    let geometry = lease.peek(|app| app.geometry);
    let viewport = ViewportBuilder::default().with_title(strings::APP_NAME).with_inner_size([820.0, 560.0]).with_min_inner_size([760.0, 460.0]).with_icon(IconData {
        rgba: include_bytes!(concat!(env!("OUT_DIR"), "/icon-64.rgba")).to_vec(),
        width: 64,
        height: 64,
    });
    let options = NativeOptions {
        viewport: geometry.apply(viewport),
        renderer: Renderer::Glow,
        centered: geometry.position.is_none(),
        ..Default::default()
    };
    let outcome = catch_unwind(AssertUnwindSafe(|| eframe::run_native(APP_ID, options, Box::new(move |cc| Ok(Box::new(Panel::new(cc, lease)))))));
    let details = match outcome {
        Ok(Ok(())) => return,
        Ok(Err(e)) => e.to_string(),
        Err(panic) => match panic.downcast::<String>() {
            Ok(text) => *text,
            Err(panic) => panic.downcast_ref::<&str>().unwrap_or(&"panic").to_string(),
        },
    };
    tracing::error!("The panel failed: {details}");
    show_error(strings::panel_failed(&details));
}

/// On its own thread, so that the app still answers while the message is on screen.
fn show_error(message: String) {
    thread::spawn(move || dialogs::error(&message));
}

pub(super) struct App {
    tray: Option<Tray>,
    handle: UiHandle,
    inbox: Inbox,
    pub(super) services: Services,
    /// Runs the changes one by one, in the order of the clicks.
    changes: Sender<Box<dyn FnOnce() + Send>>,
    test_connection: Arc<Connection>,
    notifier: Option<toast::Client>,
    /// By key, kept so that their clicks still reach the app.
    toasts: HashMap<&'static str, toast::Handle>,
    pub(super) state: State,
    loading_printers: bool,
    /// The printers changed while they were being listed.
    printers_outdated: bool,
    /// The user asked for the panel.
    pub(super) show: bool,
    pub(super) quitting: bool,
    pub(super) geometry: Geometry,
    pub(super) table: TableState,
}

impl App {
    fn new(tray: Option<Tray>, handle: UiHandle, inbox: Inbox, services: Services) -> Self {
        let (changes, queued) = mpsc::channel::<Box<dyn FnOnce() + Send>>();
        thread::spawn(move || queued.into_iter().for_each(|change| change()));
        let identity = toast::App::new(APP_ID, strings::APP_NAME).logo(include_bytes!(concat!(env!("OUT_DIR"), "/logo.png")), [0x25, 0x63, 0xeb]);
        Self {
            tray,
            handle,
            inbox,
            changes,
            // Nobody reads its events: the panel gets them from the queue.
            test_connection: Connection::new(APP_ID.into(), true).0,
            notifier: toast::Client::new(identity).inspect_err(|e| tracing::warn!("No notifications: {e}")).ok(),
            toasts: HashMap::new(),
            state: State::new(services.store.load()),
            services,
            loading_printers: false,
            printers_outdated: false,
            show: false,
            quitting: false,
            geometry: Geometry::default(),
            table: TableState::default(),
        }
    }

    /// Handles what happened since the last call. Runs on every frame, and without a window each time something happens.
    pub(super) fn poll(&mut self) {
        for event in self.tray.as_ref().map(Tray::events).unwrap_or_default() {
            match event {
                Event::Show | Event::Toggle | Event::Menu("open") => self.show = true,
                Event::Menu("updates") => {
                    self.state.page = Page::Status;
                    self.show = true;
                    self.check_updates();
                }
                Event::Menu("logs") => self.open_logs(),
                Event::Menu("quit") => self.quitting = true,
                _ => {}
            }
        }
        while let Ok(message) = self.inbox.0.try_recv() {
            self.handle(message);
        }
    }

    fn handle(&mut self, message: Message) {
        match message {
            Message::Event(event) => match self.state.apply(event) {
                None => {}
                Some(Effect::LoadPrints) => self.state.prints = self.services.jobs.recent(),
                Some(Effect::LoadPrinters) => self.load_printers(),
                Some(Effect::Notify(toast)) => self.notify(toast),
            },
            Message::Show => self.show = true,
            Message::Quit => self.quitting = true,
            Message::InstallUpdate => self.install_update(),
            Message::Config(config) => self.state.config = config,
            Message::Printers(printers) => {
                self.state.printers = Some(printers);
                self.loading_printers = false;
                if self.printers_outdated {
                    self.load_printers();
                }
            }
            Message::Autostart(on) => self.state.autostart = Some(on),
        }
    }

    fn notify(&mut self, toast: Toast) {
        let Some(notifier) = &self.notifier else { return };
        let handle = self.handle.clone();
        let click = toast.click;
        let shown = notifier.show_with(toast::Notification::new(toast.title).body(toast.body).key(toast.key), move |event| match event {
            toast::Event::Activated { .. } => handle.post(match click {
                Click::OpenPanel => Message::Show,
                Click::InstallUpdate => Message::InstallUpdate,
            }),
            toast::Event::Failed(e) => tracing::warn!("Notification refused: {e}"),
            _ => {}
        });
        match shown {
            Ok(shown) => {
                self.toasts.insert(toast.key, shown);
            }
            Err(e) => tracing::warn!("Notification refused: {e}"),
        }
    }

    pub(super) fn check_updates(&mut self) {
        if self.state.begin_check() {
            let updater = self.services.updater.clone();
            thread::spawn(move || updater.check(true));
        }
    }

    pub(super) fn install_update(&mut self) {
        if self.state.begin_install() {
            let updater = self.services.updater.clone();
            thread::spawn(move || updater.install_now());
        }
    }

    pub(super) fn open_logs(&self) {
        let logs = self.services.logs.clone();
        self.change(move || {
            if let Err(e) = Command::new("explorer").arg(&logs).spawn() {
                tracing::warn!("Could not open {}: {e}", logs.display());
            }
        });
    }

    /// Reads again what the page shows and what can change outside the agent.
    pub(super) fn refresh(&mut self) {
        match self.state.page {
            Page::Status | Page::Sites => {}
            Page::Printers => self.load_printers(),
            Page::Settings => {
                let handle = self.handle.clone();
                self.change(move || handle.post(Message::Autostart(autostart().state().start().is_some())));
            }
        }
    }

    /// On its own thread: a network printer may take long to answer.
    fn load_printers(&mut self) {
        self.printers_outdated = self.loading_printers;
        if !self.loading_printers {
            self.loading_printers = true;
            let handle = self.handle.clone();
            thread::spawn(move || handle.post(Message::Printers(Spooler.list())));
        }
    }

    /// On its own thread: a full queue makes it wait.
    pub(super) fn print_test_page(&self, printer: String) {
        let (jobs, connection, handle) = (self.services.jobs.clone(), self.test_connection.clone(), self.handle.clone());
        thread::spawn(move || {
            if let Err(e) = jobs.submit(&printer, TEST_PAGE, PrintOptions::default(), &connection) {
                handle.send(UiEvent::JobFailed { printer, error: e.message });
            }
        });
    }

    pub(super) fn set_autostart(&mut self, on: bool) {
        self.state.autostart = Some(on);
        let handle = self.handle.clone();
        self.change(move || {
            let autostart = autostart();
            let state = autostart.set(on.then_some(Start::Hidden)).unwrap_or_else(|e| {
                tracing::error!("Could not change the start with Windows: {e}");
                show_error(strings::save_failed().into());
                autostart.state()
            });
            handle.post(Message::Autostart(state.start().is_some()));
        });
    }

    pub(super) fn set_auto_update(&mut self, on: bool) {
        self.state.config.auto_update = on;
        self.save(move |config| config.auto_update = on);
    }

    /// Takes effect at once, also for a page that is connected.
    pub(super) fn remove_site(&self, site: String) {
        self.save(move |config| config.allowed_origins.retain(|origin| *origin != site));
    }

    pub(super) fn remove_all_sites(&self) {
        self.save(|config| config.allowed_origins.clear());
    }

    /// The store sends the saved config back to the panel.
    fn save(&self, edit: impl FnOnce(&mut Config) + Send + 'static) {
        let (store, handle) = (self.services.store.clone(), self.handle.clone());
        self.change(move || {
            if let Err(e) = store.update(edit) {
                tracing::error!("Could not save the configuration: {e}");
                show_error(strings::save_failed().into());
                handle.config_saved(&store.load());
            }
        });
    }

    fn change(&self, change: impl FnOnce() + Send + 'static) {
        let _ = self.changes.send(Box::new(change));
    }
}

impl Resident for App {
    fn closed(&self) -> Closed {
        if self.quitting { Closed::Quit } else { Closed::Hide }
    }

    fn window_gone(&mut self) {
        self.show = false;
        self.state.visible = false;
    }

    fn headless_frame(&mut self, _: &egui::Context) -> Headless {
        self.poll();
        if self.quitting {
            Headless::Quit
        } else if self.show {
            Headless::Show
        } else {
            Headless::Wait
        }
    }

    fn start_hidden(&mut self) -> bool {
        true
    }

    /// The shell drops the app next, which removes the tray icon.
    fn shutdown(&mut self) {}
}
