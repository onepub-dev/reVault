//! Use the desktop's GTK 3 runtime when present. No helper process, shell,
//! or mandatory link-time dependency for headless CLI installations.
use super::{Decision, Pin};
use std::ffi::{c_void, CStr, CString};
use std::time::{Duration, Instant};
type Widget = *mut c_void;

pub(super) fn parent(pid: u32) -> Option<(u32, String)> {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    let parent = status
        .lines()
        .find_map(|l| l.strip_prefix("PPid:"))?
        .trim()
        .parse()
        .ok()?;
    let path = std::fs::read_link(format!("/proc/{parent}/exe")).ok()?;
    Some((parent, path.to_str()?.to_owned()))
}
fn countdown(remaining: Duration) -> Option<u64> {
    if remaining.is_zero() || remaining > Duration::from_secs(30) {
        return None;
    }
    Some(remaining.as_secs() + u64::from(remaining.subsec_nanos() != 0))
}

#[cfg(test)]
#[test]
fn countdown_only_shows_the_final_thirty_seconds() {
    assert_eq!(super::APPROVAL_TIMEOUT, Duration::from_secs(120));
    assert_eq!(countdown(Duration::from_millis(30001)), None);
    assert_eq!(countdown(Duration::from_secs(30)), Some(30));
    assert_eq!(countdown(Duration::from_millis(29999)), Some(30));
    assert_eq!(countdown(Duration::from_millis(1)), Some(1));
    assert_eq!(countdown(Duration::ZERO), None);
}

struct Timeout {
    deadline: Instant,
    label: Option<Widget>,
    last: Option<u64>,
    update: unsafe extern "C" fn(Widget, *const libc::c_char),
    show: unsafe extern "C" fn(Widget),
    window: Widget,
    respond: unsafe extern "C" fn(Widget, i32),
    fired: bool,
}
unsafe extern "C" fn expire(data: Widget) -> i32 {
    // SAFETY: the main loop owns this source until it fires or is removed.
    unsafe {
        let timer = &mut *data.cast::<Timeout>();
        let remaining = timer.deadline.saturating_duration_since(Instant::now());
        if !remaining.is_zero() {
            if let (Some(label), Some(seconds)) = (timer.label, countdown(remaining)) {
                if timer.last != Some(seconds) {
                    if let Ok(text) = CString::new(format!("Request expires in 0:{seconds:02}")) {
                        (timer.update)(label, text.as_ptr());
                        (timer.show)(label);
                        timer.last = Some(seconds);
                    }
                }
            }
            return 1;
        }
        timer.fired = true;
        (timer.respond)(timer.window, 0);
    }
    0
}
pub(super) fn dialog(message: &str, verified: bool, notice: bool) -> Option<Decision> {
    render(message, verified, notice, None, None, None)
}

struct RecoveryAction {
    window: Widget,
    respond: unsafe extern "C" fn(Widget, i32),
    id: i32,
}

unsafe extern "C" fn clicked(_: Widget, data: Widget) {
    // SAFETY: both actions outlive their buttons, destroyed in finish(win).
    unsafe {
        let action = &*data.cast::<RecoveryAction>();
        (action.respond)(action.window, action.id);
    }
}

struct Request {
    pin_caption: &'static std::ffi::CStr,
    deadline: Instant,
    title: CString,
    action: CString,
    consequence: CString,
    summary: CString,
    target: Option<CString>,
    parent: CString,
    chain: CString,
    next: Option<CString>,
}

