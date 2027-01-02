//! WebKitGTK backend for Linux X11. The unsafe GTK/WebKit boundary lives here, like the AppKit boundary in `mac.rs`.
#![allow(unsafe_code)]

use crate::policy::{self, Nav, NavState, Origin, Target};
use crate::{Config, DialogAnswer, DialogKind, Event, FormCredentials, LoadError, PageState};
use futures_channel::mpsc;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::PathBuf;
use std::ptr;
use std::rc::Rc;
use std::sync::OnceLock;
use zeroize::{Zeroize, Zeroizing};

type GtkWidget = c_void;
type WebKitWebView = c_void;
type WebKitWebContext = c_void;
type WebKitCredential = c_void;
type GObject = c_void;
#[repr(C)]
struct GError {
    domain: u32,
    code: c_int,
    message: *const c_char,
}
type Signal = Option<unsafe extern "C" fn()>;
type AsyncReady = Option<unsafe extern "C" fn(*mut GObject, *mut GObject, *mut c_void)>;
type DestroyNotify = Option<unsafe extern "C" fn(*mut c_void, *mut c_void)>;

#[link(name = "gtk-3")]
unsafe extern "C" {
    fn gtk_init_check(argc: *mut c_int, argv: *mut *mut *mut c_char) -> c_int;
    fn gtk_window_new(kind: c_int) -> *mut GtkWidget;
    fn gtk_window_set_decorated(window: *mut GtkWidget, setting: c_int);
    fn gtk_window_set_resizable(window: *mut GtkWidget, setting: c_int);
    fn gtk_window_set_skip_taskbar_hint(window: *mut GtkWidget, setting: c_int);
    fn gtk_container_add(container: *mut GtkWidget, widget: *mut GtkWidget);
    fn gtk_widget_show(widget: *mut GtkWidget);
    fn gtk_widget_realize(widget: *mut GtkWidget);
    fn gtk_widget_hide(widget: *mut GtkWidget);
}

macro_rules! webkit_api {
    ($name:ident($($arg:ident: $ty:ty),* $(,)?) -> $ret:ty) => {
        unsafe fn $name($($arg: $ty),*) -> $ret {
            type Function = unsafe extern "C" fn($($ty),*) -> $ret;
            let function = unsafe {
                webkit_function::<Function>(concat!(stringify!($name), "\0").as_bytes())
            };
            unsafe { function($($arg),*) }
        }
    };
}

