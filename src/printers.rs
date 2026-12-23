use std::slice;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::thread;
use std::time::Duration;

use serde::Serialize;
use windows::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER;
use windows::Win32::Graphics::Printing::{
    ClosePrinter, EnumPrintersW, GetDefaultPrinterW, GetPrinterW, OpenPrinterW, PRINTER_ATTRIBUTE_WORK_OFFLINE, PRINTER_ENUM_CONNECTIONS, PRINTER_ENUM_LOCAL, PRINTER_HANDLE, PRINTER_INFO_2W, PRINTER_INFO_4W, PRINTER_STATUS_OFFLINE, PRINTER_STATUS_PAUSED,
    PRINTER_STATUS_PRINTING, PRINTER_STATUS_WARMING_UP,
};
use windows::Win32::Storage::Xps::{DC_BINNAMES, DC_PAPERNAMES, DeviceCapabilitiesW, PRINTER_DEVICE_CAPABILITIES};
use windows::core::{Error, HSTRING, PCWSTR, PWSTR, Result};

#[derive(Debug, Clone, PartialEq)]
pub struct Printer {
    pub name: String,
    pub is_default: bool,
    pub status: PrinterStatus,
    pub paper_sizes: Vec<String>,
    pub bins: Vec<String>,
}

/// Web pages get these names.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub enum PrinterStatus {
    Idle,
    /// A network printer whose server does not answer.
    Available,
    Printing,
    Warmup,
    #[serde(rename = "Stopped Printing")]
    Paused,
    Offline,
    Unknown,
}

pub trait Printers: Send + Sync {
    /// Every installed printer with its details. May be slow with network printers.
    fn list(&self) -> Vec<Printer>;
    /// Reads the names only and ignores case.
    fn exists(&self, name: &str) -> bool;
}

/// The printers of the Windows spooler.
pub struct Spooler;

impl Spooler {
    /// Without the paper sizes and the trays, which the drivers are slow to give.
    pub fn summaries() -> Vec<Printer> {
        let default = default_printer();
        let describe = |name: String| Printer {
            is_default: default.as_ref() == Some(&name),
            status: status(&name).map_or(PrinterStatus::Available, |(status, attributes)| status_of(status, attributes)),
            paper_sizes: Vec::new(),
            bins: Vec::new(),
            name,
        };
        installed().into_iter().map(describe).collect()
    }
}

impl Printers for Spooler {
    fn list(&self) -> Vec<Printer> {
        let mut printers = Self::summaries();
        for printer in &mut printers {
            printer.paper_sizes = capability(&printer.name, DC_PAPERNAMES, 64);
            printer.bins = capability(&printer.name, DC_BINNAMES, 24);
        }
        printers
    }

    fn exists(&self, name: &str) -> bool {
        let name = name.to_lowercase();
        installed().iter().any(|n| n.to_lowercase() == name)
    }
}

fn installed() -> Vec<String> {
    names().unwrap_or_else(|e| {
        tracing::warn!("Could not list the printers: {e}");
        Vec::new()
    })
}

fn names() -> Result<Vec<String>> {
    let mut count = 0;
    // Level 4 comes from the registry, without asking the print servers.
    let buffer = read_info(|buffer, needed| unsafe { EnumPrintersW(PRINTER_ENUM_LOCAL | PRINTER_ENUM_CONNECTIONS, PCWSTR::null(), 4, Some(buffer), needed, &mut count) })?;
    let printers = unsafe { slice::from_raw_parts(buffer.as_ptr().cast::<PRINTER_INFO_4W>(), count as usize) };
    Ok(printers.iter().map(|p| unsafe { p.pPrinterName.to_hstring() }.to_string_lossy()).collect())
}

/// Status and attributes.
fn status(name: &str) -> Result<(u32, u32)> {
    let mut handle = PRINTER_HANDLE::default();
    unsafe { OpenPrinterW(&HSTRING::from(name), &mut handle, None) }?;
    let buffer = read_info(|buffer, needed| unsafe { GetPrinterW(handle, 2, Some(buffer), needed) });
    let _ = unsafe { ClosePrinter(handle) };
    let buffer = buffer?;
    let info = unsafe { &*buffer.as_ptr().cast::<PRINTER_INFO_2W>() };
    Ok((info.Status, info.Attributes))
}

/// Calls `read` with a larger buffer until the data fits: it can grow between two calls. u64 for the alignment.
fn read_info(mut read: impl FnMut(&mut [u8], &mut u32) -> Result<()>) -> Result<Vec<u64>> {
    let mut buffer = vec![0u64; 512];
    loop {
        let mut needed = 0;
        let bytes = unsafe { slice::from_raw_parts_mut(buffer.as_mut_ptr().cast::<u8>(), size_of_val(buffer.as_slice())) };
        let size = bytes.len();
        match read(bytes, &mut needed) {
            Ok(()) => return Ok(buffer),
            Err(e) if e.code() == ERROR_INSUFFICIENT_BUFFER.to_hresult() && needed as usize > size => buffer.resize((needed as usize).div_ceil(8), 0),
            Err(e) => return Err(e),
        }
    }
}

fn default_printer() -> Option<String> {
    let mut buffer = vec![0u16; 256];
    loop {
        let mut length = buffer.len() as u32;
        if unsafe { GetDefaultPrinterW(Some(PWSTR(buffer.as_mut_ptr())), &mut length) }.as_bool() {
            return Some(until_nul(&buffer));
        }
        if Error::from_thread().code() != ERROR_INSUFFICIENT_BUFFER.to_hresult() || length as usize <= buffer.len() {
            return None;
        }
        buffer.resize(length as usize, 0);
    }
}

