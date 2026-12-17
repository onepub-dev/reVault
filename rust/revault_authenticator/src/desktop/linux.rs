//! Use the desktop's GTK 3 runtime when present. No helper process, shell,
//! or mandatory link-time dependency for headless CLI installations.
use super::Pin;
use std::ffi::{c_void, CStr, CString};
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
struct Timeout {
    window: Widget,
    respond: unsafe extern "C" fn(Widget, i32),
    fired: bool,
}
unsafe extern "C" fn expire(data: Widget) -> i32 {
    // SAFETY: the main loop owns this source until it fires or is removed.
    unsafe {
        let timer = &mut *data.cast::<Timeout>();
        timer.fired = true;
        (timer.respond)(timer.window, 0);
    }
    0
}
pub(super) fn dialog(message: &str, verified: bool, notice: bool) -> Option<Pin> {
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
        let window = create();
        if notice {
            title(window, c"reVault — Access notification".as_ptr());
            button(window, c"Dismiss".as_ptr(), 0);
        } else {
            title(window, c"reVault — Access request".as_ptr());
            button(window, c"Deny".as_ptr(), 0);
            button(window, c"Allow once".as_ptr(), 1);
        }
        default(window, 0);
        let area = content(window);
        border(area, 20);
        let text = label(message.as_ptr());
        wrap(text, 1);
        mode(text, 2);
        width(text, 60);
        add(area, text);
        let field = entry();
        visible(field, 0);
        if verified {
            add(area, label(c"Security key PIN".as_ptr()));
            add(area, field);
        }
        show(window);
        let mut timer = Timeout {
            window,
            respond,
            fired: false,
        };
        let source = schedule(
            if notice { 6000 } else { 60000 },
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
                .map(|v| Pin::new(v.to_owned()))
        } else {
            None
        };
        set(field, c"".as_ptr());
        if !verified {
            destroy(field);
        }
        destroy(window);
        result
    }
}