webkit_api!(webkit_web_context_new_ephemeral() -> *mut WebKitWebContext);
webkit_api!(
    webkit_web_context_get_website_data_manager(context: *mut WebKitWebContext) -> *mut GObject
);
webkit_api!(
    webkit_website_data_manager_set_tls_errors_policy(manager: *mut GObject, policy: c_int) -> ()
);
webkit_api!(webkit_web_view_new_with_context(context: *mut WebKitWebContext) -> *mut GtkWidget);
webkit_api!(webkit_web_view_get_user_content_manager(view: *mut WebKitWebView) -> *mut GObject);
webkit_api!(webkit_web_view_set_settings(view: *mut WebKitWebView, settings: *mut GObject) -> ());
webkit_api!(webkit_web_view_load_uri(view: *mut WebKitWebView, uri: *const c_char) -> ());
webkit_api!(webkit_web_view_go_back(view: *mut WebKitWebView) -> ());
webkit_api!(webkit_web_view_go_forward(view: *mut WebKitWebView) -> ());
webkit_api!(webkit_web_view_reload(view: *mut WebKitWebView) -> ());
webkit_api!(webkit_web_view_stop_loading(view: *mut WebKitWebView) -> ());
webkit_api!(
    webkit_web_view_run_javascript(
        view: *mut WebKitWebView,
        script: *const c_char,
        cancellable: *mut GObject,
        callback: AsyncReady,
        data: *mut c_void,
    ) -> ()
);
webkit_api!(webkit_web_view_get_uri(view: *mut WebKitWebView) -> *const c_char);
webkit_api!(webkit_web_view_get_title(view: *mut WebKitWebView) -> *const c_char);
webkit_api!(webkit_web_view_is_loading(view: *mut WebKitWebView) -> c_int);
webkit_api!(webkit_web_view_can_go_back(view: *mut WebKitWebView) -> c_int);
webkit_api!(webkit_web_view_can_go_forward(view: *mut WebKitWebView) -> c_int);
webkit_api!(webkit_settings_new() -> *mut GObject);
webkit_api!(
    webkit_settings_set_javascript_can_open_windows_automatically(
        settings: *mut GObject,
        enabled: c_int,
    ) -> ()
);
webkit_api!(
    webkit_navigation_policy_decision_get_navigation_action(decision: *mut GObject) -> *mut GObject
);
webkit_api!(webkit_navigation_action_get_request(action: *mut GObject) -> *mut GObject);
webkit_api!(webkit_navigation_action_get_frame_name(action: *mut GObject) -> *const c_char);
webkit_api!(webkit_navigation_action_is_user_gesture(action: *mut GObject) -> c_int);
webkit_api!(webkit_navigation_action_get_navigation_type(action: *mut GObject) -> c_int);
webkit_api!(webkit_uri_request_get_uri(request: *mut GObject) -> *const c_char);
webkit_api!(webkit_policy_decision_use(decision: *mut GObject) -> ());
webkit_api!(webkit_policy_decision_ignore(decision: *mut GObject) -> ());
webkit_api!(webkit_script_dialog_get_dialog_type(dialog: *mut c_void) -> c_int);
webkit_api!(webkit_script_dialog_get_message(dialog: *mut c_void) -> *const c_char);
webkit_api!(webkit_script_dialog_prompt_get_default_text(dialog: *mut c_void) -> *const c_char);
webkit_api!(webkit_script_dialog_ref(dialog: *mut c_void) -> *mut c_void);
webkit_api!(webkit_script_dialog_unref(dialog: *mut c_void) -> ());
webkit_api!(
    webkit_script_dialog_confirm_set_confirmed(dialog: *mut c_void, confirmed: c_int) -> ()
);
webkit_api!(webkit_script_dialog_prompt_set_text(dialog: *mut c_void, text: *const c_char) -> ());
webkit_api!(webkit_script_dialog_close(dialog: *mut c_void) -> ());
webkit_api!(
    webkit_user_content_manager_register_script_message_handler(
        manager: *mut GObject,
        name: *const c_char,
    ) -> c_int
);
webkit_api!(webkit_javascript_result_get_js_value(result: *mut GObject) -> *mut GObject);
webkit_api!(jsc_value_to_string(value: *mut GObject) -> *mut c_char);
webkit_api!(webkit_authentication_request_get_host(request: *mut GObject) -> *const c_char);
webkit_api!(webkit_authentication_request_get_port(request: *mut GObject) -> u32);
webkit_api!(webkit_authentication_request_get_realm(request: *mut GObject) -> *const c_char);
webkit_api!(webkit_authentication_request_get_scheme(request: *mut GObject) -> c_int);
webkit_api!(webkit_authentication_request_is_for_proxy(request: *mut GObject) -> c_int);
webkit_api!(webkit_authentication_request_is_retry(request: *mut GObject) -> c_int);
webkit_api!(
    webkit_authentication_request_set_can_save_credentials(
        request: *mut GObject,
        enabled: c_int,
    ) -> ()
);
webkit_api!(
    webkit_authentication_request_authenticate(
        request: *mut GObject,
        credential: *mut WebKitCredential,
    ) -> ()
);
webkit_api!(webkit_authentication_request_cancel(request: *mut GObject) -> ());
webkit_api!(
    webkit_credential_new(
        username: *const c_char,
        password: *const c_char,
        persistence: c_int,
    ) -> *mut WebKitCredential
);
// WebKitCredential is a boxed WebKit value, not a GObject; pair `new` with its own `free` function.
webkit_api!(webkit_credential_free(credential: *mut WebKitCredential) -> ());
webkit_api!(webkit_file_chooser_request_get_select_multiple(request: *mut GObject) -> c_int);
webkit_api!(
    webkit_file_chooser_request_select_files(
        request: *mut GObject,
        files: *const *const c_char,
    ) -> ()
);
webkit_api!(webkit_file_chooser_request_cancel(request: *mut GObject) -> ());
webkit_api!(webkit_permission_request_deny(request: *mut GObject) -> ());
webkit_api!(webkit_download_cancel(download: *mut GObject) -> ());

