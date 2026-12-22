//! The installed copy: how it is recognized, and what it removes when it is uninstalled.

use std::path::Path;
use std::{env, fs, io};

use fastframe_autostart::Autostart;
use winreg::RegKey;
use winreg::enums::{HKEY_CURRENT_USER, KEY_SET_VALUE};

use crate::config::{Config, ConfigStore};
use crate::paths::{Paths, delete_tree, update_cache};

/// The name of the agent for the instance slot, the notifications and the `Run` value of Windows.
pub const APP_ID: &str = "PrintAgent";

pub const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\PrintAgent";

/// The executable sits in the folder that the setup recorded, so it can update itself.
pub fn is_installed() -> bool {
    let location = RegKey::predef(HKEY_CURRENT_USER).open_subkey(UNINSTALL_KEY).and_then(|key| key.get_value::<String, _>("InstallLocation"));
    location.is_ok_and(|location| env::current_exe().is_ok_and(|exe| location_matches(&location, &exe)))
}

/// Case and one trailing backslash are ignored.
fn location_matches(location: &str, exe: &Path) -> bool {
    let location = location.strip_suffix('\\').unwrap_or(location);
    !location.is_empty() && exe.parent().and_then(Path::to_str).is_some_and(|dir| dir.eq_ignore_ascii_case(location))
}

/// The start of the agent with Windows. Its calls block on the registry.
pub fn autostart() -> Autostart {
    Autostart::new(APP_ID, APP_ID)
}

/// Removes the start with Windows and what Windows keeps to show the notifications.
pub fn remove_registrations() {
    let user = RegKey::predef(HKEY_CURRENT_USER);
    let delete_value = |key: &str| user.open_subkey_with_flags(key, KEY_SET_VALUE)?.delete_value(APP_ID);
    // Each on its own: `Autostart::set` leaves the second value when it cannot remove the first.
    let removals = [
        ("start with Windows", delete_value(r"Software\Microsoft\Windows\CurrentVersion\Run")),
        ("Task Manager setting of the start", delete_value(r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run")),
        ("notification registry key", user.delete_subkey_all(format!(r"Software\Classes\AppUserModelId\{APP_ID}"))),
        ("notification logo", fs::remove_file(update_cache().with_file_name("notification-logo.png"))),
    ];
    for (what, removal) in removals {
        if let Err(e) = removal
            && e.kind() != io::ErrorKind::NotFound
        {
            tracing::warn!("Could not remove the {what}: {e}");
        }
    }
}

/// Removes the certificates from the trusted roots, then the data folder. A step that fails does not stop the others.
pub fn unregister(paths: &Paths, untrust: &dyn Fn(&str) -> Result<(), String>) {
    let config = ConfigStore::new(paths.config()).try_load().unwrap_or_else(|e| {
        tracing::error!("{e}. A certificate of PrintAgent may be left in the trusted roots");
        Config::default()
    });
    for thumbprint in config.cert_thumbprint.iter().chain(&config.stale_cert_thumbprints) {
        if let Err(e) = untrust(thumbprint) {
            tracing::warn!("{e}");
        }
    }
    if !delete_tree(&paths.root) {
        tracing::warn!("Could not delete all of {}", paths.root.display());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[test]
    fn location_matching() {
        let exe = Path::new(r"C:\Apps\Print Agent\PrintAgent.exe");
        assert!(location_matches(r"C:\Apps\Print Agent", exe));
        assert!(location_matches(r"c:\apps\print agent\", exe));
        assert!(!location_matches(r"C:\Apps\Print Agent", Path::new(r"C:\Apps\Print Agent\sub\PrintAgent.exe")));
        assert!(!location_matches(r"C:\Apps\Print", exe));
        assert!(!location_matches("", exe));
        assert!(!location_matches("", Path::new("PrintAgent.exe")));
    }

    #[test]
    fn a_test_binary_is_not_installed() {
        assert!(!is_installed());
    }

    #[test]
    fn unregister_removes_the_certificates_then_the_folder() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(dir.path().join("PrintAgent"));
        std::fs::create_dir_all(paths.logs()).unwrap();
        ConfigStore::new(paths.config())
            .update(|c| {
                c.cert_thumbprint = Some("C".into());
                c.stale_cert_thumbprints = vec!["A".into(), "B".into()];
            })
            .unwrap();
        let removed = RefCell::new(Vec::new());
        unregister(&paths, &|thumbprint| {
            assert!(paths.config().exists(), "the folder goes last");
            removed.borrow_mut().push(thumbprint.to_string());
            Err("refused".into())
        });
        assert_eq!(*removed.borrow(), ["C", "A", "B"]);
        assert!(!paths.root.exists());
    }

    #[test]
    fn unregister_removes_the_folder_of_a_damaged_config() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(dir.path().join("PrintAgent"));
        std::fs::create_dir(&paths.root).unwrap();
        std::fs::write(paths.config(), "{ not json").unwrap();
        unregister(&paths, &|_| panic!("no thumbprint is known"));
        assert!(!paths.root.exists());
    }

    #[test]
    fn unregister_accepts_a_missing_folder() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(dir.path().join("PrintAgent"));
        unregister(&paths, &|_| panic!("nothing to remove"));
        assert!(!paths.root.exists());
    }
}
