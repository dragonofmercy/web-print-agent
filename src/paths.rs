use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use std::{env, fs, io};

use windows::Win32::Foundation::{CloseHandle, HANDLE, HLOCAL, LocalFree};
use windows::Win32::Security::Authorization::{ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1, SE_FILE_OBJECT, SetNamedSecurityInfoW};
use windows::Win32::Security::{ACL, DACL_SECURITY_INFORMATION, GetSecurityDescriptorDacl, GetTokenInformation, PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, TOKEN_QUERY, TOKEN_USER, TokenUser};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::Win32::UI::Shell::{FOLDERID_LocalAppData, FOLDERID_RoamingAppData, KF_FLAG_DEFAULT, SHGetKnownFolderPath};
use windows::core::{BOOL, GUID, HSTRING, PWSTR};

pub struct Paths {
    pub root: PathBuf,
}

impl Paths {
    /// `%APPDATA%\PrintAgent`
    pub fn app() -> Self {
        Self::new(known_folder(&FOLDERID_RoamingAppData).join("PrintAgent"))
    }

    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    pub fn config(&self) -> PathBuf {
        self.root.join("config.json")
    }

    pub fn cert(&self) -> PathBuf {
        self.root.join("cert.der")
    }

    pub fn key(&self) -> PathBuf {
        self.root.join("key.dpapi")
    }

    pub fn logs(&self) -> PathBuf {
        self.root.join("logs")
    }

    /// Creates the directories, then restricts them. The inner error is a warning: some file systems have no ACL.
    pub fn ensure_layout(&self) -> io::Result<Result<(), String>> {
        fs::create_dir_all(self.logs())?;
        Ok(restrict(&self.root).map_err(|e| format!("Could not apply restrictive ACL to '{}': {e}", self.root.display())))
    }
}

/// Asked from the shell, not the environment: uninstalling deletes one of these directories, updating runs a file of the other.
fn known_folder(id: &GUID) -> PathBuf {
    unsafe {
        let raw = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).expect("no application data folder");
        let path = raw.to_hstring().to_os_string();
        CoTaskMemFree(Some(raw.0.cast()));
        path.into()
    }
}

/// `%LOCALAPPDATA%\PrintAgent\updates`, the downloaded setups.
pub fn update_cache() -> PathBuf {
    known_folder(&FOLDERID_LocalAppData).join("PrintAgent").join("updates")
}

/// Full control for the user, SYSTEM and Administrators only, inherited by the children.
fn restrict(dir: &Path) -> windows::core::Result<()> {
    let sddl = format!("D:P(A;OICI;FA;;;{})(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)", current_user_sid()?);
    unsafe {
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        ConvertStringSecurityDescriptorToSecurityDescriptorW(&HSTRING::from(sddl), SDDL_REVISION_1, &mut descriptor, None)?;
        let (mut present, mut defaulted) = (BOOL(0), BOOL(0));
        let mut dacl: *mut ACL = std::ptr::null_mut();
        let result = GetSecurityDescriptorDacl(descriptor, &mut present, &mut dacl, &mut defaulted)
            .and_then(|()| SetNamedSecurityInfoW(&HSTRING::from(dir), SE_FILE_OBJECT, DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION, None, None, Some(dacl), None).ok());
        LocalFree(Some(HLOCAL(descriptor.0)));
        result
    }
}

fn current_user_sid() -> windows::core::Result<String> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
        // TOKEN_USER followed by a SID of at most 68 bytes; u64 for the alignment.
        let mut buffer = [0u64; 16];
        let mut length = 0;
        let result = GetTokenInformation(token, TokenUser, Some(buffer.as_mut_ptr().cast()), size_of_val(&buffer) as u32, &mut length);
        let _ = CloseHandle(token);
        result?;
        let mut text = PWSTR::null();
        ConvertSidToStringSidW((*buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid, &mut text)?;
        let sid = text.to_hstring().to_string();
        LocalFree(Some(HLOCAL(text.0.cast())));
        Ok(sid)
    }
}

/// `SumatraPDF.exe`, shipped beside the executable.
pub fn sumatra() -> PathBuf {
    env::current_exe().expect("no path for the current executable").with_file_name("SumatraPDF.exe")
}

/// Deletes as much as possible, links included but never their targets. True when nothing is left.
pub fn delete_tree(root: &Path) -> bool {
    use std::os::windows::fs::FileTypeExt;
    let kind = match fs::symlink_metadata(root) {
        Ok(metadata) => metadata.file_type(),
        Err(e) => return e.kind() == io::ErrorKind::NotFound,
    };
    // is_dir is false for junctions and symbolic links
    if kind.is_dir() {
        for entry in fs::read_dir(root).into_iter().flatten().flatten() {
            delete_tree(&entry.path());
        }
    }
    if kind.is_dir() || kind.is_symlink_dir() { fs::remove_dir(root) } else { fs::remove_file(root) }.is_ok()
}