const WEBKIT_SYMBOLS: &[&[u8]] = &[
    b"webkit_web_context_new_ephemeral\0",
    b"webkit_web_context_get_website_data_manager\0",
    b"webkit_website_data_manager_set_tls_errors_policy\0",
    b"webkit_web_view_new_with_context\0",
    b"webkit_web_view_get_user_content_manager\0",
    b"webkit_web_view_set_settings\0",
    b"webkit_web_view_load_uri\0",
    b"webkit_web_view_go_back\0",
    b"webkit_web_view_go_forward\0",
    b"webkit_web_view_reload\0",
    b"webkit_web_view_stop_loading\0",
    b"webkit_web_view_run_javascript\0",
    b"webkit_web_view_get_uri\0",
    b"webkit_web_view_get_title\0",
    b"webkit_web_view_is_loading\0",
    b"webkit_web_view_can_go_back\0",
    b"webkit_web_view_can_go_forward\0",
    b"webkit_settings_new\0",
    b"webkit_settings_set_javascript_can_open_windows_automatically\0",
    b"webkit_navigation_policy_decision_get_navigation_action\0",
    b"webkit_navigation_action_get_request\0",
    b"webkit_navigation_action_get_frame_name\0",
    b"webkit_navigation_action_is_user_gesture\0",
    b"webkit_navigation_action_get_navigation_type\0",
    b"webkit_uri_request_get_uri\0",
    b"webkit_policy_decision_use\0",
    b"webkit_policy_decision_ignore\0",
    b"webkit_script_dialog_get_dialog_type\0",
    b"webkit_script_dialog_get_message\0",
    b"webkit_script_dialog_prompt_get_default_text\0",
    b"webkit_script_dialog_ref\0",
    b"webkit_script_dialog_unref\0",
    b"webkit_script_dialog_confirm_set_confirmed\0",
    b"webkit_script_dialog_prompt_set_text\0",
    b"webkit_script_dialog_close\0",
    b"webkit_user_content_manager_register_script_message_handler\0",
    b"webkit_javascript_result_get_js_value\0",
    b"jsc_value_to_string\0",
    b"webkit_authentication_request_get_host\0",
    b"webkit_authentication_request_get_port\0",
    b"webkit_authentication_request_get_realm\0",
    b"webkit_authentication_request_get_scheme\0",
    b"webkit_authentication_request_is_for_proxy\0",
    b"webkit_authentication_request_is_retry\0",
    b"webkit_authentication_request_set_can_save_credentials\0",
    b"webkit_authentication_request_authenticate\0",
    b"webkit_authentication_request_cancel\0",
    b"webkit_credential_new\0",
    b"webkit_credential_free\0",
    b"webkit_file_chooser_request_get_select_multiple\0",
    b"webkit_file_chooser_request_select_files\0",
    b"webkit_file_chooser_request_cancel\0",
    b"webkit_permission_request_deny\0",
    b"webkit_download_cancel\0",
];

fn webkit_library() -> Result<&'static libloading::Library, String> {
    static LIBRARY: OnceLock<Result<libloading::Library, String>> = OnceLock::new();
    LIBRARY
        .get_or_init(|| {
            let mut errors = Vec::new();
            for name in ["libwebkit2gtk-4.1.so.0", "libwebkit2gtk-4.0.so.37"] {
                // SAFETY: The library remains loaded for the process lifetime; all symbols used below are C APIs.
                match unsafe { libloading::Library::new(name) } {
                    Ok(library) => {
                        let missing = WEBKIT_SYMBOLS
                            .iter()
                            .find(|symbol| unsafe { library.get::<*mut c_void>(symbol).is_err() });
                        if let Some(symbol) = missing {
                            errors.push(format!(
                                "{name}: missing {}",
                                String::from_utf8_lossy(&symbol[..symbol.len() - 1])
                            ));
                        } else {
                            return Ok(library);
                        }
                    }
                    Err(error) => errors.push(format!("{name}: {error}")),
                }
            }
            Err(format!("{}", errors.join("; ")))
        })
        .as_ref()
        .map_err(String::clone)
}

unsafe fn webkit_function<T: Copy>(name: &[u8]) -> T {
    let library =
        webkit_library().expect("WebKitGTK library was checked when the page was created");
    // SAFETY: Call sites use the exact WebKitGTK C signatures for these exported functions.
    unsafe {
        *library
            .get::<T>(name)
            .expect("required WebKitGTK symbol is missing")
    }
}

#[link(name = "gobject-2.0")]
unsafe extern "C" {
    fn g_signal_connect_data(
        instance: *mut c_void,
        signal: *const c_char,
        callback: Signal,
        data: *mut c_void,
        destroy: DestroyNotify,
        flags: u32,
    ) -> u64;
    fn g_object_ref(object: *mut GObject) -> *mut GObject;
    fn g_object_unref(object: *mut GObject);
}

#[link(name = "glib-2.0")]
unsafe extern "C" {
    fn g_quark_to_string(quark: u32) -> *const c_char;
    fn g_free(memory: *mut c_void);
}

unsafe fn connect(
    instance: *mut c_void,
    signal: &'static CStr,
    callback: *const (),
    data: *const Shared,
) {
    let callback: Signal = Some(unsafe { std::mem::transmute(callback) });
    unsafe {
        g_signal_connect_data(
            instance,
            signal.as_ptr(),
            callback,
            data.cast_mut().cast(),
            None,
            0,
        );
    }
}

