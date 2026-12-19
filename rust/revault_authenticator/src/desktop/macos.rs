use super::{Decision, Pin};
use objc2_core_foundation::*;

pub(super) fn parent(child: u32) -> Option<(u32, String)> {
    let mut buf = [0u8; 4096];
    // SAFETY: proc_pidpath writes at most the supplied capacity.
    let mut info = std::mem::MaybeUninit::<libc::proc_bsdinfo>::uninit();
    let size = size_of::<libc::proc_bsdinfo>() as i32;
    // SAFETY: check the full structure was populated before reading it.
    if unsafe {
        libc::proc_pidinfo(
            child as i32,
            libc::PROC_PIDTBSDINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    } != size
    {
        return None;
    }
    let pid = unsafe { info.assume_init() }.pbi_ppid as i32;
    let len = unsafe { libc::proc_pidpath(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
    if len <= 0 {
        return None;
    }
    Some((
        pid as u32,
        std::str::from_utf8(&buf[..len as usize])
            .ok()?
            .trim_end_matches('\0')
            .to_owned(),
    ))
}

pub(super) fn dialog(message: &str, verified: bool, notice: bool) -> Option<Decision> {
    show(
        message,
        verified.then_some("Security key PIN"),
        notice,
        "Access request",
        "Allow once",
    )
}

pub(super) fn profile_dialog(title: &str, action: &str, message: &str) -> Option<Decision> {
    show(message, Some("Profile PIN"), false, title, action)
}

fn show(
    message: &str,
    field: Option<&str>,
    notice: bool,
    title: &str,
    action: &str,
) -> Option<Decision> {
    let heading = format!("reVault — {title}");
    let title = CFString::from_str(if notice {
        "reVault — Access notification"
    } else {
        &heading
    });
    let body = CFString::from_str(message);
    let deny = CFString::from_str(if notice { "Dismiss" } else { "Deny" });
    let allow = CFString::from_str(action);
    let verified = field.is_some();
    let prompt = CFString::from_str(field.unwrap_or_default());
    let fields = CFArray::from_objects(&[&*prompt]);
    // SAFETY: keys are system constants. All values are retained CF objects
    // of the required types. Bit 16 marks text field zero as secure.
    unsafe {
        let mut keys = vec![
            kCFUserNotificationAlertHeaderKey?,
            kCFUserNotificationAlertMessageKey?,
            kCFUserNotificationDefaultButtonTitleKey?,
            kCFUserNotificationAlternateButtonTitleKey?,
        ];
        let mut values: Vec<&CFType> = vec![&title, &body, &deny, &allow];
        if notice {
            keys.pop();
            values.pop();
        }
        if verified {
            keys.push(kCFUserNotificationTextFieldTitlesKey?);
            values.push(&fields);
        }
        let dictionary = CFDictionary::from_slices(&keys, &values);
        let mut status = 0;
        let dialog = CFUserNotification::new(
            None,
            if notice {
                6.
            } else {
                super::APPROVAL_TIMEOUT.as_secs_f64()
            },
            if verified { 1 << 16 } else { 0 },
            &mut status,
            Some(dictionary.as_opaque()),
        )?;
        let mut flags = 0;
        if status != 0
            || dialog.receive_response(
                if notice {
                    6.
                } else {
                    super::APPROVAL_TIMEOUT.as_secs_f64()
                },
                &mut flags,
            ) != 0
        {
            return None;
        }
        if flags & 3 != 1 {
            return Some(Decision::Denied);
        }
        if verified {
            Some(Decision::Approved(Pin::new(
                dialog
                    .response_value(kCFUserNotificationTextFieldValuesKey, 0)?
                    .to_string(),
            )))
        } else {
            Some(Decision::Approved(Pin::default()))
        }
    }
}
