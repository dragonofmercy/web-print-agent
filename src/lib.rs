pub mod bootstrap;
pub mod cert;
pub mod config;
pub mod conn;
pub mod error;
pub mod feed;
pub mod install;
pub mod jobs;
pub mod options;
pub mod origin;
pub mod pairing;
pub mod paths;
pub mod printers;
pub mod rpc;
pub mod server;
pub mod strings;
pub mod sumatra;
pub mod ui;
pub mod updates;

/// The data stays valid when a callback panics.
pub(crate) fn lock<T>(mutex: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}