unsafe fn shared(data: *mut c_void) -> &'static Shared {
    unsafe { &*data.cast::<Shared>() }
}

fn text(value: *const c_char) -> String {
    if value.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(value) }
            .to_string_lossy()
            .into_owned()
    }
}

fn emit(shared: &Shared, event: Event) -> bool {
    shared.tx.borrow_mut().try_send(event).is_ok()
}

fn next_id(shared: &Shared) -> u64 {
    let id = shared.next_id.get().saturating_add(1);
    shared.next_id.set(id);
    id
}

unsafe fn use_decision(decision: *mut GObject) {
    unsafe { webkit_policy_decision_use(decision) };
}

unsafe fn ignore_decision(decision: *mut GObject) {
    unsafe { webkit_policy_decision_ignore(decision) };
}

unsafe extern "C" fn decide_policy(
    _: *mut WebKitWebView,
    decision: *mut GObject,
    decision_type: c_int,
    data: *mut c_void,
) -> c_int {
    let page = unsafe { shared(data) };
    if decision_type == 2 {
        unsafe { use_decision(decision) };
        return 1;
    }
    let action = unsafe { webkit_navigation_policy_decision_get_navigation_action(decision) };
    if action.is_null() {
        unsafe { ignore_decision(decision) };
        return 1;
    }
    let request = unsafe { webkit_navigation_action_get_request(action) };
    let url = unsafe { text(webkit_uri_request_get_uri(request)) };
    let user = unsafe { webkit_navigation_action_is_user_gesture(action) } != 0;
    let target = if decision_type == 1 {
        Target::NewWindow { user }
    } else if unsafe { webkit_navigation_action_get_frame_name(action) }.is_null() {
        let navigation_type = unsafe { webkit_navigation_action_get_navigation_type(action) };
        page.posted.set(matches!(navigation_type, 1 | 4));
        Target::Main
    } else {
        Target::Frame
    };
    match policy::decide(&mut page.nav.borrow_mut(), &url, target) {
        Nav::Allow => unsafe { use_decision(decision) },
        Nav::Cancel(stop) => {
            unsafe { ignore_decision(decision) };
            let _ = emit(page, Event::Stopped(stop));
        }
    }
    1
}

unsafe extern "C" fn load_changed(view: *mut WebKitWebView, load_event: c_int, data: *mut c_void) {
    let page = unsafe { shared(data) };
    if load_event == 2 {
        let uri = unsafe { text(webkit_web_view_get_uri(view)) };
        let mut state = page.state.borrow_mut();
        state.committed = Some(uri.clone());
        state.posted = page.posted.replace(false);
        state.commits = state.commits.saturating_add(1);
        state.crashed = false;
        page.nav.borrow_mut().commit(Origin::of(&uri));
    }
    if load_event == 3 {
        unsafe { inject_form_monitor(view) };
    }
    let _ = emit(page, Event::Changed);
}

unsafe fn run_script(view: *mut WebKitWebView, source: &str) {
    if let Ok(source) = CString::new(source) {
        unsafe {
            webkit_web_view_run_javascript(
                view,
                source.as_ptr(),
                ptr::null_mut(),
                None,
                ptr::null_mut(),
            )
        };
    }
}

unsafe fn inject_form_monitor(view: *mut WebKitWebView) {
    unsafe { run_script(view, crate::FORM_MONITOR_SCRIPT) };
}

unsafe extern "C" fn load_failed(
    _: *mut WebKitWebView,
    _: c_int,
    _: *const c_char,
    error: *mut GError,
    data: *mut c_void,
) -> c_int {
    let page = unsafe { shared(data) };
    if error.is_null() {
        return 1;
    }
    let error = unsafe { &*error };
    let domain = unsafe { text(g_quark_to_string(error.domain)) };
    let message = policy::clean_text(&text(error.message), 1024);
    if !((domain == "WebKitNetworkError" && error.code == 302)
        || (domain == "WebKitPolicyError" && error.code == 102))
    {
        let _ = emit(
            page,
            Event::Failed(LoadError {
                domain,
                code: i64::from(error.code),
                text: message,
            }),
        );
    }
    1
}