/// Deletes the `printagent-*.pdf` files older than `age` that the agent left in `temp`.
pub fn clean_orphan_pdfs(temp: &Path, age: Duration) {
    let limit = SystemTime::now() - age;
    for entry in fs::read_dir(temp).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let old = entry.metadata().and_then(|m| m.modified()).is_ok_and(|modified| modified < limit);
        if old && name.starts_with("printagent-") && name.ends_with(".pdf") {
            let _ = fs::remove_file(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;
    use windows::Win32::Security::Authorization::{ConvertSecurityDescriptorToStringSecurityDescriptorW, GetNamedSecurityInfoW};
    use windows::Win32::Security::PSECURITY_DESCRIPTOR;

    /// DACL flags and sorted entries of `path`, in SDDL.
    fn dacl(path: &Path) -> (String, Vec<String>) {
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        let mut text = PWSTR::null();
        let sddl = unsafe {
            GetNamedSecurityInfoW(&HSTRING::from(path), SE_FILE_OBJECT, DACL_SECURITY_INFORMATION, None, None, None, None, &mut descriptor).ok().unwrap();
            ConvertSecurityDescriptorToStringSecurityDescriptorW(descriptor, SDDL_REVISION_1, DACL_SECURITY_INFORMATION, &mut text, None).unwrap();
            let sddl = text.to_string().unwrap();
            LocalFree(Some(HLOCAL(text.0.cast())));
            LocalFree(Some(HLOCAL(descriptor.0)));
            sddl
        };
        let (flags, entries) = sddl.strip_prefix("D:").unwrap().split_once('(').unwrap();
        let mut entries: Vec<_> = entries.trim_end_matches(')').split(")(").map(String::from).collect();
        entries.sort();
        (flags.into(), entries)
    }

    fn expected(flags: &str) -> Vec<String> {
        let mut entries: Vec<_> = [current_user_sid().unwrap().as_str(), "SY", "BA"].iter().map(|sid| format!("A;{flags};FA;;;{sid}")).collect();
        entries.sort();
        entries
    }

    #[test]
    fn ensure_layout_restricts_the_root_and_its_children() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(dir.path().join("PrintAgent"));
        for _ in 0..2 {
            paths.ensure_layout().unwrap().unwrap();
            let (flags, entries) = dacl(&paths.root);
            assert!(flags.contains('P'), "{flags}");
            assert_eq!(entries, expected("OICI"));
        }
        fs::write(paths.config(), "{}").unwrap();
        assert_eq!(dacl(&paths.config()).1, expected("ID"));
        assert_eq!(dacl(&paths.logs()).1, expected("OICIID"));
    }

    #[test]
    fn delete_tree_removes_everything_but_link_targets() {
        let dir = tempfile::tempdir().unwrap();
        let (root, target) = (dir.path().join("root"), dir.path().join("target"));
        fs::create_dir_all(root.join("logs")).unwrap();
        fs::create_dir(&target).unwrap();
        fs::write(target.join("keep.txt"), "x").unwrap();
        let read_only = root.join("logs").join("a.log");
        fs::write(&read_only, "x").unwrap();
        let mut permissions = fs::metadata(&read_only).unwrap().permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&read_only, permissions).unwrap();
        assert!(Command::new("cmd").args(["/c", "mklink", "/J"]).args([root.join("link"), target.clone()]).output().unwrap().status.success());

        assert!(delete_tree(&root));
        assert!(!root.exists());
        assert!(target.join("keep.txt").exists());
        assert!(delete_tree(&root), "an absent root counts as deleted");
    }

    #[test]
    fn delete_tree_skips_a_locked_file() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        fs::create_dir(&root).unwrap();
        for name in ["a", "b", "c"] {
            fs::write(root.join(name), "x").unwrap();
        }
        let _locked = fs::OpenOptions::new().read(true).share_mode(0).open(root.join("b")).unwrap();
        assert!(!delete_tree(&root));
        assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
    }

    #[test]
    fn clean_orphan_pdfs_removes_only_old_agent_files() {
        let dir = tempfile::tempdir().unwrap();
        let now = SystemTime::now();
        for (name, hours) in [("printagent-x.pdf", 25), ("printagent-y.pdf", 23), ("other.pdf", 25), ("printagent-z.txt", 25)] {
            let file = fs::File::create(dir.path().join(name)).unwrap();
            file.set_modified(now - Duration::from_secs(hours * 3600)).unwrap();
        }
        clean_orphan_pdfs(dir.path(), Duration::from_secs(24 * 3600));
        let mut left: Vec<_> = fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        left.sort();
        assert_eq!(left, ["other.pdf", "printagent-y.pdf", "printagent-z.txt"]);
    }
}