pub(super) fn approval(
    operation: &str,
    profile: &str,
    target: Option<&str>,
    mode: &str,
    chain: &str,
    policy: super::ApprovalMode,
    deadline: Instant,
) -> Option<Decision> {
    // Show intermediate launchers too. An immediate parent may just be a shell.
    let processes = chain
        .split(" ← ")
        .map(|entry| {
            let path = entry.rsplit_once(" (PID ").map_or(entry, |(path, _)| path);
            path.rsplit('/').next().unwrap_or(path)
        })
        .collect::<Vec<_>>()
        .join(" ← ");
    let pin_caption = if matches!(policy, super::ApprovalMode::ProfilePin) {
        c"<b>Profile PIN</b>"
    } else if operation.starts_with("Authorise adding device ") {
        c"<b>PIN for the registered device</b>"
    } else if operation.starts_with("Register new device ") {
        c"<b>PIN for the new device</b>"
    } else {
        c"<b>Existing FIDO2 PIN for your security key</b>"
    };
    let (verified, next) = match policy {
        super::ApprovalMode::ProfilePin => (true, None),
        super::ApprovalMode::Existing(Some(true))
            if operation.starts_with("Authorise adding device ") =>
        {
            (
                true,
                Some("Enter the PIN for the registered device you’ll touch."),
            )
        }
        super::ApprovalMode::Existing(Some(true))
            if operation.starts_with("Register new device ") =>
        {
            (
                true,
                Some("Use the FIDO2 PIN already set on the new device."),
            )
        }
        super::ApprovalMode::Existing(Some(true)) => {
            (true, Some("Use the PIN already set on the key."))
        }
        super::ApprovalMode::Existing(Some(false)) => {
            (false, Some("Touch the key when it flashes."))
        }
        super::ApprovalMode::Existing(None) => (false, None),
    };
    let prompt = super::prompt(operation);
    let (heading, details) = super::operation_details(operation, profile, mode);
    let request = Request {
        pin_caption,
        deadline,
        title: CString::new(format!("reVault — {}", prompt.title)).ok()?,
        action: CString::new(prompt.action).ok()?,
        consequence: CString::new(prompt.consequence).ok()?,
        summary: CString::new(details).ok()?,
        target: target
            .map(|t| CString::new(format!("Lockbox: {t}")))
            .transpose()
            .ok()?,
        parent: CString::new(format!("Processes: {processes}")).ok()?,
        chain: CString::new(chain.replace(" ← ", "\n")).ok()?,
        next: next.map(CString::new).transpose().ok()?,
    };
    render(heading, verified, false, Some(request), None, None)
}

pub(super) fn recovery(profile: &str, code: &str) -> Option<Decision> {
    render(
        &format!("Profile: {profile}"),
        false,
        false,
        None,
        Some((profile, code)),
        None,
    )
}

pub(super) fn touch(profile: &str, done: &mut dyn FnMut() -> bool) {
    let _ = render(
        &format!("Profile: {profile}"),
        false,
        false,
        None,
        None,
        Some(done),
    );
}

fn save_code(path: &std::path::Path, code: &str) -> std::io::Result<()> {
    use std::{io::Write, os::unix::fs::OpenOptionsExt};
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .mode(0o600)
        .create_new(true)
        .open(path)?;
    file.write_all(code.as_bytes())?;
    file.sync_all()
}

#[cfg(test)]
#[test]
fn recovery_file_is_private_and_never_overwritten() {
    use std::os::unix::fs::PermissionsExt;
    let path = std::env::temp_dir().join(format!("revault-code-{:032x}", rand::random::<u128>()));
    let code = "ab".repeat(32);
    save_code(&path, &code).unwrap();
    assert!(save_code(&path, "replacement").is_err());
    let contents = std::fs::read_to_string(&path).unwrap();
    let mode = std::fs::metadata(&path).unwrap().permissions().mode();
    std::fs::remove_file(path).unwrap();
    assert_eq!(contents, code);
    assert_eq!(mode & 0o077, 0);
}

