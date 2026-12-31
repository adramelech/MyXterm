//! Windows: a page of Microsoft's WebView2 runtime in a visual of the window (`gpui_windows::CompositedView`).
//!
//! - One private profile in one browser folder per page ([`crate::folder`]): nothing the engine remembers, a
//!   certificate's answer least of all, reaches another page, and the folder goes when the engine has ended.
//!   [`Page::connect`] is the only place that makes a page.
//! - Every callback runs in [`guard`]; whatever waits for the user is owned by a type whose drop says "no".
//! - The engine starts when the page is attached to a window; an address given before waits for it.
//! - An interface this file needs and the runtime doesn't have means "too old", never a page without that protection.

use crate::folder::Folder;
use crate::policy::{self, Nav, NavState, Origin, Target, Trust};
use crate::rules::{self, Judged};
use crate::{
    Config, Denied, DialogAnswer, DialogKind, Event, LoadError, PageState, Probe, Unsupported,
};
use futures_channel::mpsc;
use gpui_windows::{CompositedView, Host};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::OsString;
use std::mem::ManuallyDrop;
use std::path::PathBuf;
use std::ptr::NonNull;
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Once, OnceLock};
use webview2_com::{Microsoft::Web::WebView2::Win32::*, *};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::DirectComposition::IDCompositionVisual;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, Error, Interface, PCWSTR, PWSTR, Result};

/// See `mac.rs`.
const NOTES_PER_PAGE: u32 = 16;
/// Every item of the PDF viewer's bar: its Save opens a dialog of the engine's own, its Print another.
const ALL_PDF_ITEMS: COREWEBVIEW2_PDF_TOOLBAR_ITEMS = COREWEBVIEW2_PDF_TOOLBAR_ITEMS(0x7fff);

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn next_id() -> u64 {
    NEXT_ID.fetch_add(1, Ordering::Relaxed)
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn text(f: impl FnOnce(*mut PWSTR) -> Result<()>) -> String {
    let mut p = PWSTR::null();
    match f(&mut p) {
        Ok(()) => take_pwstr(p),
        Err(_) => String::new(),
    }
}

fn yes(f: impl FnOnce(*mut BOOL) -> Result<()>) -> bool {
    let mut b = BOOL::default();
    f(&mut b).is_ok() && b.as_bool()
}

/// What the engine's callbacks run in: a panic marks the page as crashed and never reaches Microsoft's code.
fn guard(me: &Weak<Shared>, f: impl FnOnce(&Rc<Shared>) -> Result<()>) -> Result<()> {
    let Some(me) = me.upgrade() else {
        return Ok(());
    };
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(&me))) {
        Ok(r) => r,
        Err(_) => {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| me.crashed()));
            Err(E_FAIL.into())
        }
    }
}

// ------------------------------------------------------------------------------------------- the environment

/// What was taken out of this program's environment before the engine's first start: programs that MyXterm starts,
/// local shells above all, get it back.
pub(crate) fn taken() -> &'static [(OsString, OsString)] {
    TAKEN.get().map_or(&[], Vec::as_slice)
}

static TAKEN: OnceLock<Vec<(OsString, OsString)>> = OnceLock::new();

/// Nobody's environment decides how the engine starts.
fn clear_environment() {
    TAKEN.get_or_init(|| {
        let all: Vec<_> = std::env::vars_os()
            .filter(|(n, _)| rules::steers_the_engine(&n.to_string_lossy()))
            .collect();
        for (name, _) in &all {
            // SAFETY: Windows guards a process's environment with a lock of its own.
            unsafe { std::env::remove_var(name) };
        }
        all
    });
}

/// Whether the runtime is on this computer, asked without starting it.
pub(crate) fn runtime() -> std::result::Result<String, Unsupported> {
    clear_environment();
    let version = {
        let mut v = PWSTR::null();
        // SAFETY: `v` is ours; the string it gets is freed by `take_pwstr`.
        unsafe { GetAvailableCoreWebView2BrowserVersionString(PCWSTR::null(), &mut v) }
            .map(|()| take_pwstr(v))
    };
    match version {
        Ok(v) if !v.is_empty() => Ok(v),
        Ok(_) => Err(Unsupported::NoRuntime),
        Err(e) => Err(why_not(&e)),
    }
}

fn why_not(e: &Error) -> Unsupported {
    let c = e.code();
    if c == ERROR_FILE_NOT_FOUND.to_hresult() || c == ERROR_PRODUCT_UNINSTALLED.to_hresult() {
        Unsupported::NoRuntime
    } else if c == E_NOINTERFACE {
        Unsupported::TooOld
    } else if c == ERROR_ACCESS_DISABLED_BY_POLICY.to_hresult() {
        Unsupported::SwitchedOff
    } else {
        Unsupported::Failed(e.to_string())
    }
}

thread_local! {
    /// Engines whose page is gone, until their process has ended: without the object there would be no word of it.
    /// Never released when the thread ends: for the main thread that is while the process ends, its other threads
    /// already gone, and an engine that waits for one of them would keep MyXterm from ending. Windows frees them then.
    static LEAVING: RefCell<HashMap<u64, ManuallyDrop<ICoreWebView2Environment>>> = RefCell::default();
}

/// Clears what earlier runs left, once and beside everything else.
fn sweep_once(folders: &std::path::Path) {
    static ONCE: Once = Once::new();
    let folders = folders.to_owned();
    ONCE.call_once(|| {
        let _ = std::thread::Builder::new()
            .name("web-sweep".into())
            .spawn(move || crate::folder::sweep(&folders));
    });
}

