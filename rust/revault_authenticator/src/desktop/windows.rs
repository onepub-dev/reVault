use super::{Decision, Pin};
#[path = "windows/profile.rs"]
mod profile;
pub(super) use profile::profile_dialog;
use windows_sys::Win32::{
    Foundation::{CloseHandle, INVALID_HANDLE_VALUE},
    System::Diagnostics::ToolHelp::*,
    UI::WindowsAndMessaging::*,
};

pub(super) fn parent(child: u32) -> Option<(u32, String)> {
    // SAFETY: the snapshot handle is closed after enumeration, including on failure.
    unsafe {
        let handle = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if handle == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut processes = Vec::new();
        let mut ok = Process32FirstW(handle, &mut entry);
        while ok != 0 {
            processes.push(entry);
            ok = Process32NextW(handle, &mut entry);
        }
        CloseHandle(handle);
        let pid = processes
            .iter()
            .find(|p| p.th32ProcessID == child)?
            .th32ParentProcessID;
        use windows_sys::Win32::System::Threading::*;
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if !process.is_null() {
            let mut path = [0u16; 2048];
            let mut size = path.len() as u32;
            let found = QueryFullProcessImageNameW(process, 0, path.as_mut_ptr(), &mut size);
            CloseHandle(process);
            if found != 0 {
                return Some((pid, String::from_utf16(&path[..size as usize]).ok()?));
            }
        }
        let name = &processes.iter().find(|p| p.th32ProcessID == pid)?.szExeFile;
        Some((
            pid,
            String::from_utf16(&name[..name.iter().position(|&v| v == 0)?]).ok()?,
        ))
    }
}

unsafe extern "system" fn expire(
    _: windows_sys::Win32::Foundation::HWND,
    _: u32,
    _: usize,
    _: u32,
) {
    // SAFETY: timer runs only on our dialog thread, never another application's window.
    let window = unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow() };
    if !window.is_null() {
        unsafe {
            EndDialog(window, IDNO as isize);
        }
    }
}

pub(super) fn dialog(message: &str, _: bool, notice: bool) -> Option<Decision> {
    let text: Vec<_> = message.encode_utf16().chain([0]).collect();
    // SAFETY: message and title are NUL-terminated throughout the modal call.
    let response = unsafe {
        let timer = SetTimer(
            std::ptr::null_mut(),
            0,
            if notice {
                6000
            } else {
                super::APPROVAL_TIMEOUT.as_millis() as u32
            },
            Some(expire),
        );
        if timer == 0 {
            return None;
        }
        let answer = MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            if notice {
                windows_sys::core::w!("reVault — Access notification")
            } else {
                windows_sys::core::w!("reVault — Allow once?")
            },
            if notice {
                MB_OK | MB_ICONINFORMATION
            } else {
                MB_YESNO | MB_DEFBUTTON2 | MB_ICONWARNING | MB_SETFOREGROUND
            },
        );
        KillTimer(std::ptr::null_mut(), timer);
        answer
    };
    match response {
        IDYES => Some(Decision::Approved(Pin::default())),
        IDNO => Some(Decision::Denied),
        _ => None,
    }
}
