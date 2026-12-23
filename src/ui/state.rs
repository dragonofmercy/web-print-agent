//! What the panel shows, and what each event changes in it. No window, no system call.

use std::time::{Duration, Instant};

use crate::config::Config;
use crate::install::APP_ID;
use crate::jobs::JobRecord;
use crate::printers::Printer;
use crate::strings;

pub enum UiEvent {
    JobsChanged,
    JobFailed { printer: String, error: String },
    PrintersChanged,
    Update(UpdateState),
}

#[derive(Debug, Clone, PartialEq)]
pub enum UpdateState {
    Idle,
    Checking,
    UpToDate,
    Ready(String),
    /// The user asked for the installation and nothing answered yet.
    Installing,
    Failed,
    Busy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Page {
    Status,
    Printers,
    Sites,
    Settings,
}

/// What an event asks the app to do.
#[derive(Debug, PartialEq)]
pub enum Effect {
    LoadPrints,
    LoadPrinters,
    Notify(Toast),
}

/// A Windows notification. A new one replaces the last one of its key.
#[derive(Debug, PartialEq)]
pub struct Toast {
    pub key: &'static str,
    pub title: String,
    pub body: String,
    pub click: Click,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Click {
    OpenPanel,
    InstallUpdate,
}

/// A listing that takes longer is given up.
const LISTING_LIMIT: Duration = Duration::from_secs(30);

/// The listing of the printers, one at a time unless it hangs.
#[derive(Default)]
pub struct Listing {
    id: u64,
    since: Option<Instant>,
    /// The printers changed while they were being listed.
    outdated: bool,
}

impl Listing {
    /// The id of the listing to start. `None` while one runs, which is then followed by another.
    pub fn begin(&mut self, now: Instant) -> Option<u64> {
        self.outdated = self.since.is_some_and(|since| now.duration_since(since) < LISTING_LIMIT);
        if self.outdated {
            return None;
        }
        self.since = Some(now);
        self.id += 1;
        Some(self.id)
    }

    /// `None` for the late answer of a listing given up, else whether to list again.
    pub fn end(&mut self, id: u64) -> Option<bool> {
        if id != self.id || self.since.take().is_none() {
            return None;
        }
        Some(std::mem::take(&mut self.outdated))
    }
}

pub struct State {
    pub page: Page,
    /// A panel is open and not minimized.
    pub visible: bool,
    pub focused: bool,
    pub update: UpdateState,
    install_failed: bool,
    /// Newest first
    pub prints: Vec<JobRecord>,
    /// `None` until the first list arrives.
    pub printers: Option<Vec<Printer>>,
    pub config: Config,
    /// `None` until Windows answers.
    pub autostart: Option<bool>,
}

impl State {
    pub fn new(config: Config) -> Self {
        Self {
            page: Page::Status,
            visible: false,
            focused: false,
            update: UpdateState::Idle,
            install_failed: false,
            prints: Vec::new(),
            printers: None,
            config,
            autostart: None,
        }
    }

    pub fn apply(&mut self, event: UiEvent) -> Option<Effect> {
        match event {
            UiEvent::JobsChanged => Some(Effect::LoadPrints),
            UiEvent::JobFailed { printer, error } => Some(Effect::Notify(Toast {
                key: "print-failed",
                title: strings::print_failed_title().into(),
                body: strings::print_failed(&printer, &error),
                click: Click::OpenPanel,
            })),
            // Another page loads them when it opens.
            UiEvent::PrintersChanged => (self.visible && self.page == Page::Printers).then_some(Effect::LoadPrinters),
            UiEvent::Update(update) => {
                self.install_failed = self.update == UpdateState::Installing && update == UpdateState::Failed;
                self.update = update;
                let in_sight = self.visible && self.focused && self.page == Page::Status;
                if in_sight { None } else { self.update_toast().map(Effect::Notify) }
            }
        }
    }

    /// Notes the state of the window. True when the user comes back to it: what changed outside the agent is then read again.
    pub fn window_changed(&mut self, visible: bool, focused: bool) -> bool {
        let back = (visible && !self.visible) || (focused && !self.focused);
        (self.visible, self.focused) = (visible, focused);
        back
    }