fn same_path(a: &str, b: &str) -> bool {
    let plain = |p: &str| {
        p.trim_start_matches(r"\\?\")
            .trim_end_matches('\\')
            .to_lowercase()
    };
    plain(a) == plain(b)
}

// -------------------------------------------------------------------------------------- what waits for an answer

struct Dialog {
    args: ICoreWebView2ScriptDialogOpeningEventArgs,
    deferral: ICoreWebView2Deferral,
}

impl Dialog {
    /// OK; anything else is the drop's.
    fn ok(self, typed: Option<&str>) -> Result<()> {
        // SAFETY: on the page's thread, the arguments are alive as long as the deferral isn't completed.
        unsafe {
            if let Some(t) = typed {
                let t = wide(t);
                self.args.SetResultText(PCWSTR(t.as_ptr()))?;
            }
            self.args.Accept()
        }
    }
}

impl Drop for Dialog {
    fn drop(&mut self) {
        // SAFETY: completed once, here. Without `Accept` this is "cancel".
        let _ = unsafe { self.deferral.Complete() };
    }
}

struct SignIn {
    args: ICoreWebView2BasicAuthenticationRequestedEventArgs,
    deferral: ICoreWebView2Deferral,
    answered: bool,
}

impl SignIn {
    fn with(mut self, user: &str, password: &str) -> Result<()> {
        let (user, mut password) = (wide(user), wide(password));
        // SAFETY: as above; the strings live until the engine has copied them.
        let done = unsafe {
            self.args.Response().and_then(|r| {
                r.SetUserName(PCWSTR(user.as_ptr()))?;
                r.SetPassword(PCWSTR(password.as_ptr()))
            })
        };
        password.fill(0);
        std::hint::black_box(&password);
        self.answered = done.is_ok();
        done
    }
}

impl Drop for SignIn {
    fn drop(&mut self) {
        // SAFETY: completed once, here.
        unsafe {
            if !self.answered {
                let _ = self.args.SetCancel(true);
            }
            let _ = self.deferral.Complete();
        }
    }
}

enum Pending {
    Dialog(Dialog, bool),
    SignIn(SignIn),
    /// The file field, by the engine's number. Dropped: the field stays as it is.
    Files(i64),
}

// ------------------------------------------------------------------------------------------------ the page

struct Live {
    composition: ICoreWebView2CompositionController,
    controller: ICoreWebView2Controller,
    web: ICoreWebView2,
}

enum Engine {
    /// Not started, or its process has ended.
    Off,
    /// Its number, so that a late answer to an earlier start is told apart.
    Starting(u64),
    On(Live),
    /// The page is gone: nothing starts again.
    Closed,
}

struct Shared {
    window: Cell<Option<HWND>>,
    /// Set by the app: a longer shortcut has begun.
    waits: RefCell<Option<Box<dyn Fn() -> bool>>>,
    host: RefCell<Option<Host>>,
    visual: RefCell<Option<IDCompositionVisual>>,
    bounds: Cell<RECT>,
    scale: Cell<f32>,
    shown: Cell<bool>,
    engine: RefCell<Engine>,
    environment: RefCell<Option<(u64, ICoreWebView2Environment)>>,
    folders: PathBuf,
    behind: [u8; 3],

    nav: RefCell<NavState>,
    pins: crate::PinFn,
    judged: RefCell<Judged>,
    tx: RefCell<mpsc::Sender<Event>>,
    pending: RefCell<HashMap<u64, Pending>>,
    core: RefCell<PageState>,
    /// The address we asked for and the engine hasn't begun yet.
    ours: RefCell<Option<String>>,
    /// The top-level address on its way.
    loading: RefCell<Option<(String, bool)>>,
    /// The navigation the page is in; others' ends say nothing about it.
    navigation: Cell<u64>,
    /// Its certificate has been told of: no second card for its end.
    told: Cell<bool>,
    /// Signed in to by hand during this navigation.
    signed_in: RefCell<Option<(String, u16)>>,
    woken: Cell<bool>,
    notes_left: Cell<u32>,
    mute_dialogs: Cell<bool>,
}

impl Shared {
    fn emit(&self, ev: Event) -> bool {
        self.tx.borrow_mut().try_send(ev).is_ok()
    }

    fn wake(&self) {
        if !self.woken.get() && self.emit(Event::Changed) {
            self.woken.set(true);
        }
    }

    fn failed(&self, code: i64) {
        self.emit(Event::Failed(LoadError {
            domain: rules::WINDOWS.into(),
            code,
            text: String::new(),
        }));
    }

    fn note(&self, ev: Event) {
        let left = self.notes_left.get();
        if left > 0 {
            self.notes_left.set(left - 1);
            self.emit(ev);
        }
    }

    fn crashed(&self) {
        {
            let mut c = self.core.borrow_mut();
            c.crashed = true;
            c.loading = false;
        }
        self.wake();
    }

    fn ask(&self, pending: Pending, ev: impl FnOnce(u64) -> Event) {
        let id = next_id();
        self.pending.borrow_mut().insert(id, pending);
        if !self.emit(ev(id)) {
            // Out of the map first: the answer may call back into us.
            let p = self.pending.borrow_mut().remove(&id);
            drop(p);
        }
    }

    fn take(&self, id: u64) -> Option<Pending> {
        self.pending.borrow_mut().remove(&id)
    }

    fn cancel_all(&self) {
        let all = std::mem::take(&mut *self.pending.borrow_mut());
        drop(all);
    }

    fn top_origin(&self) -> Option<Origin> {
        match self.loading.borrow().as_ref() {
            Some((u, _)) => Origin::of(u),
            None => self.core.borrow().committed.as_deref().and_then(Origin::of),
        }
    }

    fn is_top(&self, o: &Origin) -> bool {
        let top = self.top_origin().map(|t| (t.host, t.port));
        policy::same_place(top.as_ref(), &o.host, o.port)
    }

    fn web(&self) -> Option<ICoreWebView2> {
        match &*self.engine.borrow() {
            Engine::On(l) => Some(l.web.clone()),
            _ => None,
        }
    }

    fn controller(&self) -> Option<ICoreWebView2Controller> {
        match &*self.engine.borrow() {
            Engine::On(l) => Some(l.controller.clone()),
            _ => None,
        }
    }

    fn composition(&self) -> Option<ICoreWebView2CompositionController> {
        match &*self.engine.borrow() {
            Engine::On(l) => Some(l.composition.clone()),
            _ => None,
        }
    }

    // -------------------------------------------------------------------------------- starting and ending

    /// The tab says why there is no page.
    fn no_engine(&self, why: Unsupported) {
        *self.engine.borrow_mut() = Engine::Off;
        self.core.borrow_mut().loading = false;
        self.emit(Event::NoEngine(why));
    }

    fn start(self: &Rc<Self>) {
        if !matches!(*self.engine.borrow(), Engine::Off) || self.window.get().is_none() {
            return;
        }
        let number = next_id();
        *self.engine.borrow_mut() = Engine::Starting(number);
        if let Err(e) = self.make_environment(number) {
            self.no_engine(why_not(&e));
        }
    }

    fn make_environment(self: &Rc<Self>, number: u64) -> Result<()> {
        clear_environment();
        sweep_once(&self.folders);
        let folder = Folder::new(&self.folders)?;
        let path = wide(&folder.path().to_string_lossy());
        // No arguments of ours. What keeps the Windows account from servers is the private profile
        // (`tests/windows_rules.rs`): `--auth-schemes` changed nothing in the spike.
        let options = CoreWebView2EnvironmentOptions::default();
        // SAFETY: plain setters of an object of ours that nobody else has yet.
        unsafe {
            options.set_exclusive_user_data_folder_access(true);
            options.set_is_custom_crash_reporting_enabled(true);
            options.set_allow_single_sign_on_using_os_primary_account(false);
            options.set_are_browser_extensions_enabled(false);
        }
        let options: ICoreWebView2EnvironmentOptions = options.into();
        let me = Rc::downgrade(self);
        let mut folder = Some(folder);
        let done =
            CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |r, env| {
                guard(&me, |me| {
                    if !matches!(*me.engine.borrow(), Engine::Starting(n) if n == number) {
                        return Ok(());
                    }
                    let made = r.and_then(|()| env.ok_or_else(|| E_FAIL.into()));
                    let made = made.and_then(|env| {
                        let folder = folder.take().ok_or_else(|| Error::from(E_FAIL))?;
                        me.connect(number, env, folder)
                    });
                    if let Err(e) = made {
                        me.no_engine(why_not(&e));
                    }
                    Ok(())
                })
            }));
        // SAFETY: the strings and the options live through the call; the handler is counted by the engine.
        unsafe {
            CreateCoreWebView2EnvironmentWithOptions(
                PCWSTR::null(),
                PCWSTR(path.as_ptr()),
                &options,
                &done,
            )
        }
    }

    /// The one place that makes a page: always in a private profile, always in the folder of this page alone.
    fn connect(
        self: &Rc<Self>,
        number: u64,
        env: ICoreWebView2Environment,
        folder: Folder,
    ) -> Result<()> {
        let window = self.window.get().ok_or_else(|| Error::from(E_FAIL))?;
        // A policy can send every page's data elsewhere, and there it wouldn't end with the page.
        // SAFETY: calls on a live object of this thread, here and below.
        if let Err(why) = crate::win_trust::check_loaded() {
            self.no_engine(why);
            return Ok(());
        }
        let used = text(|p| unsafe { env.cast::<ICoreWebView2Environment7>()?.UserDataFolder(p) });
        if !same_path(&used, &folder.path().to_string_lossy()) {
            self.no_engine(Unsupported::Policy("UserDataFolder".into()));
            return Ok(());
        }
        let options = unsafe {
            let o = env
                .cast::<ICoreWebView2Environment10>()?
                .CreateCoreWebView2ControllerOptions()?;
            let name = wide("page");
            o.SetProfileName(PCWSTR(name.as_ptr()))?;
            o.SetIsInPrivateModeEnabled(true)?;
            if !yes(|b| o.IsInPrivateModeEnabled(b)) {
                return Err(E_NOINTERFACE.into());
            }
            o
        };
        let env10: ICoreWebView2Environment10 = env.cast()?;
        ends_with_its_engine(number, &env, folder)?;
        *self.environment.borrow_mut() = Some((number, env));
        let me = Rc::downgrade(self);
        let done = CreateCoreWebView2CompositionControllerCompletedHandler::create(Box::new(
            move |r, c| {
                let gone = me.upgrade().is_none_or(
                    |me| !matches!(*me.engine.borrow(), Engine::Starting(n) if n == number),
                );
                if gone {
                    // The page was closed while its engine started.
                    if let Some(c) = c.and_then(|c| c.cast::<ICoreWebView2Controller>().ok()) {
                        let _ = unsafe { c.Close() };
                    }
                    return Ok(());
                }
                guard(&me, |me| {
                    let made = r
                        .and_then(|()| c.ok_or_else(|| E_FAIL.into()))
                        .and_then(|c| me.connected(c));
                    if let Err(e) = made {
                        me.no_engine(why_not(&e));
                    }
                    Ok(())
                })
            },
        ));
        unsafe { env10.CreateCoreWebView2CompositionControllerWithOptions(window, &options, &done) }
    }

    fn connected(self: &Rc<Self>, c: ICoreWebView2CompositionController) -> Result<()> {
        let controller: ICoreWebView2Controller = c.cast()?;
        // SAFETY: calls on live objects of this thread; every colour, rectangle and flag is passed by value.
        let web = unsafe {
            let web = controller.CoreWebView2()?;
            controller
                .cast::<ICoreWebView2Controller2>()?
                .SetDefaultBackgroundColor(colour(self.behind))?;
            controller.SetIsVisible(self.shown.get())?;
            let c3: ICoreWebView2Controller3 = controller.cast()?;
            c3.SetBoundsMode(COREWEBVIEW2_BOUNDS_MODE_USE_RAW_PIXELS)?;
            c3.SetShouldDetectMonitorScaleChanges(false)?;
            c3.SetRasterizationScale(self.scale.get().into())?;
            controller
                .cast::<ICoreWebView2Controller4>()?
                .SetAllowExternalDrop(false)?;
            controller.SetBounds(self.bounds.get())?;
            settings(&web.Settings()?)?;
            web
        };
        self.listen(&c, &controller, &web)?;
        self.listen_to_requests(&web)?;
        self.ask_us_for_files(&web)?;
        // Only a page that has every rule gets a place to draw.
        // SAFETY: as above.
        unsafe {
            if let Some(v) = self.visual.borrow().as_ref() {
                c.SetRootVisualTarget(v)?;
            }
        }
        *self.engine.borrow_mut() = Engine::On(Live {
            composition: c,
            controller,
            web,
        });
        let host = self.host.borrow().clone();
        if let Some(h) = host {
            h.connected();
        }
        self.go_on();
        Ok(())
    }

    /// Loads the address that waits.
    fn go_on(&self) {
        let (Some(web), Some(url)) = (self.web(), self.ours.borrow().clone()) else {
            return;
        };
        let u = wide(&url);
        // SAFETY: the string lives through the call.
        if let Err(e) = unsafe { web.Navigate(PCWSTR(u.as_ptr())) } {
            *self.ours.borrow_mut() = None;
            self.core.borrow_mut().loading = false;
            self.emit(Event::Failed(LoadError {
                domain: "Windows".into(),
                code: e.code().0.into(),
                text: e.message(),
            }));
            self.wake();
        }
    }

    fn load(self: &Rc<Self>, url: &str) {
        self.nav.borrow_mut().once = Some(url.to_string());
        *self.ours.borrow_mut() = Some(url.to_string());
        match *self.engine.borrow() {
            Engine::On(_) => {}
            Engine::Starting(_) | Engine::Closed => return,
            Engine::Off => {
                self.core.borrow_mut().crashed = false;
            }
        }
        self.start();
        self.go_on();
    }

    /// Ends the engine; the folder goes when its process has.
    fn let_go(&self, then: Engine) {
        self.cancel_all();
        let was = std::mem::replace(&mut *self.engine.borrow_mut(), then);
        if let Engine::On(l) = was {
            // SAFETY: a live controller of this thread, closed once.
            let _ = unsafe { l.controller.Close() };
        }
        self.judged.borrow_mut().forget();
        if let Some((n, env)) = self.environment.borrow_mut().take() {
            LEAVING.with(|l| l.borrow_mut().insert(n, ManuallyDrop::new(env)));
        }
    }

    // ------------------------------------------------------------------------------------------- listening

    fn listen(
        self: &Rc<Self>,
        c: &ICoreWebView2CompositionController,
        controller: &ICoreWebView2Controller,
        web: &ICoreWebView2,
    ) -> Result<()> {
        let mut token = 0;
        let weak = || Rc::downgrade(self);
        // SAFETY: handlers are counted by the engine; their arguments are alive during the call.
        unsafe {
            let me = weak();
            controller.add_GotFocus(
                &FocusChangedEventHandler::create(Box::new(move |_, _| {
                    guard(&me, |me| {
                        let host = me.host.borrow().clone();
                        if let Some(h) = host {
                            h.got_keyboard();
                        }
                        Ok(())
                    })
                })),
                &mut token,
            )?;
            let me = weak();
            controller.add_AcceleratorKeyPressed(
                &AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
                    guard(&me, |me| {
                        let Some(args) = args else { return Ok(()) };
                        let mut kind = COREWEBVIEW2_KEY_EVENT_KIND::default();
                        let (mut vk, mut lparam) = (0, 0);
                        args.KeyEventKind(&mut kind)?;
                        args.VirtualKey(&mut vk)?;
                        args.KeyEventLParam(&mut lparam)?;
                        let down = kind == COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN
                            || kind == COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN;
                        let host = me.host.borrow().clone();
                        if down && host.is_some_and(|h| h.key_before(vk, lparam as isize)) {
                            args.SetHandled(true)?;
                        }
                        Ok(())
                    })
                })),
                &mut token,
            )?;
            let me = weak();
            c.add_CursorChanged(
                &CursorChangedEventHandler::create(Box::new(move |_, _| {
                    guard(&me, |me| {
                        let host = me.host.borrow().clone();
                        if let Some(h) = host {
                            h.cursor_changed();
                        }
                        Ok(())
                    })
                })),
                &mut token,
            )?;
            // Nothing is dragged out of a page.
            c.cast::<ICoreWebView2CompositionController5>()?
                .add_DragStarting(
                    &DragStartingEventHandler::create(Box::new(|_, args| match args {
                        Some(a) => a.SetHandled(true),
                        None => Ok(()),
                    })),
                    &mut token,
                )?;
            let me = weak();
            web.add_NavigationStarting(
                &NavigationStartingEventHandler::create(Box::new(move |_, args| {
                    let Some(args) = args else { return Ok(()) };
                    let r = guard(&me, |me| me.starting(&args));
                    if r.is_err() {
                        args.SetCancel(true)?;
                    }
                    r
                })),
                &mut token,
            )?;
            let me = weak();
            web.add_FrameNavigationStarting(
                &NavigationStartingEventHandler::create(Box::new(move |_, args| {
                    guard(&me, |me| {
                        let Some(args) = args else { return Ok(()) };
                        let url = text(|p| args.Uri(p));
                        let go = policy::decide(&mut me.nav.borrow_mut(), &url, Target::Frame);
                        if go != Nav::Allow {
                            args.SetCancel(true)?;
                        }
                        Ok(())
                    })
                })),
                &mut token,
            )?;
            let me = weak();
            web.add_ContentLoading(
                &ContentLoadingEventHandler::create(Box::new(move |web, args| {
                    guard(&me, |me| {
                        let (Some(web), Some(args)) = (web, args) else {
                            return Ok(());
                        };
                        let mut id = 0;
                        args.NavigationId(&mut id)?;
                        if yes(|b| args.IsErrorPage(b)) {
                            me.nothing_shown(id);
                        } else {
                            me.committed(
                                id,
                                text(|p| web.Source(p)),
                                text(|p| web.DocumentTitle(p)),
                            );
                        }
                        Ok(())
                    })
                })),
                &mut token,
            )?;
            let me = weak();
            web.add_SourceChanged(
                &SourceChangedEventHandler::create(Box::new(move |web, args| {
                    guard(&me, |me| {
                        let (Some(web), Some(args)) = (web, args) else {
                            return Ok(());
                        };
                        // A new document is told of by ContentLoading; here a page has only changed its own address.
                        if !yes(|b| args.IsNewDocument(b)) {
                            let mut c = me.core.borrow_mut();
                            if c.committed.is_some() {
                                c.committed = Some(text(|p| web.Source(p)));
                                drop(c);
                                me.wake();
                            }
                        }
                        Ok(())
                    })
                })),
                &mut token,
            )?;
            // A page without a background of its own expects white.
            let c2: ICoreWebView2Controller2 = controller.cast()?;
            web.cast::<ICoreWebView2_2>()?.add_DOMContentLoaded(
                &DOMContentLoadedEventHandler::create(Box::new(move |_, _| {
                    c2.SetDefaultBackgroundColor(colour([255; 3]))
                })),
                &mut token,
            )?;
            let me = weak();
            web.add_NavigationCompleted(
                &NavigationCompletedEventHandler::create(Box::new(move |_, args| {
                    guard(&me, |me| args.map_or(Ok(()), |a| me.completed(&a)))
                })),
                &mut token,
            )?;
            let me = weak();
            web.add_DocumentTitleChanged(
                &DocumentTitleChangedEventHandler::create(Box::new(move |web, _| {
                    guard(&me, |me| {
                        if let Some(web) = web {
                            me.core.borrow_mut().title = text(|p| web.DocumentTitle(p));
                            me.wake();
                        }
                        Ok(())
                    })
                })),
                &mut token,
            )?;
            let me = weak();
            web.add_HistoryChanged(
                &HistoryChangedEventHandler::create(Box::new(move |_, _| {
                    guard(&me, |me| {
                        me.wake();
                        Ok(())
                    })
                })),
                &mut token,
            )?;
            let me = weak();
            web.add_ProcessFailed(
                &ProcessFailedEventHandler::create(Box::new(move |_, args| {
                    guard(&me, |me| {
                        let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
                        if let Some(a) = args {
                            a.ProcessFailedKind(&mut kind)?;
                        }
                        match kind {
                            COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED => {
                                // Everything of it is dead; the next press starts another.
                                me.let_go(Engine::Off);
                                me.crashed();
                            }
                            COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED => {
                                me.cancel_all();
                                me.crashed();
                            }
                            // The engine starts the others again by itself.
                            _ => {}
                        }
                        Ok(())
                    })
                })),
                &mut token,
            )?;
        }
        Ok(())
    }

    /// What a page asks for: almost all of it is refused, here and not by the engine's defaults.
    fn listen_to_requests(self: &Rc<Self>, web: &ICoreWebView2) -> Result<()> {
        let mut token = 0;
        let weak = || Rc::downgrade(self);
        // SAFETY: as in `listen`.
        unsafe {
            let me = weak();
            web.add_NewWindowRequested(
                &NewWindowRequestedEventHandler::create(Box::new(move |_, args| {
                    let Some(args) = args else { return Ok(()) };
                    // Before anything else: the engine's default is a window of its own.
                    args.SetHandled(true)?;
                    guard(&me, |me| {
                        let url = text(|p| args.Uri(p));
                        let user = yes(|b| args.IsUserInitiated(b));
                        let to = Target::NewWindow { user };
                        let stop = policy::decide(&mut me.nav.borrow_mut(), &url, to);
                        if let Nav::Cancel(stop) = stop {
                            me.note(Event::Stopped(stop));
                        }
                        Ok(())
                    })
                })),
                &mut token,
            )?;
            let me = weak();
            web.cast::<ICoreWebView2_18>()?
                .add_LaunchingExternalUriScheme(
                    &LaunchingExternalUriSchemeEventHandler::create(Box::new(move |_, args| {
                        let Some(args) = args else { return Ok(()) };
                        // MyXterm may be the system's program for ssh: itself: such a link starts nothing.
                        args.SetCancel(true)?;
                        guard(&me, |me| {
                            let url = text(|p| args.Uri(p));
                            let stop = policy::decide(&mut me.nav.borrow_mut(), &url, Target::Main);
                            if let Nav::Cancel(stop @ policy::Stop::Scheme(_)) = stop {
                                me.note(Event::Stopped(stop));
                            }
                            Ok(())
                        })
                    })),
                    &mut token,
                )?;
            let me = weak();
            web.cast::<ICoreWebView2_4>()?.add_DownloadStarting(
                &DownloadStartingEventHandler::create(Box::new(move |_, args| {
                    let Some(args) = args else { return Ok(()) };
                    args.SetCancel(true)?;
                    args.SetHandled(true)?;
                    guard(&me, |me| {
                        let name = rules::file_name(&text(|p| args.ResultFilePath(p)));
                        me.note(Event::Download { name });
                        Ok(())
                    })
                })),
                &mut token,
            )?;
            web.cast::<ICoreWebView2_25>()?.add_SaveAsUIShowing(
                &SaveAsUIShowingEventHandler::create(Box::new(|_, args| match args {
                    Some(a) => {
                        a.SetSuppressDefaultDialog(true)?;
                        a.SetCancel(true)
                    }
                    None => Ok(()),
                })),
                &mut token,
            )?;
            let me = weak();
            web.add_PermissionRequested(
                &PermissionRequestedEventHandler::create(Box::new(move |_, args| {
                    let Some(args) = args else { return Ok(()) };
                    // Every kind, those of later versions included.
                    args.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY)?;
                    args.cast::<ICoreWebView2PermissionRequestedEventArgs2>()?
                        .SetHandled(true)?;
                    args.cast::<ICoreWebView2PermissionRequestedEventArgs3>()?
                        .SetSavesInProfile(false)?;
                    guard(&me, |me| {
                        let mut kind = COREWEBVIEW2_PERMISSION_KIND::default();
                        args.PermissionKind(&mut kind)?;
                        let what = match kind {
                            COREWEBVIEW2_PERMISSION_KIND_CAMERA => Denied::Camera,
                            COREWEBVIEW2_PERMISSION_KIND_MICROPHONE => Denied::Microphone,
                            _ => return Ok(()),
                        };
                        me.note(Event::Denied(what));
                        Ok(())
                    })
                })),
                &mut token,
            )?;
            // A page never records the screen, where the other tabs are.
            web.cast::<ICoreWebView2_27>()?.add_ScreenCaptureStarting(
                &ScreenCaptureStartingEventHandler::create(Box::new(|_, args| match args {
                    Some(a) => {
                        a.SetCancel(true)?;
                        a.SetHandled(true)
                    }
                    None => Ok(()),
                })),
                &mut token,
            )?;
            web.cast::<ICoreWebView2_24>()?.add_NotificationReceived(
                &NotificationReceivedEventHandler::create(Box::new(|_, args| match args {
                    Some(a) => a.SetHandled(true),
                    None => Ok(()),
                })),
                &mut token,
            )?;
            let me = weak();
            web.cast::<ICoreWebView2_5>()?
                .add_ClientCertificateRequested(
                    &ClientCertificateRequestedEventHandler::create(Box::new(move |_, args| {
                        let Some(args) = args else { return Ok(()) };
                        // Handled without a choice: the server goes on without a certificate, and nothing is asked.
                        args.SetHandled(true)?;
                        guard(&me, |me| {
                            me.note(Event::Denied(Denied::ClientCertificate));
                            Ok(())
                        })
                    })),
                    &mut token,
                )?;
            web.cast::<ICoreWebView2_11>()?.add_ContextMenuRequested(
                &ContextMenuRequestedEventHandler::create(Box::new(|_, args| {
                    let Some(args) = args else { return Ok(()) };
                    let r = trim_menu(&args.MenuItems()?);
                    if r.is_err() {
                        // No menu rather than the engine's whole one.
                        args.SetHandled(true)?;
                    }
                    r
                })),
                &mut token,
            )?;
            let me = weak();
            web.add_ScriptDialogOpening(
                &ScriptDialogOpeningEventHandler::create(Box::new(move |_, args| {
                    guard(&me, |me| args.map_or(Ok(()), |a| me.dialog(a)))
                })),
                &mut token,
            )?;
            let me = weak();
            web.cast::<ICoreWebView2_10>()?
                .add_BasicAuthenticationRequested(
                    &BasicAuthenticationRequestedEventHandler::create(Box::new(move |_, args| {
                        let Some(args) = args else { return Ok(()) };
                        let r = guard(&me, |me| me.sign_in(&args));
                        if r.is_err() {
                            args.SetCancel(true)?;
                        }
                        r
                    })),
                    &mut token,
                )?;
            let me = weak();
            web.cast::<ICoreWebView2_14>()?
                .add_ServerCertificateErrorDetected(
                    &ServerCertificateErrorDetectedEventHandler::create(Box::new(
                        move |_, args| {
                            let Some(args) = args else { return Ok(()) };
                            // Refused until the pin says otherwise.
                            args.SetAction(COREWEBVIEW2_SERVER_CERTIFICATE_ERROR_ACTION_CANCEL)?;
                            guard(&me, |me| me.certificate(&args))
                        },
                    )),
                    &mut token,
                )?;
        }
        Ok(())
    }

    // ---------------------------------------------------------------------------------------- navigations

    fn starting(self: &Rc<Self>, args: &ICoreWebView2NavigationStartingEventArgs) -> Result<()> {
        // SAFETY: as in `listen`.
        let (url, id, body) = unsafe {
            let mut id = 0;
            args.NavigationId(&mut id)?;
            let kind = wide("Content-Type");
            let body = args
                .RequestHeaders()
                .is_ok_and(|h| yes(|b| h.Contains(PCWSTR(kind.as_ptr()), b)));
            (text(|p| args.Uri(p)), id, body)
        };
        // The engine writes an address its own way ("https://fw" becomes "https://fw/"): ours is known by its place.
        let ours = self.ours.borrow_mut().take();
        if let Some(asked) = ours {
            if Origin::of(&asked) == Origin::of(&url) {
                self.nav.borrow_mut().once = Some(url.clone());
            } else {
                *self.ours.borrow_mut() = Some(asked);
            }
        }
        let decision = policy::decide(&mut self.nav.borrow_mut(), &url, Target::Main);
        if let Nav::Cancel(stop) = decision {
            // SAFETY: as above.
            unsafe { args.SetCancel(true)? };
            self.note(Event::Stopped(stop));
            return Ok(());
        }
        let to = Origin::of(&url);
        if to.is_some_and(|to| self.judged.borrow().must_forget(&to)) {
            // SAFETY: as above.
            unsafe { args.SetCancel(true)? };
            if body {
                // What the form carries can't be sent a second time.
                self.failed(rules::FORM_TO_ANOTHER_PORT);
                return Ok(());
            }
            return self.forget_certificates(url);
        }
        self.navigation.set(id);
        self.told.set(false);
        *self.loading.borrow_mut() = Some((url, body));
        {
            let mut c = self.core.borrow_mut();
            c.loading = true;
            c.crashed = false;
        }
        self.wake();
        Ok(())
    }

    /// The engine forgets which certificates it was told to allow, then the page goes to `url` and is asked again.
    fn forget_certificates(self: &Rc<Self>, url: String) -> Result<()> {
        let web = self.web().ok_or_else(|| Error::from(E_FAIL))?;
        let me = Rc::downgrade(self);
        let done = ClearServerCertificateErrorActionsCompletedHandler::create(Box::new(move |r| {
            guard(&me, |me| {
                r?;
                me.judged.borrow_mut().forget();
                me.nav.borrow_mut().once = Some(url.clone());
                *me.ours.borrow_mut() = Some(url.clone());
                me.go_on();
                Ok(())
            })
        }));
        // SAFETY: a live page of this thread.
        unsafe {
            web.cast::<ICoreWebView2_14>()?
                .ClearServerCertificateErrorActions(&done)
        }
    }

    fn committed(&self, id: u64, url: String, title: String) {
        let origin = Origin::of(&url);
        let posted = matches!(&*self.loading.borrow(), Some((u, true)) if *u == url);
        if id == self.navigation.get() {
            *self.loading.borrow_mut() = None;
        }
        self.nav.borrow_mut().commit(origin.clone());
        {
            let mut c = self.core.borrow_mut();
            c.trust = origin.and_then(|o| self.judged.borrow().how(&o));
            c.committed = Some(url);
            c.posted = posted;
            c.title = title;
            c.crashed = false;
            c.commits += 1;
        }
        self.notes_left.set(NOTES_PER_PAGE);
        self.mute_dialogs.set(false);
        self.wake();
    }

    /// The engine shows an empty page instead of one that failed: it is nobody's.
    fn nothing_shown(&self, id: u64) {
        if id != self.navigation.get() {
            return;
        }
        self.nav.borrow_mut().commit(None);
        let mut c = self.core.borrow_mut();
        c.committed = None;
        c.trust = None;
        c.title.clear();
        drop(c);
        self.wake();
    }

    fn completed(&self, args: &ICoreWebView2NavigationCompletedEventArgs) -> Result<()> {
        let (mut id, mut why, mut http) = (0, COREWEBVIEW2_WEB_ERROR_STATUS::default(), 0);
        // SAFETY: as in `listen`.
        let ok = unsafe {
            args.NavigationId(&mut id)?;
            args.WebErrorStatus(&mut why)?;
            args.cast::<ICoreWebView2NavigationCompletedEventArgs2>()?
                .HttpStatusCode(&mut http)?;
            yes(|b| args.IsSuccess(b))
        };
        if id != self.navigation.get() {
            return Ok(());
        }
        *self.loading.borrow_mut() = None;
        *self.signed_in.borrow_mut() = None;
        self.core.borrow_mut().loading = false;
        // A server's own "404" is a page like any other.
        let shown = ok || http >= 400;
        if !shown && why != COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED {
            self.nothing_shown(id);
            if !self.told.get() {
                self.failed(why.0.into());
            }
        }
        self.wake();
        Ok(())
    }

    // ------------------------------------------------------------------------------------------- questions

    fn certificate(
        &self,
        args: &ICoreWebView2ServerCertificateErrorDetectedEventArgs,
    ) -> Result<()> {
        // SAFETY: as in `listen`.
        let (url, status, pem) = unsafe {
            let mut status = COREWEBVIEW2_WEB_ERROR_STATUS::default();
            args.ErrorStatus(&mut status)?;
            let c = args.ServerCertificate()?;
            (
                text(|p| args.RequestUri(p)),
                status,
                text(|p| c.ToPemEncoding(p)),
            )
        };
        let Some(at) = rules::asked_for(&url) else {
            return Ok(());
        };
        let top = self.is_top(&at);
        let refuse = |code: i64| {
            if top {
                self.told.set(true);
                self.failed(code);
            } else {
                self.note(Event::SubresourceCertificate {
                    host: at.host.clone(),
                });
            }
            Ok(())
        };
        // Taken back by who gave it out: no card can allow it.
        if status == COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_REVOKED {
            return refuse(status.0.into());
        }
        let Some(der) = rules::der(&pem) else {
            return refuse(rules::UNREADABLE);
        };
        // Pins are for the hosts of this page alone.
        let ours = self.nav.borrow().allowed.contains(&at.host);
        let trust = if ours {
            policy::trust((self.pins)(&at.host, at.port), &policy::sha256(&der))
        } else {
            Trust::FirstUse
        };
        if ours && trust == Trust::Accept {
            self.judged.borrow_mut().allowed(&at.host, at.port);
            // SAFETY: as above.
            return unsafe {
                args.SetAction(COREWEBVIEW2_SERVER_CERTIFICATE_ERROR_ACTION_ALWAYS_ALLOW)
            };
        }
        if !top {
            return refuse(0);
        }
        self.told.set(true);
        let url = self.loading.borrow().as_ref().map(|(u, _)| u.clone());
        self.emit(Event::Certificate {
            host: at.host,
            port: at.port,
            url: url.unwrap_or_default(),
            der,
            trust,
            reason: String::new(),
            why: Some(rules::Why::of(status.0.into())),
        });
        Ok(())
    }

    fn sign_in(&self, args: &ICoreWebView2BasicAuthenticationRequestedEventArgs) -> Result<()> {
        // SAFETY: as in `listen`.
        let (url, challenge) = unsafe { (text(|p| args.Uri(p)), text(|p| args.Challenge(p))) };
        let at = Origin::of(&url);
        let Some(at) = at.filter(|o| policy::sign_in_card(self.is_top(o), false)) else {
            // Another host's, or a proxy's: the engine names both by their address alone.
            unsafe { args.SetCancel(true)? };
            let host = Origin::of(&url).map_or_else(String::new, |o| o.host);
            self.note(Event::SignInRefused { host, proxy: false });
            return Ok(());
        };
        let place = (at.host.clone(), at.port);
        let retry = self.signed_in.borrow().as_ref() == Some(&place);
        *self.signed_in.borrow_mut() = Some(place);
        let wait = SignIn {
            args: args.clone(),
            deferral: unsafe { args.GetDeferral()? },
            answered: false,
        };
        self.ask(Pending::SignIn(wait), |id| Event::Auth {
            id,
            host: at.host,
            port: at.port,
            realm: rules::realm(&challenge),
            https: at.https,
            retry,
        });
        Ok(())
    }

    fn dialog(&self, args: ICoreWebView2ScriptDialogOpeningEventArgs) -> Result<()> {
        let mut kind = COREWEBVIEW2_SCRIPT_DIALOG_KIND::default();
        // SAFETY: as in `listen`.
        unsafe {
            args.Kind(&mut kind)?;
            // "Leave this page?": yes, as on macOS. The user has already pressed something else.
            if kind == COREWEBVIEW2_SCRIPT_DIALOG_KIND_BEFOREUNLOAD {
                return args.Accept();
            }
            if self.mute_dialogs.get() {
                return Ok(());
            }
            let from = Origin::of(&text(|p| args.Uri(p)));
            let message = text(|p| args.Message(p));
            let (kind, prompt) = match kind {
                COREWEBVIEW2_SCRIPT_DIALOG_KIND_CONFIRM => (DialogKind::Confirm, false),
                COREWEBVIEW2_SCRIPT_DIALOG_KIND_PROMPT => {
                    let default = text(|p| args.DefaultText(p));
                    (DialogKind::Prompt { default }, true)
                }
                _ => (DialogKind::Alert, false),
            };
            let deferral = args.GetDeferral()?;
            let wait = Dialog { args, deferral };
            self.ask(Pending::Dialog(wait, prompt), |id| Event::Dialog {
                id,
                kind,
                text: message,
                origin: from.map_or_else(String::new, |o| o.label()),
            });
        }
        Ok(())
    }

    /// File fields ask us and the engine opens no dialog. This is the engine's own debugging interface, called from
    /// inside: it opens no port, and the page sees nothing of it.
    fn ask_us_for_files(self: &Rc<Self>, web: &ICoreWebView2) -> Result<()> {
        let name = wide("Page.fileChooserOpened");
        let me = Rc::downgrade(self);
        let mut token = 0;
        // SAFETY: as in `listen`.
        unsafe {
            web.GetDevToolsProtocolEventReceiver(PCWSTR(name.as_ptr()))?
                .add_DevToolsProtocolEventReceived(
                    &DevToolsProtocolEventReceivedEventHandler::create(Box::new(move |_, args| {
                        guard(&me, |me| {
                            let Some(args) = args else { return Ok(()) };
                            let json = text(|p| args.ParameterObjectAsJson(p));
                            if let Some((field, multiple)) = rules::file_field(&json) {
                                me.ask(Pending::Files(field), |id| Event::Files { id, multiple });
                            }
                            Ok(())
                        })
                    })),
                    &mut token,
                )?;
        }
        protocol(web, "Page.enable", "{}")?;
        protocol(
            web,
            "Page.setInterceptFileChooserDialog",
            r#"{"enabled":true}"#,
        )
    }
}

