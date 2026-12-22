use std::path::Path;
use std::time::Duration;
use std::{fs, io};

use serde::{Deserialize, Deserializer};

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct Options {
    pub port_range: Vec<u16>,
    pub max_message_bytes: usize,
    pub max_jobs_per_connection: usize,
    pub max_queued_jobs: usize,
    pub max_active_connections: usize,
    #[serde(rename = "MaxRunSeconds", deserialize_with = "seconds")]
    pub max_run: Duration,
    #[serde(rename = "PairingPromptTimeoutSeconds", deserialize_with = "seconds")]
    pub pairing_prompt_timeout: Duration,
    #[serde(rename = "PairingRefusalCooldownMinutes", deserialize_with = "minutes")]
    pub pairing_refusal_cooldown: Duration,
    pub allow_insecure_origins: bool,
    pub log_level: String,
    pub language: String,
    #[serde(rename = "UpdateCheckIntervalHours", deserialize_with = "hours")]
    pub update_check_interval: Duration,
    #[serde(rename = "UpdateInitialDelaySeconds", deserialize_with = "seconds")]
    pub update_initial_delay: Duration,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            port_range: (8443..=8447).collect(),
            max_message_bytes: 20 * 1024 * 1024,
            max_jobs_per_connection: 5,
            max_queued_jobs: 100,
            max_active_connections: 32,
            max_run: Duration::from_secs(60),
            pairing_prompt_timeout: Duration::from_secs(60),
            pairing_refusal_cooldown: Duration::from_secs(5 * 60),
            allow_insecure_origins: false,
            log_level: "Information".into(),
            language: "auto".into(),
            update_check_interval: Duration::from_secs(6 * 3600),
            update_initial_delay: Duration::from_secs(30),
        }
    }
}

impl Options {
    pub fn parse(json: &str) -> Result<Self, String> {
        #[derive(Deserialize)]
        struct File {
            #[serde(default, rename = "PrintAgent")]
            options: Options,
        }
        // Notepad and PowerShell may save the file with a BOM, which serde_json rejects.
        let options = serde_json::from_str::<File>(json.trim_start_matches('\u{feff}')).map_err(|e| e.to_string())?.options;
        if options.port_range.is_empty() { Err("PortRange is empty".into()) } else { Ok(options) }
    }

    /// Reads `appsettings.json` in `dir`. The string is a warning to log once a logger exists.
    pub fn load(dir: &Path) -> (Self, Option<String>) {
        let parsed = match fs::read_to_string(dir.join("appsettings.json")) {
            Ok(json) => Self::parse(&json),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return (Self::default(), None),
            Err(e) => Err(e.to_string()),
        };
        match parsed {
            Ok(options) => (options, None),
            Err(e) => (Self::default(), Some(format!("Invalid appsettings.json, using the default options: {e}"))),
        }
    }
}

// u32 so that the conversion to seconds cannot overflow.
fn seconds<'de, D: Deserializer<'de>>(d: D) -> Result<Duration, D::Error> {
    u32::deserialize(d).map(|n| Duration::from_secs(n.into()))
}

fn minutes<'de, D: Deserializer<'de>>(d: D) -> Result<Duration, D::Error> {
    seconds(d).map(|n| n * 60)
}

fn hours<'de, D: Deserializer<'de>>(d: D) -> Result<Duration, D::Error> {
    seconds(d).map(|n| n * 3600)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: u64 = 60;

    #[test]
    fn empty_object_gives_the_defaults() {
        let o = Options::parse("{}").unwrap();
        assert_eq!(o.port_range, [8443, 8444, 8445, 8446, 8447]);
        assert_eq!(o.max_message_bytes, 20_971_520);
        assert_eq!(o.max_jobs_per_connection, 5);
        assert_eq!(o.max_queued_jobs, 100);
        assert_eq!(o.max_active_connections, 32);
        assert_eq!(o.max_run, Duration::from_secs(60));
        assert_eq!(o.pairing_prompt_timeout, Duration::from_secs(60));
        assert_eq!(o.pairing_refusal_cooldown, Duration::from_secs(5 * MIN));
        assert!(!o.allow_insecure_origins);
        assert_eq!(o.log_level, "Information");
        assert_eq!(o.language, "auto");
        assert_eq!(o.update_check_interval, Duration::from_secs(6 * 60 * MIN));
        assert_eq!(o.update_initial_delay, Duration::from_secs(30));
    }

    #[test]
    fn every_key_overrides_its_default() {
        let json = r#"{ "PrintAgent": {
            "PortRange": [9001, 9002], "MaxMessageBytes": 1024, "MaxJobsPerConnection": 2, "MaxQueuedJobs": 7, "MaxActiveConnections": 3, "MaxRunSeconds": 11,
            "PairingPromptTimeoutSeconds": 12, "PairingRefusalCooldownMinutes": 13, "AllowInsecureOrigins": true, "LogLevel": "Debug", "Language": "fr",
            "UpdateRepoUrl": "https://example.com", "UpdateCheckIntervalHours": 14, "UpdateAllowPrerelease": false, "UpdateInitialDelaySeconds": 15 } }"#;
        let expected = Options {
            port_range: vec![9001, 9002],
            max_message_bytes: 1024,
            max_jobs_per_connection: 2,
            max_queued_jobs: 7,
            max_active_connections: 3,
            max_run: Duration::from_secs(11),
            pairing_prompt_timeout: Duration::from_secs(12),
            pairing_refusal_cooldown: Duration::from_secs(13 * MIN),
            allow_insecure_origins: true,
            log_level: "Debug".into(),
            language: "fr".into(),
            update_check_interval: Duration::from_secs(14 * 60 * MIN),
            update_initial_delay: Duration::from_secs(15),
        };
        assert_eq!(Options::parse(json).unwrap(), expected);
    }

    #[test]
    fn invalid_file_gives_the_defaults_and_a_warning() {
        for json in [
            "{ not json",
            "",
            r#"{"PrintAgent":{"MaxQueuedJobs":"many"}}"#,
            r#"{"PrintAgent":{"PortRange":[70000]}}"#,
            r#"{"PrintAgent":{"PortRange":[]}}"#,
            r#"{"PrintAgent":{"MaxRunSeconds":-1}}"#,
        ] {
            let dir = tempfile::tempdir().unwrap();
            fs::write(dir.path().join("appsettings.json"), json).unwrap();
            let (options, warning) = Options::load(dir.path());
            assert_eq!(options, Options::default(), "{json}");
            assert!(warning.is_some_and(|w| w.contains("appsettings.json")), "{json}");
        }
    }

    #[test]
    fn missing_file_gives_the_defaults_without_a_warning() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(Options::load(dir.path()), (Options::default(), None));
    }

    #[test]
    fn bom_is_accepted() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("appsettings.json"), "\u{feff}{\"PrintAgent\":{\"MaxQueuedJobs\":7}}").unwrap();
        let (options, warning) = Options::load(dir.path());
        assert_eq!((options.max_queued_jobs, warning), (7, None));
    }
}
