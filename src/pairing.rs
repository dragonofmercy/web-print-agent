use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use crate::config::ConfigStore;

/// A page can embed many sites, and each prompt is above all the windows.
const MAX_PROMPTS: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Decision {
    Approved,
    Refused,
    TimedOut,
}

pub trait PairingUi: Send + Sync {
    /// Blocks until the user answers or `timeout` elapses. Closing the prompt is `Refused`.
    fn prompt(&self, origin: &str, timeout: Duration) -> Decision;
}

pub struct Pairing {
    store: Arc<ConfigStore>,
    ui: Arc<dyn PairingUi>,
    cooldown: Duration,
    timeout: Duration,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// Prompts on screen, each shared by all the requests for its origin.
    pending: HashMap<String, Arc<OnceLock<Decision>>>,
    refused_at: HashMap<String, Instant>,
}

impl Pairing {
    pub fn new(store: Arc<ConfigStore>, ui: Arc<dyn PairingUi>, cooldown: Duration, timeout: Duration) -> Self {
        Self {
            store,
            ui,
            cooldown,
            timeout,
            state: Mutex::default(),
        }
    }

    /// Asks the user about a normalized origin, unless the answer is already known. Blocks until then.
    pub fn request(&self, origin: &str) -> Decision {
        let prompt = {
            // One lock for the three checks: a prompt that ends in between would be asked twice.
            let mut state = self.state();
            if let Some(prompt) = state.pending.get(origin) {
                prompt.clone()
            } else if self.store.is_origin_allowed(origin) {
                return Decision::Approved;
            } else if state.refused_at.get(origin).is_some_and(|at| at.elapsed() < self.cooldown) {
                return Decision::Refused;
            } else if state.pending.len() >= MAX_PROMPTS {
                // No cooldown: the user has not seen this site.
                return Decision::Refused;
            } else {
                state.pending.entry(origin.into()).or_default().clone()
            }
        };
        // The first request prompts, the others wait for its decision.
        *prompt.get_or_init(|| self.prompt(origin))
    }

    /// Reads the store each time, so that removing a site takes effect at once.
    pub fn is_allowed(&self, origin: &str) -> bool {
        self.store.is_origin_allowed(origin)
    }

    fn prompt(&self, origin: &str) -> Decision {
        let decision = catch_unwind(AssertUnwindSafe(|| self.ui.prompt(origin, self.timeout))).unwrap_or_else(|_| {
            tracing::error!("The pairing prompt for {origin} panicked, counted as a refusal");
            Decision::Refused
        });
        if decision == Decision::Approved {
            let saved = self.store.update(|c| {
                if !c.allowed_origins.iter().any(|o| o == origin) {
                    c.allowed_origins.push(origin.into());
                }
            });
            if let Err(e) = saved {
                tracing::error!("Could not save the approval of {origin}: {e}");
            }
        }
        let mut state = self.state();
        if decision != Decision::Approved {
            state.refused_at.insert(origin.into(), Instant::now());
        }
        state.pending.remove(origin);
        decision
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Barrier;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;
    use std::thread;

    const A: &str = "https://a.example.com";
    const B: &str = "https://b.example.com";
    const COOLDOWN: Duration = Duration::from_secs(300);
    const TIMEOUT: Duration = Duration::from_secs(60);
    /// Only reached when a test fails.
    const DEADLINE: Duration = Duration::from_secs(10);

    struct Ui<F> {
        calls: AtomicUsize,
        answer: F,
    }

    impl<F: Fn(&str) -> Decision + Send + Sync> PairingUi for Ui<F> {
        fn prompt(&self, origin: &str, timeout: Duration) -> Decision {
            assert_eq!(timeout, TIMEOUT);
            self.calls.fetch_add(1, Ordering::SeqCst);
            (self.answer)(origin)
        }
    }

    impl<F> Ui<F> {
        fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }
    }

    struct Fixture<F> {
        dir: tempfile::TempDir,
        store: Arc<ConfigStore>,
        ui: Arc<Ui<F>>,
        pairing: Pairing,
    }