    fn update_toast(&self) -> Option<Toast> {
        let (body, click) = match &self.update {
            UpdateState::Idle | UpdateState::Checking | UpdateState::Installing => return None,
            UpdateState::Ready(version) => (strings::update_ready(version), Click::InstallUpdate),
            UpdateState::UpToDate | UpdateState::Failed | UpdateState::Busy => (self.update_message(), Click::OpenPanel),
        };
        Some(Toast {
            key: "update",
            title: strings::APP_NAME.into(),
            body,
            click,
        })
    }

    /// False when a check or an installation already runs.
    pub fn begin_check(&mut self) -> bool {
        if matches!(self.update, UpdateState::Checking | UpdateState::Installing) {
            return false;
        }
        self.update = UpdateState::Checking;
        true
    }

    /// False when an installation already runs.
    pub fn begin_install(&mut self) -> bool {
        std::mem::replace(&mut self.update, UpdateState::Installing) != UpdateState::Installing
    }

    pub fn update_message(&self) -> String {
        match &self.update {
            UpdateState::Idle => strings::update_none_yet().into(),
            UpdateState::Checking => strings::update_checking().into(),
            UpdateState::UpToDate => strings::update_up_to_date().into(),
            UpdateState::Ready(version) => strings::update_ready_to_install(version),
            UpdateState::Installing => strings::update_installing().into(),
            UpdateState::Failed if self.install_failed => strings::update_install_failed().into(),
            UpdateState::Failed => strings::update_failed().into(),
            UpdateState::Busy => strings::update_busy_deferred().into(),
        }
    }