/// When the engine's process has ended, its folder goes, also when the page is long closed.
fn ends_with_its_engine(number: u64, env: &ICoreWebView2Environment, folder: Folder) -> Result<()> {
    let mut token = 0;
    let mut folder = Some(folder);
    let ended = BrowserProcessExitedEventHandler::create(Box::new(move |_, _| {
        let gone = LEAVING.with(|l| l.borrow_mut().remove(&number));
        drop(gone.map(ManuallyDrop::into_inner));
        if let Some(f) = folder.take() {
            let _ = std::thread::Builder::new()
                .name("web-folder".into())
                .spawn(move || f.remove());
        }
        Ok(())
    }));
    // SAFETY: a live environment of this thread; the handler is counted by it.
    unsafe {
        env.cast::<ICoreWebView2Environment5>()?
            .add_BrowserProcessExited(&ended, &mut token)
    }
}

/// Calls the engine's debugging interface from our side. Only the file fields need it; nothing of a page's goes in.
fn protocol(web: &ICoreWebView2, method: &str, json: &str) -> Result<()> {
    let done = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(|_, _| Ok(())));
    let (m, j) = (wide(method), wide(json));
    // SAFETY: the strings live through the call.
    unsafe { web.CallDevToolsProtocolMethod(PCWSTR(m.as_ptr()), PCWSTR(j.as_ptr()), &done) }
}

