use std::io::Write;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::{fs, io};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct Config {
    pub allowed_origins: Vec<String>,
    pub cert_thumbprint: Option<String>,
    /// Replaced certificates that Windows still trusts.
    pub stale_cert_thumbprints: Vec<String>,
    pub auto_update: bool,
    /// Last version installed without a click, tried only once.
    pub last_update_attempt: Option<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            allowed_origins: Vec::new(),
            cert_thumbprint: None,
            stale_cert_thumbprints: Vec::new(),
            auto_update: true,
            last_update_attempt: None,
        }
    }
}

type Saved = Box<dyn Fn(&Config) + Send + Sync>;

pub struct ConfigStore {
    path: PathBuf,
    lock: Mutex<()>,
    saved: OnceLock<Saved>,
}

impl ConfigStore {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            lock: Mutex::new(()),
            saved: OnceLock::new(),
        }
    }

    /// Calls `saved` after each write, in the order of the writes. It must not use the store. Only the first call counts.
    pub fn on_save(&self, saved: impl Fn(&Config) + Send + Sync + 'static) {
        let _ = self.saved.set(Box::new(saved));
    }

    pub fn load(&self) -> Config {
        self.try_load().unwrap_or_else(|e| {
            tracing::warn!("{e}, using the default configuration");
            Config::default()
        })
    }

    /// The error is a file that exists but cannot be read or parsed.
    pub fn try_load(&self) -> Result<Config, String> {
        let _guard = self.guard();
        match self.read() {
            Ok(Ok(config)) => Ok(config),
            Ok(Err(e)) => Err(format!("Invalid {}: {e}", self.path.display())),
            Err(e) => Err(format!("Could not read {}: {e}", self.path.display())),
        }
    }

    pub fn update<R>(&self, f: impl FnOnce(&mut Config) -> R) -> io::Result<R> {
        let _guard = self.guard();
        let mut config = match self.read()? {
            Ok(config) => config,
            Err(e) => {
                // The write below replaces the file: keep the origins and thumbprints it may still hold.
                let copy = self.path.with_extension("json.bad");
                fs::copy(&self.path, &copy)?;
                tracing::warn!("Invalid {}, kept as {}: {e}", self.path.display(), copy.display());
                Config::default()
            }
        };
        let result = f(&mut config);
        self.write(&config)?;
        if let Some(saved) = self.saved.get() {
            saved(&config);
        }
        Ok(result)
    }

    pub fn is_origin_allowed(&self, origin: &str) -> bool {
        self.load().allowed_origins.iter().any(|o| o == origin)
    }

    /// The lock guards the file, not data in memory, so a panic in an `update` closure leaves nothing inconsistent.
    fn guard(&self) -> MutexGuard<'_, ()> {
        self.lock.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Missing or empty gives the defaults. The outer error is an unreadable file, the inner one a file that does not parse.
    fn read(&self) -> io::Result<serde_json::Result<Config>> {
        match fs::read(&self.path) {
            Ok(bytes) if bytes.is_empty() => Ok(Ok(Config::default())),
            Ok(bytes) => Ok(serde_json::from_slice(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes))),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Ok(Config::default())),
            Err(e) => Err(e),
        }
    }

    fn write(&self, config: &Config) -> io::Result<()> {
        // Flushed sibling then rename: a power cut leaves the old file or the new one, never half of it.
        let temp = self.path.with_extension("json.tmp");
        let replace = || {
            let mut file = fs::File::create(&temp)?;
            file.write_all(&serde_json::to_vec_pretty(config)?)?;
            file.sync_all()?;
            drop(file);
            fs::rename(&temp, &self.path)
        };
        replace().inspect_err(|_| {
            let _ = fs::remove_file(&temp);
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, PathBuf, ConfigStore) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        let store = ConfigStore::new(path.clone());
        (dir, path, store)
    }

    #[test]
    fn missing_empty_and_corrupt_files_give_the_defaults() {
        let (_dir, path, store) = store();
        assert_eq!(store.load(), Config::default());
        assert!(store.load().auto_update);
        for content in [&b""[..], b"{\"AllowedOrigins\":[\"https://a", b"null", b"\xff\xfe"] {
            fs::write(&path, content).unwrap();
            assert_eq!(store.load(), Config::default());
            assert_eq!(store.try_load().is_ok(), content.is_empty());
        }
    }

    #[test]
    fn bom_unknown_and_absent_keys_are_accepted() {
        let (_dir, path, store) = store();
        fs::write(&path, "\u{feff}{\"AllowedOrigins\":[\"https://a.test\"],\"LastBoundPort\":8443}").unwrap();
        assert_eq!(
            store.load(),
            Config {
                allowed_origins: vec!["https://a.test".into()],
                ..Config::default()
            }
        );
    }

    #[test]
    fn update_round_trips_and_leaves_only_the_config_file() {
        let (dir, path, store) = store();
        let expected = Config {
            allowed_origins: vec!["https://b.test".into(), "https://a.test".into()],
            cert_thumbprint: Some("AB".into()),
            stale_cert_thumbprints: vec!["CD".into()],
            auto_update: false,
            last_update_attempt: Some("0.2.1".into()),
        };
        assert_eq!(store.update(|c| std::mem::replace(c, expected.clone())).unwrap(), Config::default());
        assert_eq!(store.update(|c| c.allowed_origins.len()).unwrap(), 2);
        assert_eq!(ConfigStore::new(path.clone()).load(), expected);

        let json: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        let mut keys: Vec<_> = json.as_object().unwrap().keys().map(String::as_str).collect();
        keys.sort();
        assert_eq!(keys, ["AllowedOrigins", "AutoUpdate", "CertThumbprint", "LastUpdateAttempt", "StaleCertThumbprints"]);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn update_does_not_reset_a_file_it_cannot_read() {
        let (_dir, path, store) = store();
        store.update(|c| c.allowed_origins.push("https://a.test".into())).unwrap();
        {
            use std::os::windows::fs::OpenOptionsExt;
            let _exclusive = fs::OpenOptions::new().read(true).share_mode(0).open(&path).unwrap();
            assert!(store.update(|c| c.auto_update = false).is_err());
        }
        assert!(store.is_origin_allowed("https://a.test"));
    }

    #[test]
    fn update_keeps_a_copy_of_a_file_that_does_not_parse() {
        let (_dir, path, store) = store();
        let original = br#"{"AutoUpdate":"false","AllowedOrigins":["https://a.test"]}"#;
        fs::write(&path, original).unwrap();
        store.update(|c| c.allowed_origins.push("https://b.test".into())).unwrap();
        assert_eq!(fs::read(path.with_extension("json.bad")).unwrap(), original);
        assert_eq!(store.load().allowed_origins, ["https://b.test"]);
    }

    #[test]
    fn update_fails_when_the_copy_fails() {
        let (_dir, path, store) = store();
        fs::write(&path, "{ not json").unwrap();
        fs::create_dir(path.with_extension("json.bad")).unwrap();
        assert!(store.update(|c| c.auto_update = false).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"{ not json");
    }

    #[test]
    fn failed_rename_leaves_no_temporary_file() {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 1;
        let (dir, path, store) = store();
        fs::write(&path, "{}").unwrap();
        let _in_use = fs::OpenOptions::new().read(true).share_mode(FILE_SHARE_READ).open(&path).unwrap();
        assert!(store.update(|c| c.auto_update = false).is_err());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn panic_in_update_does_not_break_later_calls() {
        let (_dir, _path, store) = store();
        store.update(|c| c.allowed_origins.push("https://a.test".into())).unwrap();
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| store.update(|_| panic!("closure"))));
        assert!(panicked.is_err());
        assert!(store.is_origin_allowed("https://a.test"));
    }

    #[test]
    fn origin_match_is_exact_and_case_sensitive() {
        let (_dir, _path, store) = store();
        store.update(|c| c.allowed_origins.push("https://app.example.com".into())).unwrap();
        assert!(store.is_origin_allowed("https://app.example.com"));
        for origin in ["https://APP.example.com", "https://app.example.com/", "https://app.example", "https://other.example.com"] {
            assert!(!store.is_origin_allowed(origin), "{origin}");
        }
    }

    #[test]
    fn on_save_gets_every_saved_config_and_no_failed_one() {
        let dir = tempfile::tempdir().unwrap();
        let store = ConfigStore::new(dir.path().join("config.json"));
        let (sent, saved) = std::sync::mpsc::channel();
        store.on_save(move |config| sent.send(config.auto_update).unwrap());
        store.update(|c| c.auto_update = false).unwrap();
        store.update(|c| c.auto_update = true).unwrap();
        fs::remove_file(dir.path().join("config.json")).unwrap();
        fs::create_dir(dir.path().join("config.json")).unwrap();
        store.update(|c| c.auto_update = false).unwrap_err();
        assert_eq!(saved.try_iter().collect::<Vec<_>>(), [false, true]);
    }
}