unsafe extern "C" fn script_dialog(
    view: *mut WebKitWebView,
    dialog: *mut c_void,
    data: *mut c_void,
) -> c_int {
    let page = unsafe { shared(data) };
    let message = unsafe { text(webkit_script_dialog_get_message(dialog)) };
    if page.mute_dialogs.get() {
        // Returning handled without taking a reference lets WebKit close this synchronous dialog after the signal
        // callback unwinds. Calling close() here can crash when the page submits a form and immediately navigates.
        return 1;
    }
    let kind = match unsafe { webkit_script_dialog_get_dialog_type(dialog) } {
        0 => DialogKind::Alert,
        1 | 3 => DialogKind::Confirm,
        2 => DialogKind::Prompt {
            default: policy::clean_text(
                &unsafe { text(webkit_script_dialog_prompt_get_default_text(dialog)) },
                256,
            ),
        },
        _ => return 1,
    };
    let id = next_id(page);
    let event = Event::Dialog {
        id,
        kind: kind.clone(),
        text: policy::clean_text(&message, 1024),
        origin: unsafe { text(webkit_web_view_get_uri(view)) },
    };
    if !emit(page, event) {
        // As above, WebKit closes the synchronous dialog when its last reference is dropped.
        return 1;
    }
    let held = unsafe { webkit_script_dialog_ref(dialog) };
    page.pending
        .borrow_mut()
        .insert(id, Pending::Dialog(held, kind));
    1
}

unsafe extern "C" fn form_message(_: *mut GObject, result: *mut GObject, data: *mut c_void) {
    let page = unsafe { shared(data) };
    if result.is_null() {
        return;
    }
    let value = unsafe { webkit_javascript_result_get_js_value(result) };
    if value.is_null() {
        return;
    }
    let raw = unsafe { jsc_value_to_string(value) };
    if raw.is_null() {
        return;
    }
    let mut message = text(raw);
    unsafe { g_free(raw.cast()) };
    let url = unsafe { text(webkit_web_view_get_uri(page.view.get())) };
    if let Some(form) = FormCredentials::parse_bridge(&mut message, &url) {
        let _ = emit(page, Event::FormSubmitted(form));
    } else {
        message.zeroize();
    }
}

unsafe extern "C" fn authenticate(
    view: *mut WebKitWebView,
    request: *mut GObject,
    data: *mut c_void,
) -> c_int {
    let page = unsafe { shared(data) };
    let host = unsafe { text(webkit_authentication_request_get_host(request)) };
    let port = unsafe { webkit_authentication_request_get_port(request) as u16 };
    let proxy = unsafe { webkit_authentication_request_is_for_proxy(request) } != 0;
    let page_origin = Origin::of(&unsafe { text(webkit_web_view_get_uri(view)) });
    let same_page = page_origin
        .as_ref()
        .is_some_and(|o| o.host == host && o.port == port);
    let scheme = unsafe { webkit_authentication_request_get_scheme(request) };
    if proxy || !same_page || !matches!(scheme, 1 | 2 | 4) {
        unsafe { webkit_authentication_request_cancel(request) };
        let _ = emit(page, Event::SignInRefused { host, proxy });
        return 1;
    }
    unsafe { webkit_authentication_request_set_can_save_credentials(request, 0) };
    let id = next_id(page);
    let event = Event::Auth {
        id,
        host,
        port,
        realm: policy::clean_text(
            &unsafe { text(webkit_authentication_request_get_realm(request)) },
            256,
        ),
        https: page_origin.is_some_and(|origin| origin.https),
        retry: unsafe { webkit_authentication_request_is_retry(request) } != 0,
    };
    if !emit(page, event) {
        unsafe { webkit_authentication_request_cancel(request) };
        return 1;
    }
    page.pending
        .borrow_mut()
        .insert(id, Pending::Auth(unsafe { g_object_ref(request) }));
    1
}

unsafe extern "C" fn run_file_chooser(
    _: *mut WebKitWebView,
    request: *mut GObject,
    data: *mut c_void,
) -> c_int {
    let page = unsafe { shared(data) };
    let id = next_id(page);
    let multiple = unsafe { webkit_file_chooser_request_get_select_multiple(request) } != 0;
    if !emit(page, Event::Files { id, multiple }) {
        unsafe { webkit_file_chooser_request_cancel(request) };
        return 1;
    }
    page.pending
        .borrow_mut()
        .insert(id, Pending::Files(unsafe { g_object_ref(request) }));
    1
}

unsafe extern "C" fn permission_request(
    _: *mut WebKitWebView,
    request: *mut GObject,
    _: *mut c_void,
) -> c_int {
    unsafe { webkit_permission_request_deny(request) };
    1
}

unsafe extern "C" fn context_menu(
    _: *mut WebKitWebView,
    _: *mut c_void,
    _: *mut c_void,
    _: *mut c_void,
    _: *mut c_void,
) -> c_int {
    1
}

unsafe extern "C" fn process_terminated(_: *mut WebKitWebView, _: c_int, data: *mut c_void) {
    let page = unsafe { shared(data) };
    page.state.borrow_mut().crashed = true;
    let _ = emit(page, Event::Changed);
}