fn colour([r, g, b]: [u8; 3]) -> COREWEBVIEW2_COLOR {
    COREWEBVIEW2_COLOR {
        A: 255,
        R: r,
        G: g,
        B: b,
    }
}

/// # Safety
/// `s` belongs to a live page of this thread.
unsafe fn settings(s: &ICoreWebView2Settings) -> Result<()> {
    // SAFETY: as documented. A missing interface ends the start (`?`): no page without one of these.
    unsafe {
        s.SetIsWebMessageEnabled(false)?;
        s.SetAreHostObjectsAllowed(false)?;
        s.SetAreDevToolsEnabled(false)?;
        // Trimmed in `trim_menu`.
        s.SetAreDefaultContextMenusEnabled(true)?;
        s.SetAreDefaultScriptDialogsEnabled(false)?;
        s.SetIsStatusBarEnabled(false)?;
        s.SetIsBuiltInErrorPageEnabled(false)?;
        s.SetIsZoomControlEnabled(false)?;
        s.cast::<ICoreWebView2Settings3>()?
            .SetAreBrowserAcceleratorKeysEnabled(false)?;
        let s4: ICoreWebView2Settings4 = s.cast()?;
        s4.SetIsPasswordAutosaveEnabled(false)?;
        s4.SetIsGeneralAutofillEnabled(false)?;
        s.cast::<ICoreWebView2Settings5>()?
            .SetIsPinchZoomEnabled(false)?;
        s.cast::<ICoreWebView2Settings6>()?
            .SetIsSwipeNavigationEnabled(false)?;
        s.cast::<ICoreWebView2Settings7>()?
            .SetHiddenPdfToolbarItems(ALL_PDF_ITEMS)?;
        s.cast::<ICoreWebView2Settings8>()?
            .SetIsReputationCheckingRequired(false)
    }
}

