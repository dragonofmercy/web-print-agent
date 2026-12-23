//! Work off the UI thread that always gives an answer, even when it panics or hangs.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc::{self, Sender};
use std::thread;
use std::time::Duration;

type Work = Box<dyn FnOnce() + Send>;

/// Runs `work`, then `panicked` if it did.
pub fn guard(work: impl FnOnce(), panicked: impl FnOnce()) {
    if catch_unwind(AssertUnwindSafe(work)).is_err() {
        panicked();
    }
}

/// Runs the changes one by one on one thread, in the order they came.
pub struct Changes(Sender<Work>);

impl Changes {
    pub fn spawn() -> Self {
        let (changes, queued) = mpsc::channel::<Work>();
        thread::spawn(move || queued.into_iter().for_each(|change| change()));
        Self(changes)
    }

    pub fn push(&self, work: impl FnOnce() + Send + 'static, panicked: impl FnOnce() + Send + 'static) {
        let _ = self.0.send(Box::new(move || guard(work, panicked)));
    }

    /// Waits for the changes queued so far. False when they take longer than `limit`.
    pub fn finish(&self, limit: Duration) -> bool {
        let (done, finished) = mpsc::channel();
        self.push(
            move || {
                let _ = done.send(());
            },
            || {},
        );
        finished.recv_timeout(limit).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only reached when a test fails.
    const DEADLINE: Duration = Duration::from_secs(10);

    #[test]
    fn changes_run_in_order_and_survive_a_panic() {
        let changes = Changes::spawn();
        let (sent, order) = mpsc::channel();
        for i in 0..4 {
            let (done, panicked) = (sent.clone(), sent.clone());
            changes.push(
                move || {
                    assert!(i != 1, "expected");
                    done.send(i).unwrap();
                },
                move || panicked.send(10 + i).unwrap(),
            );
        }
        assert!(changes.finish(DEADLINE));
        assert_eq!(order.try_iter().collect::<Vec<_>>(), [0, 11, 2, 3]);
    }

    #[test]
    fn finish_does_not_wait_for_ever() {
        let changes = Changes::spawn();
        let (open, gate) = mpsc::channel::<()>();
        changes.push(
            move || {
                let _ = gate.recv_timeout(DEADLINE);
            },
            || {},
        );
        assert!(!changes.finish(Duration::from_millis(20)));
        open.send(()).unwrap();
        assert!(changes.finish(DEADLINE));
    }
}