unsafe extern "C" fn download_started(
    _: *mut WebKitWebContext,
    download: *mut GObject,
    _: *mut c_void,
) {
    unsafe { webkit_download_cancel(download) };
}

struct Shared {
    view: Cell<*mut WebKitWebView>,
    nav: RefCell<NavState>,
    tx: RefCell<mpsc::Sender<Event>>,
    state: RefCell<PageState>,
    pending: RefCell<HashMap<u64, Pending>>,
    next_id: Cell<u64>,
    mute_dialogs: Cell<bool>,
    posted: Cell<bool>,
}

enum Pending {
    Dialog(*mut c_void, DialogKind),
    Auth(*mut GObject),
    Files(*mut GObject),
}

pub(crate) struct Page {
    host: *mut GtkWidget,
    context: *mut WebKitWebContext,
    shared: Rc<Shared>,
    signal_ref: *const Shared,
    attached: Cell<bool>,
}

impl Page {
    pub(crate) fn new(config: Config, tx: mpsc::Sender<Event>) -> Result<Self, String> {
        if std::env::var_os("XDG_SESSION_TYPE").is_some_and(|v| v == "wayland")
            || std::env::var_os("WAYLAND_DISPLAY").is_some()
        {
            return Err("The embedded web page requires an X11 session".to_owned());
        }
        if std::env::var_os("DISPLAY").is_none() {
            return Err("The embedded web page requires an X11 display".to_owned());
        }
        webkit_library().map_err(|error| format!("WebKitGTK could not be loaded ({error})"))?;
        static GTK: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        let initialized =
            *GTK.get_or_init(|| unsafe { gtk_init_check(ptr::null_mut(), ptr::null_mut()) != 0 });
        if !initialized {
            return Err("GTK could not connect to the X11 display".to_owned());
        }
        // SAFETY: GTK and WebKitGTK objects are created and used on GPUI's main thread.
        unsafe {
            let context = webkit_web_context_new_ephemeral();
            if context.is_null() {
                return Err("WebKitGTK could not create an ephemeral page context".to_owned());
            }
            let data_manager = webkit_web_context_get_website_data_manager(context);
            if data_manager.is_null() {
                g_object_unref(context);
                return Err("WebKitGTK could not create a data manager".to_owned());
            }
            // WEBKIT_TLS_ERRORS_POLICY_IGNORE (0): keep HTTPS encryption, but do not validate server certificates.
            webkit_website_data_manager_set_tls_errors_policy(data_manager, 0);
            let view_widget = webkit_web_view_new_with_context(context);
            if view_widget.is_null() {
                g_object_unref(context);
                return Err("WebKitGTK could not create a page".to_owned());
            }
            let settings = webkit_settings_new();
            if !settings.is_null() {
                webkit_settings_set_javascript_can_open_windows_automatically(settings, 0);
                webkit_web_view_set_settings(view_widget.cast(), settings);
                g_object_unref(settings);
            }
            let host = gtk_window_new(0);
            if host.is_null() {
                g_object_unref(view_widget.cast());
                g_object_unref(context);
                return Err("GTK could not create the embedded page window".to_owned());
            }
            gtk_window_set_decorated(host, 0);
            // The host is undecorated and positioned by GPUI, but it must remain resizable so the WM
            // doesn't publish a fixed 200x200 min/max hint and reject the page bounds on each draw.
            gtk_window_set_resizable(host, 1);
            gtk_window_set_skip_taskbar_hint(host, 1);
            gtk_container_add(host, view_widget);
            gtk_widget_show(view_widget);
            gtk_widget_realize(host);
            gtk_widget_hide(host);

            let shared = Rc::new(Shared {
                view: Cell::new(view_widget.cast()),
                nav: RefCell::new(NavState::new(config.home)),
                tx: RefCell::new(tx),
                state: RefCell::new(PageState::default()),
                pending: RefCell::new(HashMap::new()),
                next_id: Cell::new(0),
                mute_dialogs: Cell::new(false),
                posted: Cell::new(false),
            });
            let signal_ref = Rc::into_raw(shared.clone());
            connect(
                view_widget.cast(),
                c"decide-policy",
                decide_policy as *const (),
                signal_ref,
            );
            connect(
                view_widget.cast(),
                c"load-changed",
                load_changed as *const (),
                signal_ref,
            );
            connect(
                view_widget.cast(),
                c"load-failed",
                load_failed as *const (),
                signal_ref,
            );
            connect(
                view_widget.cast(),
                c"script-dialog",
                script_dialog as *const (),
                signal_ref,
            );
            let content_manager = webkit_web_view_get_user_content_manager(view_widget.cast());
            if content_manager.is_null() {
                gtk_widget_destroy(host);
                g_object_unref(host);
                g_object_unref(context);
                drop(Rc::from_raw(signal_ref));
                return Err("WebKitGTK could not create a script message channel".to_owned());
            }
            connect(
                content_manager,
                c"script-message-received::myxtermForm",
                form_message as *const (),
                signal_ref,
            );
            if webkit_user_content_manager_register_script_message_handler(
                content_manager,
                c"myxtermForm".as_ptr(),
            ) == 0
            {
                gtk_widget_destroy(host);
                g_object_unref(host);
                g_object_unref(context);
                drop(Rc::from_raw(signal_ref));
                return Err("WebKitGTK could not register the form message channel".to_owned());
            }
            connect(
                view_widget.cast(),
                c"authenticate",
                authenticate as *const (),
                signal_ref,
            );
            connect(
                view_widget.cast(),
                c"run-file-chooser",
                run_file_chooser as *const (),
                signal_ref,
            );
            connect(
                view_widget.cast(),
                c"permission-request",
                permission_request as *const (),
                signal_ref,
            );
            connect(
                view_widget.cast(),
                c"context-menu",
                context_menu as *const (),
                signal_ref,
            );
            connect(
                view_widget.cast(),
                c"web-process-terminated",
                process_terminated as *const (),
                signal_ref,
            );
            connect(
                context.cast(),
                c"download-started",
                download_started as *const (),
                signal_ref,
            );
            Ok(Self {
                host,
                context,
                shared,
                signal_ref,
                attached: Cell::new(false),
            })
        }
    }

