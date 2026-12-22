use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;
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

pub struct ConfigStore {
    path: PathBuf,
    lock: Mutex<()>,
}

impl ConfigStore {
    pub fn new(path: PathBuf) -> Self {
        Self { path, lock: Mutex::new(()) }
    }

    pub fn load(&self) -> Config {
        let _guard = self.lock.lock().unwrap();
        self.read().unwrap_or_default()
    }

    pub fn update<R>(&self, f: impl FnOnce(&mut Config) -> R) -> io::Result<R> {
        let _guard = self.lock.lock().unwrap();
        let mut config = self.read()?;
        let result = f(&mut config);
        self.write(&config)?;
        Ok(result)
    }

    pub fn is_origin_allowed(&self, origin: &str) -> bool {
        self.load().allowed_origins.iter().any(|o| o == origin)
    }

    /// Missing or corrupt gives the defaults; an unreadable file is an error, so `update` never overwrites it.
    fn read(&self) -> io::Result<Config> {
        match fs::read(&self.path) {
            Ok(bytes) => Ok(serde_json::from_slice(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes)).unwrap_or_default()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Config::default()),
            Err(e) => Err(e),
        }
    }

    fn write(&self, config: &Config) -> io::Result<()> {
        // Flushed sibling then rename: a power cut leaves the old file or the new one, never half of it.
        let temp = self.path.with_extension("json.tmp");
        let mut file = fs::File::create(&temp)?;
        file.write_all(&serde_json::to_vec_pretty(config)?)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temp, &self.path)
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
    fn origin_match_is_exact_and_case_sensitive() {
        let (_dir, _path, store) = store();
        store.update(|c| c.allowed_origins.push("https://app.example.com".into())).unwrap();
        assert!(store.is_origin_allowed("https://app.example.com"));
        for origin in ["https://APP.example.com", "https://app.example.com/", "https://app.example", "https://other.example.com"] {
            assert!(!store.is_origin_allowed(origin), "{origin}");
        }
    }
}