/// Distinct names of `width` characters each. Empty when the driver gives none.
fn capability(printer: &str, capability: PRINTER_DEVICE_CAPABILITIES, width: usize) -> Vec<String> {
    let printer = HSTRING::from(printer);
    let query = |output| usize::try_from(unsafe { DeviceCapabilitiesW(&printer, PCWSTR::null(), capability, output, None) }).unwrap_or(0);
    let count = query(None);
    if count == 0 {
        return Vec::new();
    }
    // This API takes no buffer size, so leave room for names added between the two calls.
    let mut buffer = vec![0u16; (count + 64) * width];
    let count = query(Some(PWSTR(buffer.as_mut_ptr())));
    let mut names = Vec::new();
    for name in buffer.chunks_exact(width).take(count).map(until_nul) {
        if !name.trim().is_empty() && !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

fn until_nul(text: &[u16]) -> String {
    String::from_utf16_lossy(text.split(|c| *c == 0).next().unwrap_or_default())
}

fn status_of(status: u32, attributes: u32) -> PrinterStatus {
    if status & PRINTER_STATUS_OFFLINE != 0 || attributes & PRINTER_ATTRIBUTE_WORK_OFFLINE != 0 {
        PrinterStatus::Offline
    } else if status & PRINTER_STATUS_PAUSED != 0 {
        PrinterStatus::Paused
    } else if status & PRINTER_STATUS_PRINTING != 0 {
        PrinterStatus::Printing
    } else if status & PRINTER_STATUS_WARMING_UP != 0 {
        PrinterStatus::Warmup
    } else if status == 0 {
        PrinterStatus::Idle
    } else {
        PrinterStatus::Unknown
    }
}

/// Sorted names, then the default printer, empty when there is none.
pub fn snapshot() -> Vec<String> {
    let mut names = names().unwrap_or_default();
    names.sort();
    names.push(default_printer().unwrap_or_default());
    names
}

/// Calls `changed` each time two successive snapshots differ, until the result is dropped. Every snapshot is taken on the thread: the spooler can hang.
pub fn watch(mut snapshot: impl FnMut() -> Vec<String> + Send + 'static, every: Duration, changed: impl Fn() + Send + 'static) -> Sender<()> {
    let (stop, stopped) = mpsc::channel();
    thread::spawn(move || {
        let mut last = snapshot();
        while stopped.recv_timeout(every) == Err(RecvTimeoutError::Timeout) {
            let current = snapshot();
            if current != last {
                last = current;
                changed();
            }
        }
    });
    stop
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Printing::{PRINTER_STATUS_ERROR, PRINTER_STATUS_PAPER_OUT};

    #[test]
    fn status_labels() {
        for (status, attributes, label) in [
            (0, 0, "Idle"),
            (PRINTER_STATUS_PRINTING, 0, "Printing"),
            (PRINTER_STATUS_WARMING_UP, 0, "Warmup"),
            (PRINTER_STATUS_PAUSED, 0, "Stopped Printing"),
            (PRINTER_STATUS_OFFLINE, 0, "Offline"),
            (0, PRINTER_ATTRIBUTE_WORK_OFFLINE, "Offline"),
            (PRINTER_STATUS_PAPER_OUT, 0, "Unknown"),
            (PRINTER_STATUS_ERROR, 0, "Unknown"),
        ] {
            assert_eq!(serde_json::to_value(status_of(status, attributes)).unwrap(), label, "{status} {attributes}");
        }
    }

    // Names stay out of the messages of this test: they belong to the machine.
    #[test]
    fn spooler_reads_are_consistent() {
        let printers = Spooler.list();
        assert!(printers.iter().filter(|p| p.is_default).count() <= 1);
        for printer in &printers {
            assert!(!printer.name.is_empty());
            assert!(Spooler.exists(&printer.name));
            assert!(Spooler.exists(&printer.name.to_uppercase()));
            for names in [&printer.paper_sizes, &printer.bins] {
                assert!(names.iter().enumerate().all(|(i, name)| !name.trim().is_empty() && !names[..i].contains(name)));
            }
        }
        assert!(!Spooler.exists("Definitely Not A Real Printer 9e3f"));
        assert!(!Spooler.exists(""));

        let mut expected: Vec<_> = printers.iter().map(|p| p.name.clone()).collect();
        expected.sort();
        expected.push(printers.iter().find(|p| p.is_default).map(|p| p.name.clone()).unwrap_or_default());
        assert!(snapshot() == expected);
    }

    #[test]
    fn watch_calls_once_per_change_until_dropped() {
        // The channels force one poll at a time.
        let (feed, snapshots) = mpsc::sync_channel::<&str>(0);
        let (call, calls) = mpsc::channel();
        // The timeout is only reached when `watch` waits for the first snapshot, which must not block its caller.
        let watcher = watch(
            move || snapshots.recv_timeout(Duration::from_secs(10)).map(|s| vec![s.into()]).unwrap_or_default(),
            Duration::from_millis(1),
            move || call.send(()).unwrap(),
        );
        // The first snapshot is not a change.
        for (name, expected) in [("a", 0), ("b", 1), ("b", 0), ("a", 1)] {
            feed.send(name).unwrap();
            // Taken by the next poll, so the comparison of `name` is over.
            feed.send(name).unwrap();
            assert_eq!(calls.try_iter().count(), expected, "{name}");
        }
        drop(watcher);
        while feed.send("a").is_ok() {}
        // The callback is gone, so no call can follow.
        assert_eq!(calls.recv(), Err(mpsc::RecvError));
    }
}