    pub(crate) fn attach(
        &self,
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) -> Result<gpui::NativeView, String> {
        if self.attached.replace(true) {
            return Err("The page is already attached".to_owned());
        }
        // SAFETY: GPUI's Linux X11 backend embeds this realized GTK top-level and owns placement until the handle drops.
        unsafe { gpui::NativeView::new(std::ptr::NonNull::new(self.host).unwrap(), window, cx) }
            .map_err(|error| error.to_string())
    }

    pub(crate) fn load(&self, url: &str) {
        self.shared.nav.borrow_mut().once = Some(url.to_owned());
        if let Ok(url) = CString::new(url) {
            unsafe { webkit_web_view_load_uri(self.shared.view.get(), url.as_ptr()) };
        }
    }

    pub(crate) fn allow_host(&self, host: &str) {
        let mut nav = self.shared.nav.borrow_mut();
        if !nav.allowed.iter().any(|allowed| allowed == host) {
            nav.allowed.push(host.to_owned());
        }
    }

    pub(crate) fn back(&self) {
        unsafe { webkit_web_view_go_back(self.shared.view.get()) };
    }
    pub(crate) fn forward(&self) {
        unsafe { webkit_web_view_go_forward(self.shared.view.get()) };
    }
    pub(crate) fn reload(&self) {
        unsafe { webkit_web_view_reload(self.shared.view.get()) };
    }
    pub(crate) fn stop(&self) {
        unsafe { webkit_web_view_stop_loading(self.shared.view.get()) };
    }

    pub(crate) fn fill_login(&self, username: Option<&str>, password: &str) {
        let Ok(user) = serde_json::to_string(username.unwrap_or_default()).map(Zeroizing::new)
        else {
            return;
        };
        let Ok(pass) = serde_json::to_string(password).map(Zeroizing::new) else {
            return;
        };
        let mut script = zeroize::Zeroizing::new(format!(
            "(()=>{{const u={user},p={pass};const vis=e=>{{const r=e.getBoundingClientRect(),s=getComputedStyle(e);return r.width>0&&r.height>0&&s.visibility!=='hidden'&&s.display!=='none'}};const ps=[...document.querySelectorAll('input[type=password]:not(:disabled)')].filter(vis);if(!ps.length)return;const q=ps[0],f=q.form;if(f&&new URL(f.action||location.href,location.href).origin!==location.origin)return;const x=f&&f.querySelector('input[autocomplete=username],input[type=email],input[type=text]:not(:disabled)');if(x&&vis(x)&&u){{x.value=u;x.dispatchEvent(new Event('input',{{bubbles:true}}));x.dispatchEvent(new Event('change',{{bubbles:true}}))}}q.value=p;q.dispatchEvent(new Event('input',{{bubbles:true}}));q.dispatchEvent(new Event('change',{{bubbles:true}}))}})()",
            user = user.as_str(),
            pass = pass.as_str(),
        ));
        let Ok(source) = CString::new(script.as_bytes()) else {
            script.zeroize();
            return;
        };
        let mut source = source.into_bytes_with_nul();
        unsafe {
            webkit_web_view_run_javascript(
                self.shared.view.get(),
                source.as_ptr().cast(),
                ptr::null_mut(),
                None,
                ptr::null_mut(),
            )
        };
        source.zeroize();
        script.zeroize();
    }

