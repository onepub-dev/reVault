use super::Pin;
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

pub(super) fn dialog(message: &str, verified: bool, notice: bool) -> Option<Pin> {
    let title = CFString::from_str(if notice {
        "reVault — Access notification"
    } else {
        "reVault — Access request"
    });
    let body = CFString::from_str(message);
    let deny = CFString::from_str(if notice { "Dismiss" } else { "Deny" });
    let allow = CFString::from_str("Allow once");
    let prompt = CFString::from_str("Security key PIN");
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
            if notice { 6. } else { 60. },
            if verified { 1 << 16 } else { 0 },
            &mut status,
            Some(dictionary.as_opaque()),
        )?;
        let mut flags = 0;
        if status != 0
            || dialog.receive_response(if notice { 6. } else { 60. }, &mut flags) != 0
            || flags & 3 != 1
        {
            return None;
        }
        if verified {
            Some(Pin::new(
                dialog
                    .response_value(kCFUserNotificationTextFieldValuesKey, 0)?
                    .to_string(),
            ))
        } else {
            Some(Pin::default())
        }
    }
}
