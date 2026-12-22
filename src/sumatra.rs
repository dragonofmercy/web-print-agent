use std::ffi::OsString;
use std::io::Read;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::thread;
use std::time::Duration;

use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::JobObjects::{AssignProcessToJobObject, CreateJobObjectW, TerminateJobObject};
use windows::Win32::System::Threading::{CREATE_NO_WINDOW, WaitForSingleObject};
use windows::core::{Owned, PCWSTR};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Orientation {
    Default,
    Portrait,
    Landscape,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Duplex {
    None,
    Long,
    Short,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Scale {
    Fit,
    Shrink,
    NoScale,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PrintOptions {
    pub copies: i32,
    pub paper_size: Option<String>,
    pub color: bool,
    pub orientation: Orientation,
    pub duplex: Option<Duplex>,
    pub bin: Option<String>,
    pub pages: Option<String>,
    pub scale: Option<Scale>,
}

impl Default for PrintOptions {
    fn default() -> Self {
        Self {
            copies: 1,
            paper_size: None,
            color: true,
            orientation: Orientation::Default,
            duplex: None,
            bin: None,
            pages: None,
            scale: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RunResult {
    pub exit_code: i32,
    pub stderr: String,
}

pub trait Runner: Send + Sync {
    /// Prints `pdf` and blocks until the print engine ends.
    fn run(&self, printer: &str, pdf: &Path, options: &PrintOptions) -> Result<RunResult, String>;
}

pub struct Sumatra {
    pub exe: PathBuf,
    pub timeout: Duration,
}

impl Runner for Sumatra {
    fn run(&self, printer: &str, pdf: &Path, options: &PrintOptions) -> Result<RunResult, String> {
        if !self.exe.is_file() {
            return Err(format!("PDF engine not found at {}. SumatraPDF.exe ships next to PrintAgent.exe.", self.exe.display()));
        }
        let mut command = Command::new(&self.exe);
        command.args(build_args(printer, pdf, options));
        run_with_timeout(command, self.timeout.max(Duration::from_secs(1)))
    }
}

pub fn build_args(printer: &str, pdf: &Path, options: &PrintOptions) -> Vec<OsString> {
    let mut settings = Vec::new();
    if options.copies > 1 {
        settings.push(format!("{}x", options.copies));
    }
    if let Some(paper) = &options.paper_size {
        settings.push(format!("paper={paper}"));
    }
    if !options.color {
        settings.push("monochrome".into());
    }
    match options.orientation {
        Orientation::Default => {}
        Orientation::Portrait => settings.push("portrait".into()),
        Orientation::Landscape => settings.push("landscape".into()),
    }
    match options.duplex {
        None => {}
        Some(Duplex::None) => settings.push("simplex".into()),
        Some(Duplex::Long) => settings.push("duplexlong".into()),
        Some(Duplex::Short) => settings.push("duplexshort".into()),
    }
    if let Some(bin) = &options.bin {
        settings.push(format!("bin={bin}"));
    }
    settings.extend(options.pages.clone());
    match options.scale {
        None => {}
        Some(Scale::Fit) => settings.push("fit".into()),
        Some(Scale::Shrink) => settings.push("shrink".into()),
        Some(Scale::NoScale) => settings.push("noscale".into()),
    }

    let mut args = vec!["-print-to".into(), printer.into()];
    if !settings.is_empty() {
        args.extend(["-print-settings".into(), settings.join(",").into()]);
    }
    args.extend(["-silent".into(), pdf.into()]);
    args
}

/// Kept from stderr; the rest is read and dropped.
const STDERR_LIMIT: usize = 64 * 1024;

/// Runs `command` without a window. At the timeout its whole process tree is killed and the exit code is -1.
pub fn run_with_timeout(mut command: Command, timeout: Duration) -> Result<RunResult, String> {
    command.creation_flags(CREATE_NO_WINDOW.0).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
    let mut child = command.spawn().map_err(|e| format!("Failed to start child process: {e}"))?;
    // shortcut: a process started before this call escapes the job, start suspended if the engine ever spawns one that early
    let job = job_for(&child).inspect_err(|e| tracing::warn!("No job object for the print engine: {e}")).ok();

    let mut pipe = child.stderr.take().expect("stderr is piped");
    let stderr = Arc::new(Mutex::new(Vec::new()));
    let (done, drained) = mpsc::channel::<()>();
    thread::spawn({
        let stderr = stderr.clone();
        move || {
            let _done = done;
            let mut chunk = [0; 4096];
            while let Ok(n @ 1..) = pipe.read(&mut chunk) {
                let mut kept = stderr.lock().unwrap_or_else(PoisonError::into_inner);
                let room = STDERR_LIMIT - kept.len();
                kept.extend_from_slice(&chunk[..n.min(room)]);
            }
        }
    });

    let exited = wait(&child, timeout);
    if !exited {
        let killed = match &job {
            Some(job) => unsafe { TerminateJobObject(**job, 1) }.map_err(|e| e.to_string()),
            None => child.kill().map_err(|e| e.to_string()),
        };
        if let Err(e) = killed {
            tracing::warn!("Could not stop the print engine: {e}");
        }
        // The end releases the PDF, which the caller deletes.
        wait(&child, Duration::from_secs(5));
    }
    // A grandchild can hold the pipe open long after the child.
    let _ = drained.recv_timeout(Duration::from_secs(1));
    let stderr = String::from_utf8_lossy(&stderr.lock().unwrap_or_else(PoisonError::into_inner)).into_owned();

    if exited {
        let status = child.wait().map_err(|e| e.to_string())?;
        Ok(RunResult { exit_code: status.code().unwrap_or(-1), stderr })
    } else {
        Ok(RunResult {
            exit_code: -1,
            stderr: format!("timed out after {:.0}s. {stderr}", timeout.as_secs_f64()).trim().into(),
        })
    }
}

/// A new job object that holds `child` and the processes it starts from now on.
fn job_for(child: &Child) -> windows::core::Result<Owned<HANDLE>> {
    unsafe {
        let job = Owned::new(CreateJobObjectW(None, PCWSTR::null())?);
        AssignProcessToJobObject(*job, HANDLE(child.as_raw_handle()))?;
        Ok(job)
    }
}

/// True when `child` ended in time. A failed wait counts as a timeout.
fn wait(child: &Child, timeout: Duration) -> bool {
    let timeout = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX);
    unsafe { WaitForSingleObject(HANDLE(child.as_raw_handle()), timeout) == WAIT_OBJECT_0 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::Instant;

    fn args(options: PrintOptions) -> Vec<OsString> {
        build_args("HP LaserJet", Path::new(r"C:\temp\file.pdf"), &options)
    }

    fn settings(options: PrintOptions) -> String {
        let args = args(options);
        assert_eq!(args.len(), 6);
        assert_eq!(args[2], "-print-settings");
        args[3].to_str().unwrap().into()
    }

    #[test]
    fn default_options_add_no_settings() {
        assert_eq!(args(PrintOptions::default()), ["-print-to", "HP LaserJet", "-silent", r"C:\temp\file.pdf"]);
    }

    #[test]
    fn settings_come_before_silent_and_the_path() {
        let options = PrintOptions { copies: 3, ..Default::default() };
        assert_eq!(args(options), ["-print-to", "HP LaserJet", "-print-settings", "3x", "-silent", r"C:\temp\file.pdf"]);
    }

    #[test]
    fn existing_options_give_the_same_settings_as_before() {
        let mono_a4 = PrintOptions {
            copies: 2,
            paper_size: Some("A4".into()),
            color: false,
            ..Default::default()
        };
        assert_eq!(settings(mono_a4.clone()), "2x,paper=A4,monochrome");
        assert_eq!(settings(PrintOptions { orientation: Orientation::Landscape, ..mono_a4 }), "2x,paper=A4,monochrome,landscape");
        assert_eq!(
            settings(PrintOptions {
                orientation: Orientation::Landscape,
                ..Default::default()
            }),
            "landscape"
        );
        assert_eq!(
            settings(PrintOptions {
                orientation: Orientation::Portrait,
                ..Default::default()
            }),
            "portrait"
        );
    }

    #[test]
    fn new_options() {
        for (duplex, expected) in [(Duplex::None, "simplex"), (Duplex::Long, "duplexlong"), (Duplex::Short, "duplexshort")] {
            assert_eq!(settings(PrintOptions { duplex: Some(duplex), ..Default::default() }), expected);
        }
        for (scale, expected) in [(Scale::Fit, "fit"), (Scale::Shrink, "shrink"), (Scale::NoScale, "noscale")] {
            assert_eq!(settings(PrintOptions { scale: Some(scale), ..Default::default() }), expected);
        }
        assert_eq!(
            settings(PrintOptions {
                bin: Some("Tray 2".into()),
                ..Default::default()
            }),
            "bin=Tray 2"
        );
        assert_eq!(
            settings(PrintOptions {
                pages: Some("1-3,5".into()),
                ..Default::default()
            }),
            "1-3,5"
        );
        let all = PrintOptions {
            copies: 2,
            duplex: Some(Duplex::Long),
            bin: Some("1".into()),
            pages: Some("1-3,5".into()),
            scale: Some(Scale::Fit),
            ..Default::default()
        };
        assert_eq!(settings(all), "2x,duplexlong,bin=1,1-3,5,fit");
    }

    #[test]
    fn printer_name_stays_one_argument() {
        let name = "Imprimante \"A\" & B é";
        assert_eq!(build_args(name, Path::new("x.pdf"), &PrintOptions::default()), ["-print-to", name, "-silent", "x.pdf"]);
    }

    #[test]
    fn paper_and_bin_names_stay_in_one_argument() {
        let options = PrintOptions {
            paper_size: Some("6 3/4\" \u{d7} 2".into()),
            bin: Some("Bac\u{a0}n\u{b0} 1".into()),
            ..Default::default()
        };
        assert_eq!(settings(options), "paper=6 3/4\" \u{d7} 2,bin=Bac\u{a0}n\u{b0} 1");
    }

    #[test]
    fn missing_engine_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let sumatra = Sumatra {
            exe: dir.path().join("SumatraPDF.exe"),
            timeout: Duration::from_secs(1),
        };
        let error = sumatra.run("HP", Path::new("x.pdf"), &PrintOptions::default()).unwrap_err();
        assert!(error.starts_with("PDF engine not found at "), "{error}");
    }

    /// Only reached when a test fails: a busy machine slows the children a lot.
    const DEADLINE: Duration = Duration::from_secs(40);

    fn cmd(script: &str) -> Command {
        let mut command = Command::new("cmd");
        // raw_arg: cmd does not follow the usual quoting rules
        command.raw_arg("/d /c ").raw_arg(script);
        command
    }

    #[test]
    fn exit_code_and_stderr_are_returned() {
        let result = run_with_timeout(cmd("echo oops>&2& exit 3"), DEADLINE).unwrap();
        assert_eq!((result.exit_code, result.stderr.trim()), (3, "oops"));
        assert!(run_with_timeout(Command::new("printagent-no-such-program"), DEADLINE).is_err());
    }

    #[test]
    fn large_output_does_not_block_the_child() {
        let line = "x".repeat(1000);
        let script = format!("(for /L %i in (1,1,250) do @echo {line}) & (for /L %i in (1,1,250) do @echo {line}>&2)");
        let result = run_with_timeout(cmd(&script), DEADLINE).unwrap();
        assert_eq!(result.exit_code, 0);
        assert!(result.stderr.starts_with(&line));
    }

    #[test]
    fn hanging_tree_is_killed_at_the_timeout() {
        let dir = tempfile::tempdir().unwrap();
        let held = dir.path().join("held.txt");
        let start = Instant::now();
        let result = run_with_timeout(cmd(&format!("echo partial>&2& ping -n 60 127.0.0.1 > \"{}\"", held.display())), Duration::from_secs(1)).unwrap();
        assert!(start.elapsed() < DEADLINE);
        assert_eq!(result.exit_code, -1);
        // On a busy machine the timeout can come before the echo.
        assert!(["timed out after 1s. partial", "timed out after 1s."].contains(&result.stderr.as_str()), "{}", result.stderr);
        // The file cannot be deleted while ping, a grandchild, has it open.
        while held.exists() && fs::remove_file(&held).is_err() {
            assert!(start.elapsed() < DEADLINE, "ping survived");
            thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn grandchild_holding_the_pipe_does_not_block() {
        let hold = tempfile::NamedTempFile::new().unwrap();
        // Lives for a minute, or until the end of the test deletes the file.
        let mut command = cmd("start /b cmd /d /c \"for /L %i in (1,1,60) do @if exist \"%HOLD%\" (ping -n 2 127.0.0.1 >nul) else exit\" & echo oops>&2& exit 3");
        command.env("HOLD", hold.path());
        let start = Instant::now();
        let result = run_with_timeout(command, DEADLINE).unwrap();
        assert!(start.elapsed() < DEADLINE);
        assert_eq!((result.exit_code, result.stderr.trim()), (3, "oops"));
    }
}