/// # Safety
/// `items` belongs to a menu the engine is about to show.
unsafe fn trim_menu(items: &ICoreWebView2ContextMenuItemCollection) -> Result<()> {
    // SAFETY: as documented.
    unsafe {
        let mut n = 0;
        items.Count(&mut n)?;
        for i in (0..n).rev() {
            let item = items.GetValueAtIndex(i)?;
            if !rules::menu_keeps(&text(|p| item.Name(p))) {
                items.RemoveValueAtIndex(i)?;
            }
        }
        Ok(())
    }
}

impl CompositedView for Shared {
    fn set_visual(&self, visual: Option<&IDCompositionVisual>) {
        *self.visual.borrow_mut() = visual.cloned();
        let Some(c) = self.composition() else {
            return;
        };
        // SAFETY: a live controller of this thread and a visual of the window's own device.
        let done = unsafe {
            match visual {
                Some(v) => c.SetRootVisualTarget(v),
                None => c.SetRootVisualTarget(None::<&windows::core::IUnknown>),
            }
        };
        if done.is_err() && visual.is_some() {
            self.crashed();
        }
    }

    fn place(&self, bounds: RECT, scale: f32) {
        self.bounds.set(bounds);
        self.scale.set(scale);
        if let Some(c) = self.controller() {
            // SAFETY: a live controller of this thread, here and below.
            unsafe {
                if let Ok(c3) = c.cast::<ICoreWebView2Controller3>() {
                    let _ = c3.SetRasterizationScale(scale.into());
                }
                let _ = c.SetBounds(bounds);
            }
        }
    }