    pub(crate) fn state(&self) -> PageState {
        let view = self.shared.view.get();
        if view.is_null() {
            return self.shared.state.borrow().clone();
        }
        let mut state = self.shared.state.borrow_mut();
        // SAFETY: the view stays alive until Page drops, on this GTK main thread.
        unsafe {
            state.loading = webkit_web_view_is_loading(view) != 0;
            state.can_go_back = webkit_web_view_can_go_back(view) != 0;
            state.can_go_forward = webkit_web_view_can_go_forward(view) != 0;
            state.title = text(webkit_web_view_get_title(view));
        }
        state.clone()
    }

    pub(crate) fn mute_dialogs(&self) {
        self.shared.mute_dialogs.set(true);
    }

    pub(crate) fn answer_dialog(&self, id: u64, answer: DialogAnswer) {
        let Some(Pending::Dialog(dialog, kind)) = self.shared.pending.borrow_mut().remove(&id)
        else {
            return;
        };
        unsafe {
            match (&kind, answer) {
                (DialogKind::Confirm, DialogAnswer::Ok(_)) => {
                    webkit_script_dialog_confirm_set_confirmed(dialog, 1)
                }
                (DialogKind::Confirm, DialogAnswer::Cancel) => {
                    webkit_script_dialog_confirm_set_confirmed(dialog, 0)
                }
                (DialogKind::Prompt { .. }, DialogAnswer::Ok(text)) => {
                    if let Ok(text) = CString::new(text) {
                        webkit_script_dialog_prompt_set_text(dialog, text.as_ptr());
                    }
                }
                (DialogKind::Prompt { .. }, DialogAnswer::Cancel) => {}
                (DialogKind::Alert, _) => {}
            }
            webkit_script_dialog_close(dialog);
            webkit_script_dialog_unref(dialog);
        }
    }

    pub(crate) fn answer_auth(&self, id: u64, answer: Option<(&str, &str)>) {
        let Some(Pending::Auth(request)) = self.shared.pending.borrow_mut().remove(&id) else {
            return;
        };
        unsafe {
            if let Some((username, password)) = answer {
                if let (Ok(username), Ok(password)) =
                    (CString::new(username), CString::new(password))
                {
                    webkit_authentication_request_set_can_save_credentials(request, 0);
                    let credential = webkit_credential_new(username.as_ptr(), password.as_ptr(), 0);
                    if !credential.is_null() {
                        webkit_authentication_request_authenticate(request, credential);
                        webkit_credential_free(credential);
                    } else {
                        webkit_authentication_request_cancel(request);
                    }
                } else {
                    webkit_authentication_request_cancel(request);
                }
            } else {
                webkit_authentication_request_cancel(request);
            }
            g_object_unref(request);
        }
    }

    pub(crate) fn answer_files(&self, id: u64, files: Vec<PathBuf>) {
        let Some(Pending::Files(request)) = self.shared.pending.borrow_mut().remove(&id) else {
            return;
        };
        let paths = files
            .iter()
            .filter_map(|path| CString::new(path.to_string_lossy().as_bytes()).ok())
            .collect::<Vec<_>>();
        let mut pointers = paths.iter().map(|path| path.as_ptr()).collect::<Vec<_>>();
        pointers.push(ptr::null());
        unsafe {
            if paths.is_empty() {
                webkit_file_chooser_request_cancel(request);
            } else {
                webkit_file_chooser_request_select_files(request, pointers.as_ptr());
            }
            g_object_unref(request);
        }
    }
}

impl Drop for Page {
    fn drop(&mut self) {
        // SAFETY: the signal handlers are destroyed with the GTK objects before their shared callback reference.
        unsafe {
            let pending = std::mem::take(&mut *self.shared.pending.borrow_mut());
            for (_, pending) in pending {
                match pending {
                    Pending::Dialog(dialog, _) => webkit_script_dialog_unref(dialog),
                    Pending::Auth(request) => {
                        webkit_authentication_request_cancel(request);
                        g_object_unref(request);
                    }
                    Pending::Files(request) => {
                        webkit_file_chooser_request_cancel(request);
                        g_object_unref(request);
                    }
                }
            }
            gtk_widget_destroy(self.host);
            g_object_unref(self.host);
            g_object_unref(self.context);
            drop(Rc::from_raw(self.signal_ref));
        }
    }
}

#[link(name = "gtk-3")]
unsafe extern "C" {
    fn gtk_widget_destroy(widget: *mut GtkWidget);
}