    fn fixture<F: Fn(&str) -> Decision + Send + Sync + 'static>(cooldown: Duration, answer: F) -> Fixture<F> {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(ConfigStore::new(dir.path().join("config.json")));
        let ui = Arc::new(Ui { calls: AtomicUsize::new(0), answer });
        let pairing = Pairing::new(store.clone(), ui.clone(), cooldown, TIMEOUT);
        Fixture { dir, store, ui, pairing }
    }

    #[test]
    fn allowed_origin_is_approved_without_a_prompt() {
        let f = fixture(COOLDOWN, |_| Decision::Refused);
        f.store.update(|c| c.allowed_origins.push(A.into())).unwrap();
        assert_eq!(f.pairing.request(A), Decision::Approved);
        assert_eq!(f.ui.calls(), 0);
    }

    #[test]
    fn approval_is_saved() {
        let f = fixture(COOLDOWN, |_| Decision::Approved);
        assert_eq!(f.pairing.request(A), Decision::Approved);
        assert_eq!(f.pairing.request(A), Decision::Approved);
        assert_eq!(f.store.load().allowed_origins, [A]);
        assert_eq!(f.ui.calls(), 1);
    }

    #[test]
    fn origin_removed_after_an_approval_prompts_again() {
        let f = fixture(COOLDOWN, |_| Decision::Approved);
        f.pairing.request(A);
        f.store.update(|c| c.allowed_origins.clear()).unwrap();
        assert_eq!(f.pairing.request(A), Decision::Approved);
        assert_eq!(f.ui.calls(), 2);
    }

    #[test]
    fn approval_that_cannot_be_saved_holds_for_that_request() {
        let f = fixture(COOLDOWN, |_| Decision::Approved);
        // A directory in place of the file makes every update fail.
        std::fs::create_dir(f.dir.path().join("config.json")).unwrap();
        assert_eq!(f.pairing.request(A), Decision::Approved);
        assert_eq!(f.pairing.request(A), Decision::Approved);
        assert_eq!(f.ui.calls(), 2);
    }

    #[test]
    fn refusal_and_timeout_start_the_cooldown_of_that_origin() {
        for decision in [Decision::Refused, Decision::TimedOut] {
            let f = fixture(COOLDOWN, move |_| decision);
            assert_eq!(f.pairing.request(A), decision);
            assert_eq!(f.pairing.request(A), Decision::Refused);
            assert_eq!(f.ui.calls(), 1);
            assert_eq!(f.pairing.request(B), decision);
            assert_eq!(f.ui.calls(), 2);
            assert!(f.store.load().allowed_origins.is_empty());
        }
    }

    #[test]
    fn prompts_again_after_the_cooldown() {
        let f = fixture(Duration::from_millis(50), |_| Decision::Refused);
        f.pairing.request(A);
        thread::sleep(Duration::from_millis(80));
        f.pairing.request(A);
        assert_eq!(f.ui.calls(), 2);
    }

    #[test]
    fn concurrent_requests_for_one_origin_share_one_prompt() {
        for decision in [Decision::Approved, Decision::Refused, Decision::TimedOut] {
            let (answer, answered) = mpsc::channel();
            let answered = Mutex::new(answered);
            let f = fixture(COOLDOWN, move |_| answered.lock().unwrap().recv_timeout(DEADLINE).unwrap());
            thread::scope(|scope| {
                let requests: Vec<_> = (0..10).map(|_| scope.spawn(|| f.pairing.request(A))).collect();
                // The map and the ten requests each hold the pending prompt.
                let start = Instant::now();
                while f.pairing.state().pending.get(A).map_or(0, Arc::strong_count) < 11 {
                    assert!(start.elapsed() < DEADLINE);
                    thread::sleep(Duration::from_millis(1));
                }
                answer.send(decision).unwrap();
                for request in requests {
                    assert_eq!(request.join().unwrap(), decision);
                }
            });
            assert_eq!(f.ui.calls(), 1);
            assert_eq!(f.store.load().allowed_origins.len(), usize::from(decision == Decision::Approved));
            assert!(f.pairing.state().pending.is_empty());
        }
    }

    #[test]
    fn two_origins_prompt_in_parallel() {
        let (entered, entries) = mpsc::channel();
        let release = Arc::new(Barrier::new(3));
        let f = fixture(COOLDOWN, {
            let release = release.clone();
            move |origin| {
                entered.send(()).unwrap();
                release.wait();
                if origin == A { Decision::Approved } else { Decision::Refused }
            }
        });
        let f = Arc::new(f);
        let requests = [A, B].map(|origin| {
            let f = f.clone();
            thread::spawn(move || f.pairing.request(origin))
        });
        for _ in 0..2 {
            entries.recv_timeout(DEADLINE).expect("both prompts are open at the same time");
        }
        release.wait();
        assert_eq!(requests.map(|r| r.join().unwrap()), [Decision::Approved, Decision::Refused]);
        assert_eq!(f.store.load().allowed_origins, [A]);
    }

    #[test]
    fn fourth_origin_is_refused_while_three_prompts_are_open() {
        let (entered, entries) = mpsc::channel();
        let (answer, answers) = mpsc::channel();
        let answers = Mutex::new(answers);
        let f = fixture(COOLDOWN, move |_| {
            entered.send(()).unwrap();
            answers.lock().unwrap().recv_timeout(DEADLINE).unwrap()
        });
        thread::scope(|scope| {
            let requests = [A, B, "https://c.example.com"].map(|origin| {
                let request = scope.spawn(|| f.pairing.request(origin));
                entries.recv_timeout(DEADLINE).unwrap();
                request
            });
            // Answers what a fourth prompt would wait for, so that a failure does not hang.
            let fourth = scope.spawn(|| f.pairing.request("https://d.example.com"));
            while !fourth.is_finished() && f.ui.calls() < 4 {
                thread::sleep(Duration::from_millis(1));
            }
            let prompts = f.ui.calls();
            let joined = scope.spawn(|| f.pairing.request(A));
            let start = Instant::now();
            // The map and both requests hold the prompt of A.
            while f.pairing.state().pending.get(A).map_or(0, Arc::strong_count) < 3 {
                assert!(start.elapsed() < DEADLINE);
                thread::sleep(Duration::from_millis(1));
            }
            for _ in 0..prompts {
                answer.send(Decision::Approved).unwrap();
            }
            assert_eq!(fourth.join().unwrap(), Decision::Refused);
            assert_eq!(joined.join().unwrap(), Decision::Approved);
            assert_eq!(requests.map(|r| r.join().unwrap()), [Decision::Approved; 3]);
        });
        assert_eq!(f.ui.calls(), 3);
        // No cooldown: the site can ask as soon as a prompt is answered.
        answer.send(Decision::Approved).unwrap();
        assert_eq!(f.pairing.request("https://d.example.com"), Decision::Approved);
    }

    #[test]
    fn panic_in_the_ui_is_a_refusal_and_blocks_nothing() {
        let f = fixture(COOLDOWN, |origin| if origin == A { panic!("ui") } else { Decision::Approved });
        assert_eq!(f.pairing.request(A), Decision::Refused);
        assert_eq!(f.pairing.request(A), Decision::Refused);
        assert_eq!(f.ui.calls(), 1);
        assert_eq!(f.pairing.request(B), Decision::Approved);
    }
}