    /// A hidden page draws nothing and gives memory back. It isn't suspended: it may be sending a device its new
    /// firmware.
    fn show(&self, shown: bool) {
        self.shown.set(shown);
        if let Some(c) = self.controller() {
            unsafe {
                let _ = c.SetIsVisible(shown);
            }
        }
        if let Some(w) = self.web().and_then(|w| w.cast::<ICoreWebView2_19>().ok()) {
            let level = if shown {
                COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL
            } else {
                COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW
            };
            let _ = unsafe { w.SetMemoryUsageTargetLevel(level) };
        }
    }

    fn moved(&self) {
        if let Some(c) = self.controller() {
            let _ = unsafe { c.NotifyParentWindowPositionChanged() };
        }
    }

    fn take_keyboard(&self) {
        if let Some(c) = self.controller() {
            let _ = unsafe { c.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC) };
        }
    }

    fn mouse(&self, message: u32, wparam: WPARAM, at: POINT) {
        let Some(c) = self.composition() else {
            return;
        };
        let high = (wparam.0 >> 16) as u16;
        let data = match message {
            WM_MOUSEWHEEL | WM_MOUSEHWHEEL => i32::from(high as i16) as u32,
            WM_XBUTTONDOWN | WM_XBUTTONUP | WM_XBUTTONDBLCLK => high.into(),
            _ => 0,
        };
        let keys = if message == WM_MOUSELEAVE {
            0
        } else {
            (wparam.0 & 0xffff) as i32
        };
        let _ = unsafe {
            c.SendMouseInput(
                COREWEBVIEW2_MOUSE_EVENT_KIND(message as i32),
                COREWEBVIEW2_MOUSE_EVENT_VIRTUAL_KEYS(keys),
                data,
                at,
            )
        };
    }

    fn cursor(&self) -> HCURSOR {
        let mut cursor = HCURSOR::default();
        if let Some(c) = self.composition() {
            let _ = unsafe { c.Cursor(&mut cursor) };
        }
        cursor
    }

    fn app_waits_for_key(&self) -> bool {
        self.waits.borrow().as_ref().is_some_and(|w| w())
    }

    fn connect(&self, host: Host) {
        *self.host.borrow_mut() = Some(host);
    }
}