    /// The printer whose test page is not finished.
    pub fn testing(&self) -> Option<&str> {
        let running = |job: &&JobRecord| job.origin == APP_ID && job.status.is_active();
        self.prints.iter().find(running).map(|job| job.printer.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jobs::JobStatus;
    use std::time::SystemTime;
    use uuid::Uuid;

    fn state() -> State {
        State::new(Config::default())
    }

    fn update(state: &mut State, update: UpdateState) -> Option<Toast> {
        match state.apply(UiEvent::Update(update)) {
            None => None,
            Some(Effect::Notify(toast)) => Some(toast),
            other => panic!("{other:?}"),
        }
    }

    fn job(origin: &str, printer: &str, status: JobStatus) -> JobRecord {
        JobRecord {
            id: Uuid::new_v4(),
            time: SystemTime::now(),
            origin: origin.into(),
            printer: printer.into(),
            status,
            error: None,
        }
    }

    #[test]
    fn a_job_change_reloads_the_prints() {
        assert_eq!(state().apply(UiEvent::JobsChanged), Some(Effect::LoadPrints));
    }

    #[test]
    fn a_failed_job_is_notified_even_with_the_panel_open() {
        for visible in [false, true] {
            let mut state = state();
            state.visible = visible;
            let event = UiEvent::JobFailed { printer: "HP".into(), error: "no paper".into() };
            let Some(Effect::Notify(toast)) = state.apply(event) else { panic!("no notification") };
            assert!(toast.body.contains("HP") && toast.body.contains("no paper"));
            assert_eq!((toast.key, toast.click), ("print-failed", Click::OpenPanel));
        }
    }

    #[test]
    fn the_printers_are_reloaded_only_while_they_show() {
        for (page, visible, reload) in [(Page::Printers, true, true), (Page::Printers, false, false), (Page::Status, true, false)] {
            let mut state = state();
            (state.page, state.visible) = (page, visible);
            assert_eq!(state.apply(UiEvent::PrintersChanged), reload.then_some(Effect::LoadPrinters));
        }
    }

    #[test]
    fn an_update_answer_is_notified_without_a_panel() {
        let mut state = state();
        let ready = update(&mut state, UpdateState::Ready("9.9.9".into())).unwrap();
        assert!(ready.body.contains("9.9.9"));
        assert_eq!((ready.key, ready.click), ("update", Click::InstallUpdate));
        for answer in [UpdateState::UpToDate, UpdateState::Failed, UpdateState::Busy] {
            let toast = update(&mut state, answer.clone()).unwrap();
            assert_eq!((toast.key, toast.click), ("update", Click::OpenPanel));
            assert_eq!(state.update, answer);
        }
        for quiet in [UpdateState::Idle, UpdateState::Checking] {
            assert_eq!(update(&mut state, quiet), None);
        }
    }

    #[test]
    fn an_update_answer_that_is_in_sight_is_not_notified() {
        for (page, visible, focused, notified) in [(Page::Status, true, true, false), (Page::Status, true, false, true), (Page::Status, false, true, true), (Page::Settings, true, true, true)] {
            let mut state = state();
            (state.page, state.visible, state.focused) = (page, visible, focused);
            assert_eq!(update(&mut state, UpdateState::UpToDate).is_some(), notified, "{page:?} {visible} {focused}");
        }
    }

    #[test]
    fn coming_back_to_the_window_is_seen() {
        let mut state = state();
        // Visible, focused, back
        for (visible, focused, back) in [
            (true, false, true),
            (true, false, false),
            (true, true, true),
            (true, true, false),
            (true, false, false),
            (false, false, false),
            (true, false, true),
            (true, true, true),
        ] {
            assert_eq!(state.window_changed(visible, focused), back);
            assert_eq!((state.visible, state.focused), (visible, focused));
        }
    }

    #[test]
    fn one_listing_at_a_time_unless_it_hangs() {
        let start = Instant::now();
        let mut listing = Listing::default();
        let first = listing.begin(start).unwrap();
        assert_eq!(listing.end(first), Some(false));

        let second = listing.begin(start).unwrap();
        assert_eq!(listing.begin(start), None);
        assert_eq!(listing.end(second), Some(true), "asked again meanwhile");

        let hung = listing.begin(start).unwrap();
        assert_eq!(listing.begin(start + LISTING_LIMIT / 2), None);
        let next = listing.begin(start + LISTING_LIMIT).unwrap();
        assert_eq!(listing.end(hung), None, "a late answer is old");
        assert_eq!(listing.end(next), Some(false));
        assert_eq!(listing.end(next), None);
    }

    #[test]
    fn an_update_answer_changes_a_panel_in_sight() {
        let mut state = state();
        (state.visible, state.focused) = (true, true);
        for answer in [UpdateState::Ready("9.9.9".into()), UpdateState::UpToDate, UpdateState::Failed, UpdateState::Busy] {
            assert_eq!(update(&mut state, answer.clone()), None);
            assert_eq!(state.update, answer);
        }
    }

    #[test]
    fn one_check_or_installation_at_a_time() {
        let mut state = state();
        assert!(state.begin_check());
        assert_eq!(state.update, UpdateState::Checking);
        assert!(!state.begin_check());
        update(&mut state, UpdateState::Ready("9.9.9".into()));
        assert!(state.begin_install());
        assert!(!state.begin_install());
        assert!(!state.begin_check());
        update(&mut state, UpdateState::Busy);
        assert_eq!(state.update, UpdateState::Busy);
        assert!(state.begin_install());
    }

    #[test]
    fn every_update_state_has_its_own_message() {
        let mut state = state();
        let mut messages = vec![state.update_message()];
        for answer in [UpdateState::Checking, UpdateState::UpToDate, UpdateState::Ready("9.9.9".into()), UpdateState::Busy, UpdateState::Failed] {
            update(&mut state, answer);
            messages.push(state.update_message());
        }
        state.begin_install();
        messages.push(state.update_message());
        update(&mut state, UpdateState::Failed);
        messages.push(state.update_message());
        for (i, message) in messages.iter().enumerate() {
            assert!(!messages[..i].contains(message), "{message}");
        }
        // A later check that fails is not a failed installation.
        update(&mut state, UpdateState::Failed);
        assert!(!state.install_failed);
    }

    #[test]
    fn a_test_page_runs_until_it_ends() {
        let mut state = state();
        state.prints = vec![job("https://a.example.com", "Canon", JobStatus::Printing), job(APP_ID, "Brother", JobStatus::Completed)];
        assert_eq!(state.testing(), None);
        for status in [JobStatus::Submitted, JobStatus::Printing] {
            state.prints.push(job(APP_ID, "HP", status));
            assert_eq!(state.testing(), Some("HP"));
            state.prints.pop();
        }
    }
}
