//! The native dialogs, which must show even when the panel cannot.

use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, S_OK, WPARAM};
use windows::Win32::UI::Controls::{TASKDIALOG_BUTTON, TASKDIALOG_NOTIFICATIONS, TASKDIALOGCONFIG, TASKDIALOGCONFIG_0, TD_INFORMATION_ICON, TDF_ALLOW_DIALOG_CANCELLATION, TDF_CALLBACK_TIMER, TDM_CLICK_BUTTON, TDN_CREATED, TDN_TIMER, TaskDialogIndirect};
use windows::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow, HWND_TOPMOST, MB_ICONERROR, MB_OK, MB_SETFOREGROUND, MessageBoxW, SWP_NOMOVE, SWP_NOSIZE, SendMessageW, SetForegroundWindow, SetWindowPos};
use windows::core::{HRESULT, HSTRING, PCWSTR};

use crate::origin;
use crate::pairing::{Decision, PairingUi};
use crate::strings;

const ALLOW: i32 = 100;
const REFUSE: i32 = 101;

/// Blocks until the user closes the message.
pub fn error(message: &str) {
    unsafe { MessageBoxW(None, &HSTRING::from(message), &HSTRING::from(strings::APP_NAME), MB_OK | MB_ICONERROR | MB_SETFOREGROUND) };
}

/// Lets the running copy bring its panel to the front for the launch that just happened.
pub fn share_foreground() {
    // Refused when this process has no right to the foreground itself: nothing to share then.
    let _ = unsafe { AllowSetForegroundWindow(ASFW_ANY) };
}

/// Asks with a Windows task dialog.
pub struct DialogPairingUi;

impl PairingUi for DialogPairingUi {
    fn prompt(&self, origin: &str, timeout: Duration) -> Decision {
        let title = HSTRING::from(strings::pairing_title());
        let question = HSTRING::from(strings::pairing_question());
        let message = strings::pairing_message(&origin::for_display(origin));
        let message = HSTRING::from(format!("{message}\n\n{}", strings::pairing_timeout(timeout.as_secs())));
        let (allow, refuse) = (HSTRING::from(strings::pairing_allow()), HSTRING::from(strings::pairing_refuse()));
        let button = |id, text: &HSTRING| TASKDIALOG_BUTTON {
            nButtonID: id,
            pszButtonText: PCWSTR(text.as_ptr()),
        };
        let buttons = [button(ALLOW, &allow), button(REFUSE, &refuse)];
        let config = TASKDIALOGCONFIG {
            cbSize: size_of::<TASKDIALOGCONFIG>() as u32,
            dwFlags: TDF_ALLOW_DIALOG_CANCELLATION | TDF_CALLBACK_TIMER,
            pszWindowTitle: PCWSTR(title.as_ptr()),
            Anonymous1: TASKDIALOGCONFIG_0 { pszMainIcon: TD_INFORMATION_ICON },
            pszMainInstruction: PCWSTR(question.as_ptr()),
            pszContent: PCWSTR(message.as_ptr()),
            cButtons: buttons.len() as u32,
            pButtons: buttons.as_ptr(),
            // A stray Enter must not approve a site.
            nDefaultButton: REFUSE,
            pfCallback: Some(pairing_event),
            lpCallbackData: isize::try_from(timeout.as_millis()).unwrap_or(isize::MAX),
            ..Default::default()
        };
        let start = Instant::now();
        let mut pressed = 0;
        // The config, its strings and its buttons outlive this modal call.
        if let Err(e) = unsafe { TaskDialogIndirect(&config, Some(&mut pressed), None, None) } {
            tracing::error!("Could not ask about {origin}: {e}");
            return Decision::Refused;
        }
        match pressed {
            ALLOW => Decision::Approved,
            _ if start.elapsed() >= timeout => Decision::TimedOut,
            _ => Decision::Refused,
        }
    }
}

/// `timeout` is in milliseconds, like the `wparam` of a timer event: the time since the dialog opened.
unsafe extern "system" fn pairing_event(dialog: HWND, event: TASKDIALOG_NOTIFICATIONS, wparam: WPARAM, _: LPARAM, timeout: isize) -> HRESULT {
    unsafe {
        if event == TDN_CREATED {
            // Windows may refuse the foreground to a background process: topmost keeps the dialog in sight.
            let _ = SetWindowPos(dialog, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
            let _ = SetForegroundWindow(dialog);
        } else if event == TDN_TIMER && wparam.0 as isize >= timeout {
            SendMessageW(dialog, TDM_CLICK_BUTTON.0 as u32, Some(WPARAM(REFUSE as usize)), None);
        }
    }
    S_OK
}