pub(crate) struct Page {
    shared: Rc<Shared>,
    runtime_by_policy: bool,
}

impl Page {
    pub(crate) fn new(
        config: Config,
        tx: mpsc::Sender<Event>,
    ) -> std::result::Result<Page, Unsupported> {
        runtime()?;
        crate::win_policy::check()?;
        crate::win_trust::check_installed()?;
        Ok(Page {
            runtime_by_policy: crate::win_policy::chooses_runtime(),
            shared: Rc::new(Shared {
                window: Cell::new(None),
                waits: RefCell::default(),
                host: RefCell::default(),
                visual: RefCell::default(),
                bounds: Cell::default(),
                scale: Cell::new(1.),
                shown: Cell::new(false),
                engine: RefCell::new(Engine::Off),
                environment: RefCell::default(),
                folders: config.folders,
                behind: config.behind,
                nav: RefCell::new(NavState::new(config.home)),
                pins: config.pins,
                judged: RefCell::default(),
                tx: RefCell::new(tx),
                pending: RefCell::default(),
                core: RefCell::default(),
                ours: RefCell::default(),
                loading: RefCell::default(),
                navigation: Cell::new(0),
                told: Cell::new(false),
                signed_in: RefCell::default(),
                woken: Cell::new(false),
                notes_left: Cell::new(NOTES_PER_PAGE),
                mute_dialogs: Cell::new(false),
            }),
        })
    }