fn render(
    message: &str,
    verified: bool,
    notice: bool,
    request: Option<Request>,
    recovery: Option<(&str, &str)>,
    touch: Option<&mut dyn FnMut() -> bool>,
) -> Option<Decision> {
    if std::env::var_os("WAYLAND_DISPLAY").is_none() && std::env::var_os("DISPLAY").is_none() {
        return None;
    }
    let message = CString::new(message).ok()?;
    // SAFETY: resolve GTK 3 ABI functions before creating any widgets.
    // The library remains loaded for process lifetime because GTK installs
    // global callbacks. All widget access occurs on the CLI main thread.
    unsafe {
        let lib = libc::dlopen(c"libgtk-3.so.0".as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL);
        if lib.is_null() {
            return None;
        }
        macro_rules! gtk {
            ($name:ident,$($ty:tt)+) => {{
                let ptr=libc::dlsym(lib,concat!(stringify!($name),"\0").as_ptr().cast());
                if ptr.is_null(){return None;}
                std::mem::transmute::<Widget,unsafe extern "C" $($ty)+>(ptr)
            }}
        }
        let schedule = gtk!(
            g_timeout_add,
            fn(u32, unsafe extern "C" fn(Widget) -> i32, Widget) -> u32
        );
        let remove = gtk!(g_source_remove, fn(u32) -> i32);
        let respond = gtk!(gtk_dialog_response, fn(Widget, i32));
        let init = gtk!(gtk_init_check, fn(Widget, Widget) -> i32);
        let create = gtk!(gtk_dialog_new, fn() -> Widget);
        let title = gtk!(gtk_window_set_title, fn(Widget, *const libc::c_char));
        let button = gtk!(
            gtk_dialog_add_button,
            fn(Widget, *const libc::c_char, i32) -> Widget
        );
        let default = gtk!(gtk_dialog_set_default_response, fn(Widget, i32));
        let content = gtk!(gtk_dialog_get_content_area, fn(Widget) -> Widget);
        let label = gtk!(gtk_label_new, fn(*const libc::c_char) -> Widget);
        let wrap = gtk!(gtk_label_set_line_wrap, fn(Widget, i32));
        let mode = gtk!(gtk_label_set_line_wrap_mode, fn(Widget, i32));
        let width = gtk!(gtk_label_set_max_width_chars, fn(Widget, i32));
        let add = gtk!(gtk_container_add, fn(Widget, Widget));
        let border = gtk!(gtk_container_set_border_width, fn(Widget, u32));
        let entry = gtk!(gtk_entry_new, fn() -> Widget);
        let visible = gtk!(gtk_entry_set_visibility, fn(Widget, i32));
        let set = gtk!(gtk_entry_set_text, fn(Widget, *const libc::c_char));
        let get = gtk!(gtk_entry_get_text, fn(Widget) -> *const libc::c_char);
        let show = gtk!(gtk_widget_show_all, fn(Widget));
        let run = gtk!(gtk_dialog_run, fn(Widget) -> i32);
        let destroy = gtk!(gtk_widget_destroy, fn(Widget));
        if init(std::ptr::null_mut(), std::ptr::null_mut()) == 0 {
            return None;
        }
        let align = gtk!(gtk_label_set_xalign, fn(Widget, f32));
        let spacing = gtk!(gtk_box_set_spacing, fn(Widget, i32));
        let expander = gtk!(gtk_expander_new, fn(*const libc::c_char) -> Widget);
        let style = gtk!(gtk_widget_get_style_context, fn(Widget) -> Widget);
        let class = gtk!(gtk_style_context_add_class, fn(Widget, *const libc::c_char));
        let size = gtk!(gtk_window_set_default_size, fn(Widget, i32, i32));
        let hide = gtk!(gtk_widget_hide, fn(Widget));
        let display = gtk!(gtk_widget_get_display, fn(Widget) -> Widget);
        let sync = gtk!(gdk_display_sync, fn(Widget));
        let pending = gtk!(gtk_events_pending, fn() -> i32);
        let iterate = gtk!(gtk_main_iteration_do, fn(i32) -> i32);
        let focus = gtk!(gtk_widget_grab_focus, fn(Widget));
        let finish = |window: Widget| {
            // Submit the unmap before the CLI blocks on USB or returns to its
            // terminal. There is no permanent GTK event loop in this process.
            let connection = display(window);
            hide(window);
            destroy(window);
            sync(connection);
            for _ in 0..32 {
                if pending() == 0 {
                    break;
                }
                iterate(0);
            }
        };
        let line = |container: Widget, value: &CStr| {
            let text = label(value.as_ptr());
            align(text, 0.0);
            wrap(text, 1);
            mode(text, 2);
            width(text, 52);
            add(container, text);
            text
        };
        let markup = gtk!(gtk_label_set_markup, fn(Widget, *const libc::c_char));
        let heading = |container: Widget, value: &CStr| {
            // Keep process, Profile and operand text out of Pango markup.
            let escaped = value
                .to_string_lossy()
                .replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;");
            let formatted = CString::new(format!("<big><b>{escaped}</b></big>")).unwrap();
            markup(line(container, c""), formatted.as_ptr());
        };
        let update = gtk!(gtk_label_set_text, fn(Widget, *const libc::c_char));
        let frame = gtk!(gtk_frame_new, fn(*const libc::c_char) -> Widget);
        let row = gtk!(gtk_box_new, fn(i32, i32) -> Widget);
        let expand = gtk!(gtk_widget_set_hexpand, fn(Widget, i32));
        let image = gtk!(
            gtk_image_new_from_icon_name,
            fn(*const libc::c_char, i32) -> Widget
        );
        let set_caption = gtk!(gtk_expander_set_label_widget, fn(Widget, Widget));
        let min_chars = gtk!(gtk_label_set_width_chars, fn(Widget, i32));
        let grid = gtk!(gtk_grid_new, fn() -> Widget);
        let columns = gtk!(gtk_grid_set_column_spacing, fn(Widget, u32));
        let rows = gtk!(gtk_grid_set_row_spacing, fn(Widget, u32));
        let attach = gtk!(gtk_grid_attach, fn(Widget, Widget, i32, i32, i32, i32));
        let resizable = gtk!(gtk_window_set_resizable, fn(Widget, i32));
        if let Some(done) = touch {
            let deletable = gtk!(gtk_window_set_deletable, fn(Widget, i32));
            let spinner = gtk!(gtk_spinner_new, fn() -> Widget);
            let start = gtk!(gtk_spinner_start, fn(Widget));
            let window = create();
            title(window, c"reVault — Waiting for security key".as_ptr());
            // Closing a progress window cannot cancel an in-flight USB command.
            deletable(window, 0);
            resizable(window, 0);
            let area = content(window);
            border(area, 22);
            spacing(area, 10);
            let header = row(0, 12);
            add(area, header);
            let progress = spinner();
            add(header, progress);
            start(progress);
            heading(header, c"Checking your security key");
            line(area, &message);
            line(
                area,
                c"If you entered a PIN, verification may still be pending. Touch only when the key flashes.",
            );
            show(window);
            sync(display(window));
            while !done() {
                for _ in 0..32 {
                    if pending() == 0 {
                        break;
                    }
                    iterate(0);
                }
                std::thread::sleep(Duration::from_millis(16));
            }
            finish(window);
            return None;
        }
        if let Some((profile, code)) = recovery {
            use std::{os::raw::c_char, os::unix::ffi::OsStrExt};
            let atom = gtk!(gdk_atom_intern_static_string, fn(*const c_char) -> Widget);
            let clipboard = gtk!(gtk_clipboard_get, fn(Widget) -> Widget);
            let copy = gtk!(gtk_clipboard_set_text, fn(Widget, *const c_char, i32));
            let store = gtk!(gtk_clipboard_store, fn(Widget));
            let chooser = gtk!(gtk_file_chooser_widget_new, fn(i32) -> Widget);
            let filename = gtk!(gtk_file_chooser_get_filename, fn(Widget) -> *mut c_char);
            let suggested = gtk!(gtk_file_chooser_set_current_name, fn(Widget, *const c_char));
            let transient = gtk!(gtk_window_set_transient_for, fn(Widget, Widget));
            let free = gtk!(g_free, fn(Widget));
            let equal = gtk!(gtk_box_set_homogeneous, fn(Widget, i32));
            let margin = gtk!(gtk_widget_set_margin_top, fn(Widget, i32));
            let bottom = gtk!(gtk_widget_set_margin_bottom, fn(Widget, i32));
            let new_button = gtk!(gtk_button_new_with_label, fn(*const c_char) -> Widget);
            let connect = gtk!(
                g_signal_connect_data,
                fn(
                    Widget,
                    *const c_char,
                    unsafe extern "C" fn(Widget, Widget),
                    Widget,
                    Widget,
                    u32,
                ) -> libc::c_ulong
            );
            let win = create();
            title(win, c"reVault — Profile recovery".as_ptr());
            size(win, 480, -1);
            let area = content(win);
            border(area, 22);
            spacing(area, 12);
            heading(area, c"Save your recovery code");
            line(area, &message);
            line(area,c"Use this code with your unlocked Vault to replace a lost device or forgotten Profile PIN.");
            let panel = frame(std::ptr::null());
            add(area, panel);
            // Explicit length on the clipboard preserves a single unbroken code.
            let mut rows = zeroize::Zeroizing::new([0u8; 66]);
            rows[..32].copy_from_slice(&code.as_bytes()[..32]);
            rows[32] = b'\n';
            rows[33..65].copy_from_slice(&code.as_bytes()[32..]);
            let secret = line(panel, CStr::from_bytes_with_nul_unchecked(&*rows));
            class(style(secret), c"monospace".as_ptr());
            align(secret, 0.5);
            wrap(secret, 0);
            margin(secret, 16);
            bottom(secret, 16);
            let actions = row(0, 10);
            equal(actions, 1);
            add(area, actions);
            let mut choices = [2, 3].map(|id| RecoveryAction {
                window: win,
                respond,
                id,
            });
            for (caption, choice) in [c"Save to file…", c"Copy with Profile name"]
                .into_iter()
                .zip(&mut choices)
            {
                let control = new_button(caption.as_ptr());
                add(actions, control);
                connect(
                    control,
                    c"clicked".as_ptr(),
                    clicked,
                    std::ptr::from_mut(choice).cast(),
                    std::ptr::null_mut(),
                    0,
                );
            }
            let status = line(
                area,
                c"Files are plain text. Clipboard history may keep a copy.",
            );
            class(style(status), c"dim-label".as_ptr());
            line(area, c"This code alone can’t open your Vault. Anyone who can open your Vault and has this code can change your Profile protection. Store it offline, away from your Vault backup.");
            button(win, c"Cancel".as_ptr(), 0);
            let confirm = button(win, c"I’ve saved the code".as_ptr(), 1);
            class(style(confirm), c"suggested-action".as_ptr());
            default(win, 1);
            show(win);
            focus(confirm);
            let confirmed = loop {
                match run(win) {
                    1 => break true,
                    2 => {
                        let picker = create();
                        title(picker, c"Save recovery code to a new file".as_ptr());
                        transient(picker, win);
                        size(picker, 720, 480);
                        let files = chooser(1); // GTK_FILE_CHOOSER_ACTION_SAVE
                        suggested(files, c"revault-recovery.txt".as_ptr());
                        add(content(picker), files);
                        button(picker, c"Cancel".as_ptr(), 0);
                        button(picker, c"Save".as_ptr(), 1);
                        show(picker);
                        if run(picker) == 1 {
                            let path = filename(files);
                            let result = if path.is_null() {
                                false
                            } else {
                                let os =
                                    std::ffi::OsStr::from_bytes(CStr::from_ptr(path).to_bytes());
                                let saved = save_code(std::path::Path::new(os), code).is_ok();
                                free(path.cast());
                                saved
                            };
                            let feedback = if result {
                                c"Saved a private file. Keep it separate from your Vault."
                            } else {
                                c"Could not save. Choose a new filename in a writable folder."
                            };
                            update(status, feedback.as_ptr());
                        }
                        finish(picker);
                    }
                    3 => {
                        let board = clipboard(atom(c"CLIPBOARD".as_ptr()));
                        if !board.is_null() {
                            let mut record =
                                zeroize::Zeroizing::new(super::recovery_label(profile));
                            record.push_str(code);
                            copy(board, record.as_ptr().cast(), record.len() as i32);
                            store(board);
                            update(status,c"Copied the Profile name and code. Check your saved copy, then clear clipboard history.".as_ptr());
                        }
                    }
                    _ => break false,
                }
            };
            update(secret, c"".as_ptr());
            finish(win);
            return Some(if confirmed {
                Decision::Approved(Pin::default())
            } else {
                Decision::Denied
            });
        }
        let window = create();
        size(window, 460, -1);
        resizable(window, 0);
        if notice {
            title(window, c"reVault — Access notification".as_ptr());
            button(window, c"Dismiss".as_ptr(), 0);
        } else {
            title(
                window,
                request
                    .as_ref()
                    .map_or(c"reVault — Approve command", |r| r.title.as_c_str())
                    .as_ptr(),
            );
            button(window, c"Deny".as_ptr(), 0);
            let allow = button(
                window,
                request
                    .as_ref()
                    .map_or(c"Allow once", |r| r.action.as_c_str())
                    .as_ptr(),
                1,
            );
            if verified {
                class(style(allow), c"suggested-action".as_ptr());
            }
        }
        default(window, i32::from(verified && !notice));
        let area = content(window);
        border(area, 20);
        spacing(area, 16);
        let activates_default = gtk!(gtk_entry_set_activates_default, fn(Widget, i32));
        let field = entry();
        activates_default(field, i32::from(verified && !notice));
        visible(field, 0);
        if let Some(info) = &request {
            let header = row(0, 12);
            add(area, header);
            add(header, image(c"dialog-password-symbolic".as_ptr(), 5));
            let intro = row(1, 4);
            expand(intro, 1);
            add(header, intro);
            heading(intro, &message);
            line(intro, &info.consequence);

            let panel = frame(std::ptr::null());
            add(area, panel);
            let table = grid();
            border(table, 12);
            columns(table, 18);
            rows(table, 6);
            add(panel, table);
            // Only split the trusted formatting separators. Labels have
            // already been checked for newlines before entering the UI.
            for (i, detail) in std::iter::once(&info.summary)
                .chain(info.target.iter())
                .flat_map(|s| s.to_str().expect("validated UTF-8").lines())
                .enumerate()
            {
                let (key, value) = detail.split_once(": ").unwrap_or(("Policy", detail));
                for (column, part) in [key, value].into_iter().enumerate() {
                    let text = CString::new(part).expect("validated desktop text");
                    let cell = label(text.as_ptr());
                    align(cell, 0.0);
                    if column == 0 {
                        class(style(cell), c"dim-label".as_ptr());
                    } else {
                        expand(cell, 1);
                        wrap(cell, 1);
                        mode(cell, 2);
                        min_chars(cell, 16);
                        width(cell, 30);
                    }
                    attach(table, cell, column as i32, i as i32, 1, 1);
                }
            }

            let origin = row(1, 4);
            add(area, origin);
            let details = expander(std::ptr::null());
            let caption = label(info.parent.as_ptr());
            wrap(caption, 1);
            mode(caption, 2);
            min_chars(caption, 27);
            width(caption, 44);
            set_caption(details, caption);
            line(details, &info.chain);
            add(origin, details);
            line(origin, c"Deny unexpected requests.");

            if verified || info.next.is_some() {
                let input = row(1, 6);
                add(area, input);
                if verified {
                    markup(line(input, c""), info.pin_caption.as_ptr());
                    add(input, field);
                }
                if let Some(next) = &info.next {
                    line(input, next);
                }
            }
        } else {
            line(area, &message);
        }
        let countdown_label = request.as_ref().map(|_| line(area, c""));
        show(window);
        if let Some(label) = countdown_label {
            hide(label);
        }
        if verified {
            focus(field);
        }
        let mut timer = Timeout {
            deadline: request
                .as_ref()
                .map_or_else(|| Instant::now() + Duration::from_secs(6), |r| r.deadline),
            label: countdown_label,
            last: None,
            update,
            show,
            window,
            respond,
            fired: false,
        };
        let source = schedule(
            if notice { 6000 } else { 250 },
            expire,
            std::ptr::from_mut(&mut timer).cast(),
        );
        let approved = source != 0 && run(window) == 1;
        if !timer.fired && source != 0 {
            remove(source);
        }
        let result = if approved {
            CStr::from_ptr(get(field))
                .to_str()
                .ok()
                .map(|v| Decision::Approved(Pin::new(v.to_owned())))
        } else if source != 0 {
            Some(Decision::Denied)
        } else {
            None
        };
        set(field, c"".as_ptr());
        if !verified {
            destroy(field);
        }
        finish(window);
        result
    }
}
