//! Native Profile PIN prompt. WebAuthn handles physical device PINs separately.
use super::{Decision, Pin};
use std::cell::Cell;
use windows_sys::Win32::{Foundation::HWND, UI::WindowsAndMessaging::*};
use zeroize::Zeroizing;

const PIN: i32 = 101;
thread_local! {
    // The modal callback runs synchronously on its caller's thread.
    static RESPONSE: Cell<Option<Pin>> = const { Cell::new(None) };
}

fn string(words: &mut Vec<u16>, value: &str) {
    words.extend(value.encode_utf16().chain([0]));
}

// Standard DLGTEMPLATE followed by DWORD-aligned DLGITEMTEMPLATEs.
// Dialog units scale with the font. Long process lists can scroll.
fn template(title: &str, action: &str, message: &str) -> Vec<u32> {
    let style =
        WS_POPUP | WS_CAPTION | WS_SYSMENU | (DS_MODALFRAME | DS_CENTER | DS_SETFONT) as u32;
    let mut words = vec![
        style as u16,
        (style >> 16) as u16,
        0,
        0,
        5,
        0,
        0,
        300,
        199,
        0,
        0,
    ];
    string(&mut words, &format!("reVault — {title}"));
    words.push(10);
    string(&mut words, "Segoe UI");
    let mut control = |class: u16, id: u16, flags: u32, rect: [u16; 4], text: &str| {
        if !words.len().is_multiple_of(2) {
            words.push(0);
        }
        let style = WS_CHILD | WS_VISIBLE | flags;
        words.extend([style as u16, (style >> 16) as u16, 0, 0]);
        words.extend(rect);
        words.extend([id, 0xffff, class]);
        string(&mut words, text);
        words.push(0);
    };
    const BUTTON: u16 = 0x80;
    const EDIT: u16 = 0x81;
    const STATIC: u16 = 0x82;
    control(
        EDIT,
        100,
        WS_VSCROLL | (ES_MULTILINE | ES_READONLY) as u32,
        [12, 10, 276, 108],
        &message.replace('\n', "\r\n"),
    );
    control(
        STATIC,
        102,
        0,
        [12, 124, 276, 12],
        "Profile PIN (6 to 12 digits)",
    );
    control(
        EDIT,
        PIN as u16,
        WS_BORDER | WS_TABSTOP | (ES_PASSWORD | ES_NUMBER) as u32,
        [12, 138, 276, 18],
        "",
    );
    control(
        BUTTON,
        IDCANCEL as u16,
        WS_TABSTOP,
        [127, 168, 65, 20],
        "Deny",
    );
    control(
        BUTTON,
        IDOK as u16,
        WS_TABSTOP | BS_DEFPUSHBUTTON as u32,
        [197, 168, 91, 20],
        action,
    );
    words.push(0);
    words
        .chunks_exact(2)
        .map(|w| u32::from(w[0]) | (u32::from(w[1]) << 16))
        .collect()
}

unsafe extern "system" fn handle(window: HWND, msg: u32, wp: usize, _: isize) -> isize {
    // SAFETY: Windows supplies a live dialog on this thread. Read the edit
    // into a bounded buffer only on explicit approval.
    unsafe {
        match msg {
            WM_INITDIALOG => {
                if SetTimer(
                    window,
                    1,
                    super::super::APPROVAL_TIMEOUT.as_millis() as u32,
                    None,
                ) == 0
                {
                    EndDialog(window, -1);
                }
            }
            WM_COMMAND if wp as u16 == IDOK as u16 => {
                // One extra digit detects overlong input without accepting a prefix.
                let mut buf = Zeroizing::new([0u16; 14]);
                let n = GetDlgItemTextW(window, PIN, buf.as_mut_ptr(), buf.len() as i32) as usize;
                let pin = Pin::new(String::from_utf16(&buf[..n]).unwrap_or_default());
                RESPONSE.set(Some(pin));
                EndDialog(window, IDOK as isize);
            }
            WM_COMMAND if wp as u16 == IDCANCEL as u16 => {
                EndDialog(window, IDCANCEL as isize);
            }
            WM_CLOSE | WM_TIMER => {
                EndDialog(window, IDCANCEL as isize);
            }
            _ => return 0,
        }
    }
    1
}

pub(in crate::desktop) fn profile_dialog(
    title: &str,
    action: &str,
    message: &str,
) -> Option<Decision> {
    let data = template(title, action, message);
    RESPONSE.set(None);
    // SAFETY: data is a DWORD-aligned template with no resource references.
    // It stays alive until the modal dialog and all callbacks finish.
    let result = unsafe {
        DialogBoxIndirectParamW(
            std::ptr::null_mut(),
            data.as_ptr().cast(),
            std::ptr::null_mut(),
            Some(handle),
            0,
        )
    };
    let pin = RESPONSE.take();
    match result {
        n if n == IDOK as isize => pin.map(Decision::Approved),
        n if n == IDCANCEL as isize => Some(Decision::Denied),
        _ => None,
    }
}

#[test]
fn native_dialog_masks_input_and_returns_only_on_approval() {
    // Exercise the actual template without displaying a prompt or using a real PIN.
    unsafe extern "system" fn check(window: HWND, msg: u32, _: usize, choice: isize) -> isize {
        if msg != WM_INITDIALOG {
            return 0;
        }
        // SAFETY: WM_INITDIALOG runs after creation of all child controls.
        unsafe {
            let edit = GetDlgItem(window, PIN);
            if edit.is_null()
                || GetWindowLongW(edit, GWL_STYLE) & ES_PASSWORD == 0
                || SetDlgItemTextW(window, PIN, windows_sys::core::w!("012345")) == 0
            {
                EndDialog(window, -1);
                return 1;
            }
            handle(window, WM_COMMAND, choice as usize, 0)
        }
    }
    let data = template("Test", "Continue", "Test Profile");
    for choice in [IDOK, IDCANCEL] {
        // SAFETY: the template lives until the callback ends the dialog.
        let result = unsafe {
            DialogBoxIndirectParamW(
                std::ptr::null_mut(),
                data.as_ptr().cast(),
                std::ptr::null_mut(),
                Some(check),
                choice as isize,
            )
        };
        assert_eq!(result, choice as isize);
        assert_eq!(
            RESPONSE.take().as_ref().map(|p| p.as_str()),
            (choice == IDOK).then_some("012345")
        );
    }
}