    pub(crate) fn attach(
        &self,
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) -> std::result::Result<gpui::NativeView, Unsupported> {
        if self.shared.window.get().is_some() {
            return Err(Unsupported::Failed("the page is already shown".into()));
        }
        let handle = HasWindowHandle::window_handle(window)
            .map_err(|e| Unsupported::Failed(e.to_string()))?;
        let RawWindowHandle::Win32(h) = handle.as_raw() else {
            return Err(Unsupported::Failed("not a window of Windows".into()));
        };
        self.shared.window.set(Some(HWND(h.hwnd.get() as *mut _)));
        let (at, app) = (gpui::Window::window_handle(window), cx.to_async());
        *self.shared.waits.borrow_mut() = Some(Box::new(move || {
            at.update(&mut app.clone(), |_, w, _| w.has_pending_keystrokes())
                .unwrap_or(false)
        }));
        let view: Rc<dyn CompositedView> = self.shared.clone();
        // SAFETY: a pointer to an `Rc<dyn CompositedView>`, as our `gpui_windows` asks for; it is cloned in the call.
        unsafe { gpui::NativeView::new(NonNull::from(&view).cast(), window, cx) }.map_err(|_| {
            // The only reason our `gpui_windows` has for refusing.
            let v = std::env::var("GPUI_DISABLE_DIRECT_COMPOSITION");
            Unsupported::NoComposition(v.is_ok_and(|v| ["1", "true"].contains(&v.trim())))
        })
    }

    pub(crate) fn runtime_by_policy(&self) -> bool {
        self.runtime_by_policy
    }

    pub(crate) fn load(&self, url: &str) {
        self.shared.load(url);
    }

    pub(crate) fn allow_host(&self, host: &str) {
        let mut nav = self.shared.nav.borrow_mut();
        if !nav.allowed.iter().any(|h| h == host) {
            nav.allowed.push(host.to_string());
        }
    }

    pub(crate) fn mute_dialogs(&self) {
        self.shared.mute_dialogs.set(true);
    }

    pub(crate) fn back(&self) {
        if let Some(w) = self.shared.web() {
            // SAFETY: a live page of this thread, here and below.
            let _ = unsafe { w.GoBack() };
        }
    }

    pub(crate) fn forward(&self) {
        if let Some(w) = self.shared.web() {
            let _ = unsafe { w.GoForward() };
        }
    }

    pub(crate) fn reload(&self) {
        if let Some(w) = self.shared.web() {
            let _ = unsafe { w.Reload() };
            return;
        }
        // The engine had ended: another one, at the page that was there.
        let last = self.shared.core.borrow().committed.clone();
        if let Some(url) = last {
            self.shared.load(&url);
        }
    }

    pub(crate) fn stop(&self) {
        if let Some(w) = self.shared.web() {
            let _ = unsafe { w.Stop() };
        }
    }

    pub(crate) fn state(&self) -> PageState {
        self.shared.woken.set(false);
        let mut s = self.shared.core.borrow().clone();
        if let Some(w) = self.shared.web() {
            s.can_go_back = yes(|b| unsafe { w.CanGoBack(b) });
            s.can_go_forward = yes(|b| unsafe { w.CanGoForward(b) });
        }
        s
    }

    pub(crate) fn answer_dialog(&self, id: u64, answer: DialogAnswer) {
        if let (Some(Pending::Dialog(d, prompt)), DialogAnswer::Ok(typed)) =
            (self.shared.take(id), answer)
        {
            let _ = d.ok(prompt.then_some(typed.as_str()));
        }
    }

    pub(crate) fn answer_auth(&self, id: u64, answer: Option<(&str, &str)>) {
        if let (Some(Pending::SignIn(s)), Some((user, password))) = (self.shared.take(id), answer) {
            let _ = s.with(user, password);
        }
    }

    pub(crate) fn answer_files(&self, id: u64, files: Vec<PathBuf>) {
        let Some(Pending::Files(field)) = self.shared.take(id) else {
            return;
        };
        if let (Some(w), Some(json)) = (self.shared.web(), rules::chosen_files(field, &files)) {
            let _ = protocol(&w, "DOM.setFileInputFiles", &json);
        }
    }

    /// The menu's rule for these names; the rest is macOS' own.
    pub(crate) fn probe(&self, ids: &[&str]) -> Probe {
        Probe {
            menu_kept: (ids.iter())
                .filter(|i| rules::menu_keeps(i))
                .map(ToString::to_string)
                .collect(),
            link_preview: false,
            force_click_recognizers: 0,
        }
    }
}

impl Drop for Page {
    fn drop(&mut self) {
        self.shared.let_go(Engine::Closed);
    }
}
