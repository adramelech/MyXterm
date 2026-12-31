//! One WebView2 page in a visual of the window, with the rules of WEB_SESSIONS_WIN_LINUX.md that the spike has to show.

use gpui_windows::{CompositedView, Host};
use std::{
    cell::{Cell, RefCell},
    path::Path,
    rc::Rc,
};
use webview2_com::{Microsoft::Web::WebView2::Win32::*, *};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::DirectComposition::IDCompositionVisual,
        UI::{Input::KeyboardAndMouse::GetKeyState, WindowsAndMessaging::*},
    },
    core::{Interface, PCWSTR, PWSTR, Result},
};

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn text(f: impl FnOnce(*mut PWSTR) -> Result<()>) -> String {
    let mut p = PWSTR::null();
    match f(&mut p) {
        Ok(()) => take_pwstr(p),
        Err(e) => format!("({e})"),
    }
}

/// The version of the runtime on this computer, asked without starting it.
pub fn runtime() -> std::result::Result<String, String> {
    let mut v = PWSTR::null();
    unsafe { GetAvailableCoreWebView2BrowserVersionString(PCWSTR::null(), &mut v) }
        .map_err(|e| e.to_string())?;
    Ok(take_pwstr(v))
}

pub type Made<T> = Rc<RefCell<Option<std::result::Result<T, String>>>>;

/// One browser folder with its browser process.
pub fn environment(folder: &Path, arguments: &str) -> Made<ICoreWebView2Environment> {
    let made: Made<ICoreWebView2Environment> = Rc::default();
    let options = CoreWebView2EnvironmentOptions::default();
    unsafe {
        options.set_additional_browser_arguments(arguments.to_owned());
        options.set_exclusive_user_data_folder_access(true);
        options.set_is_custom_crash_reporting_enabled(true);
        options.set_allow_single_sign_on_using_os_primary_account(false);
        options.set_are_browser_extensions_enabled(false);
    }
    let options: ICoreWebView2EnvironmentOptions = options.into();
    let folder = wide(&folder.to_string_lossy());
    let out = made.clone();
    let handler = CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |r, env| {
        *out.borrow_mut() = Some(match (r, env) {
            (Ok(()), Some(env)) => Ok(env),
            (Err(e), _) => Err(e.to_string()),
            _ => Err("nothing".into()),
        });
        Ok(())
    }));
    if let Err(e) = unsafe {
        CreateCoreWebView2EnvironmentWithOptions(
            PCWSTR::null(),
            PCWSTR(folder.as_ptr()),
            &options,
            &handler,
        )
    } {
        *made.borrow_mut() = Some(Err(e.to_string()));
    }
    made
}

/// What a page's events said, in order: `kind: detail`.
pub type Said = Rc<RefCell<Vec<String>>>;

#[derive(Clone, Copy, PartialEq)]
pub enum Trust {
    /// Cancel every bad certificate, as before the user's answer.
    Never,
    /// AlwaysAllow, as after "trust this certificate" for this port.
    #[cfg_attr(not(feature = "tls"), allow(dead_code))]
    Port(u16),
}

pub struct Page {
    host: RefCell<Option<Host>>,
    visual: RefCell<Option<IDCompositionVisual>>,
    composition: RefCell<Option<ICoreWebView2CompositionController>>,
    controller: RefCell<Option<ICoreWebView2Controller>>,
    pub web: RefCell<Option<ICoreWebView2>>,
    bounds: Cell<RECT>,
    scale: Cell<f32>,
    shown: Cell<bool>,
    pub said: Said,
    pub trust: Cell<Trust>,
    /// What to load once the engine is there.
    first: RefCell<String>,
    /// Set by the app: a longer shortcut has begun.
    waits: Box<dyn Fn() -> bool>,
}

impl Page {
    pub fn new(
        env: &ICoreWebView2Environment,
        window: HWND,
        profile: &str,
        private: bool,
        first: String,
        waits: Box<dyn Fn() -> bool>,
    ) -> Result<Rc<Self>> {
        let me = Rc::new(Self {
            host: RefCell::default(),
            visual: RefCell::default(),
            composition: RefCell::default(),
            controller: RefCell::default(),
            web: RefCell::default(),
            bounds: Cell::default(),
            scale: Cell::new(1.),
            shown: Cell::new(false),
            said: Rc::default(),
            trust: Cell::new(Trust::Never),
            first: RefCell::new(first),
            waits,
        });
        let env: ICoreWebView2Environment10 = env.cast()?;
        unsafe {
            let options = env.CreateCoreWebView2ControllerOptions()?;
            let name = wide(profile);
            options.SetProfileName(PCWSTR(name.as_ptr()))?;
            options.SetIsInPrivateModeEnabled(private)?;
            let weak = Rc::downgrade(&me);
            let done = CreateCoreWebView2CompositionControllerCompletedHandler::create(Box::new(
                move |r, controller| {
                    if let Some(me) = weak.upgrade() {
                        match (r, controller) {
                            (Ok(()), Some(c)) => {
                                if let Err(e) = me.connected(c) {
                                    me.say("error", e.to_string());
                                }
                            }
                            (r, _) => me.say("error", format!("{r:?}")),
                        }
                    }
                    Ok(())
                },
            ));
            env.CreateCoreWebView2CompositionControllerWithOptions(window, &options, &done)?;
        }
        Ok(me)
    }

    pub fn say(&self, kind: &str, detail: impl std::fmt::Display) {
        self.said.borrow_mut().push(format!("{kind}: {detail}"));
    }
    pub fn heard(&self, kind: &str) -> usize {
        let k = format!("{kind}:");
        self.said
            .borrow()
            .iter()
            .filter(|s| s.starts_with(&k))
            .count()
    }

    fn connected(self: &Rc<Self>, c: ICoreWebView2CompositionController) -> Result<()> {
        self.say("created", "");
        let controller: ICoreWebView2Controller = c.cast()?;
        let web = unsafe { controller.CoreWebView2()? };
        *self.composition.borrow_mut() = Some(c.clone());
        *self.controller.borrow_mut() = Some(controller.clone());
        let mut token = 0;
        let kinds: [(&str, bool); 2] = [("got", true), ("lost", false)];
        for (kind, got) in kinds {
            let weak = Rc::downgrade(self);
            let h = FocusChangedEventHandler::create(Box::new(move |_, _| {
                if let Some(me) = weak.upgrade() {
                    me.say(kind, "");
                    if got && let Some(host) = me.host.borrow().clone() {
                        host.got_keyboard();
                    }
                }
                Ok(())
            }));
            unsafe {
                if got {
                    controller.add_GotFocus(&h, &mut token)?;
                } else {
                    controller.add_LostFocus(&h, &mut token)?;
                }
            }
        }
        unsafe {
            // Until a page has something to show, ours is seen, not the engine's white.
            self.behind(&controller, crate::view::WAITING);
            controller.SetIsVisible(self.shown.get())?;
            if let Ok(c3) = controller.cast::<ICoreWebView2Controller3>() {
                c3.SetBoundsMode(COREWEBVIEW2_BOUNDS_MODE_USE_RAW_PIXELS)?;
                c3.SetShouldDetectMonitorScaleChanges(false)?;
                c3.SetRasterizationScale(self.scale.get().into())?;
            }
            if let Ok(c4) = controller.cast::<ICoreWebView2Controller4>() {
                c4.SetAllowExternalDrop(false)?;
            }
            controller.SetBounds(self.bounds.get())?;
            if let Some(v) = self.visual.borrow().as_ref() {
                c.SetRootVisualTarget(v)?;
            }
            let s = web.Settings()?;
            s.SetIsWebMessageEnabled(false)?;
            s.SetAreHostObjectsAllowed(false)?;
            s.SetAreDevToolsEnabled(false)?;
            s.SetAreDefaultContextMenusEnabled(false)?;
            s.SetAreDefaultScriptDialogsEnabled(false)?;
            s.SetIsStatusBarEnabled(false)?;
            s.SetIsBuiltInErrorPageEnabled(false)?;
            s.SetIsZoomControlEnabled(false)?;
            if let Ok(s3) = s.cast::<ICoreWebView2Settings3>() {
                s3.SetAreBrowserAcceleratorKeysEnabled(false)?;
            }
            if let Ok(s8) = s.cast::<ICoreWebView2Settings8>() {
                s8.SetIsReputationCheckingRequired(false)?;
            }
        }
        if let Some(h) = self.host.borrow().as_ref() {
            h.connected();
        }
        self.listen(&c, &controller, &web)?;
        *self.web.borrow_mut() = Some(web);
        let first = self.first.borrow().clone();
        if !first.is_empty() {
            self.go(&first);
        }
        Ok(())
    }

    /// The colour where the page draws nothing.
    fn behind(&self, controller: &ICoreWebView2Controller, [r, g, b]: [u8; 3]) {
        let colour = COREWEBVIEW2_COLOR {
            A: 255,
            R: r,
            G: g,
            B: b,
        };
        let done = (controller.cast::<ICoreWebView2Controller2>())
            .and_then(|c| unsafe { c.SetDefaultBackgroundColor(colour) });
        if let Err(e) = done {
            self.say("background", e);
        }
    }

    fn listen(
        self: &Rc<Self>,
        c: &ICoreWebView2CompositionController,
        controller: &ICoreWebView2Controller,
        web: &ICoreWebView2,
    ) -> Result<()> {
        let mut token = 0;
        let weak = || Rc::downgrade(self);
        unsafe {
            let me = weak();
            controller.add_AcceleratorKeyPressed(
                &AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
                    let (Some(me), Some(args)) = (me.upgrade(), args) else {
                        return Ok(());
                    };
                    let mut kind = COREWEBVIEW2_KEY_EVENT_KIND::default();
                    let (mut vk, mut lparam) = (0, 0);
                    args.KeyEventKind(&mut kind)?;
                    args.VirtualKey(&mut vk)?;
                    args.KeyEventLParam(&mut lparam)?;
                    if kind == COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN
                        || kind == COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN
                    {
                        let ctrl = GetKeyState(0x11) < 0;
                        let host = me.host.borrow().clone();
                        let used = host.is_some_and(|h| h.key_before(vk, lparam as isize));
                        me.say("accelerator", format!("{vk:#x} ctrl {ctrl} used {used}"));
                        if used {
                            args.SetHandled(true)?;
                        }
                    }
                    Ok(())
                })),
                &mut token,
            )?;
            let me = weak();
            c.add_CursorChanged(
                &CursorChangedEventHandler::create(Box::new(move |_, _| {
                    if let Some(h) = me.upgrade().and_then(|m| m.host.borrow().clone()) {
                        h.cursor_changed();
                    }
                    Ok(())
                })),
                &mut token,
            )?;
            let me = weak();
            web.add_NavigationCompleted(
                &NavigationCompletedEventHandler::create(Box::new(move |_, args| {
                    if let (Some(me), Some(args)) = (me.upgrade(), args) {
                        let mut ok = windows::core::BOOL::default();
                        let mut why = COREWEBVIEW2_WEB_ERROR_STATUS::default();
                        args.IsSuccess(&mut ok)?;
                        args.WebErrorStatus(&mut why)?;
                        me.say("loaded", format!("{} {}", ok.as_bool(), why.0));
                    }
                    Ok(())
                })),
                &mut token,
            )?;
            // A page without a background of its own expects white.
            if let Ok(web2) = web.cast::<ICoreWebView2_2>() {
                let (me, c) = (weak(), controller.clone());
                web2.add_DOMContentLoaded(
                    &DOMContentLoadedEventHandler::create(Box::new(move |_, _| {
                        if let Some(me) = me.upgrade() {
                            me.behind(&c, [255; 3]);
                        }
                        Ok(())
                    })),
                    &mut token,
                )?;
            }
            let me = weak();
            web.add_ProcessFailed(
                &ProcessFailedEventHandler::create(Box::new(move |_, args| {
                    if let (Some(me), Some(args)) = (me.upgrade(), args) {
                        let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
                        args.ProcessFailedKind(&mut kind)?;
                        me.say("failed", kind.0);
                    }
                    Ok(())
                })),
                &mut token,
            )?;
            let me = weak();
            web.add_NewWindowRequested(
                &NewWindowRequestedEventHandler::create(Box::new(move |_, args| {
                    if let (Some(me), Some(args)) = (me.upgrade(), args) {
                        me.say("window", text(|p| args.Uri(p)));
                        args.SetHandled(true)?;
                    }
                    Ok(())
                })),
                &mut token,
            )?;
            let me = weak();
            web.add_NavigationStarting(
                &NavigationStartingEventHandler::create(Box::new(move |_, args| {
                    if let (Some(me), Some(args)) = (me.upgrade(), args) {
                        let uri = text(|p| args.Uri(p));
                        if !uri.starts_with("http") {
                            me.say("leaves", uri);
                        }
                    }
                    Ok(())
                })),
                &mut token,
            )?;
            let me = weak();
            web.cast::<ICoreWebView2_4>()?.add_DownloadStarting(
                &DownloadStartingEventHandler::create(Box::new(move |_, args| {
                    if let (Some(me), Some(args)) = (me.upgrade(), args) {
                        me.say("download", "");
                        args.SetCancel(true)?;
                    }
                    Ok(())
                })),
                &mut token,
            )?;
            let me = weak();
            web.add_ScriptDialogOpening(
                &ScriptDialogOpeningEventHandler::create(Box::new(move |_, args| {
                    if let (Some(me), Some(args)) = (me.upgrade(), args) {
                        me.say("dialog", text(|p| args.Message(p)));
                    }
                    Ok(())
                })),
                &mut token,
            )?;
            let me = weak();
            web.cast::<ICoreWebView2_18>()?
                .add_LaunchingExternalUriScheme(
                    &LaunchingExternalUriSchemeEventHandler::create(Box::new(move |_, args| {
                        if let (Some(me), Some(args)) = (me.upgrade(), args) {
                            me.say("program", text(|p| args.Uri(p)));
                            args.SetCancel(true)?;
                        }
                        Ok(())
                    })),
                    &mut token,
                )?;
            let me = weak();
            web.cast::<ICoreWebView2_10>()?
                .add_BasicAuthenticationRequested(
                    &BasicAuthenticationRequestedEventHandler::create(Box::new(move |_, args| {
                        if let (Some(me), Some(args)) = (me.upgrade(), args) {
                            me.say(
                                "signin",
                                format!(
                                    "{} [{}]",
                                    text(|p| args.Uri(p)),
                                    text(|p| args.Challenge(p))
                                ),
                            );
                            args.SetCancel(true)?;
                        }
                        Ok(())
                    })),
                    &mut token,
                )?;
            let me = weak();
            web.cast::<ICoreWebView2_14>()?.add_ServerCertificateErrorDetected(
                &ServerCertificateErrorDetectedEventHandler::create(Box::new(move |_, args| {
                    if let (Some(me), Some(args)) = (me.upgrade(), args) {
                        let uri = text(|p| args.RequestUri(p));
                        let yes = matches!(me.trust.get(), Trust::Port(p) if uri.contains(&format!(":{p}/")));
                        me.say("certificate", format!("{uri} allowed {yes}"));
                        args.SetAction(if yes {
                            COREWEBVIEW2_SERVER_CERTIFICATE_ERROR_ACTION_ALWAYS_ALLOW
                        } else {
                            COREWEBVIEW2_SERVER_CERTIFICATE_ERROR_ACTION_CANCEL
                        })?;
                    }
                    Ok(())
                })),
                &mut token,
            )?;
            if let Ok(c5) = c.cast::<ICoreWebView2CompositionController5>() {
                let me = weak();
                c5.add_DragStarting(
                    &DragStartingEventHandler::create(Box::new(move |_, args| {
                        if let (Some(me), Some(args)) = (me.upgrade(), args) {
                            me.say("drag", "");
                            args.SetHandled(true)?;
                        }
                        Ok(())
                    })),
                    &mut token,
                )?;
            } else {
                self.say("missing", "CompositionController5");
            }
        }
        Ok(())
    }

    pub fn go(&self, url: &str) {
        let u = wide(url);
        if let Some(w) = self.web.borrow().as_ref()
            && let Err(e) = unsafe { w.Navigate(PCWSTR(u.as_ptr())) }
        {
            self.say("error", e);
        }
    }

    /// Forgets the engine's answers about certificates; says `cleared` when it is done.
    #[cfg_attr(not(feature = "tls"), allow(dead_code))]
    pub fn clear_certificates(self: &Rc<Self>) {
        let me = Rc::downgrade(self);
        let done = ClearServerCertificateErrorActionsCompletedHandler::create(Box::new(move |r| {
            if let Some(me) = me.upgrade() {
                me.say("cleared", format!("{r:?}"));
            }
            Ok(())
        }));
        let web = self.web.borrow().clone();
        if let Some(w) = web.and_then(|w| w.cast::<ICoreWebView2_14>().ok()) {
            let _ = unsafe { w.ClearServerCertificateErrorActions(&done) };
        }
    }

    /// Calls the engine's own debugging protocol from our side; says `devtools`.
    pub fn devtools(self: &Rc<Self>, method: &'static str, json: &str) {
        let me = Rc::downgrade(self);
        let done = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |r, json| {
            if let Some(me) = me.upgrade() {
                me.say("devtools", format!("{method} {r:?} {json}"));
            }
            Ok(())
        }));
        let (m, j) = (wide(method), wide(json));
        if let Some(w) = self.web.borrow().as_ref()
            && let Err(e) = unsafe {
                w.CallDevToolsProtocolMethod(PCWSTR(m.as_ptr()), PCWSTR(j.as_ptr()), &done)
            }
        {
            self.say("error", e);
        }
    }

    /// The page's file fields ask us (`chooser: {json}`) and open no dialog.
    pub fn ask_us_for_files(self: &Rc<Self>) -> Result<()> {
        let web = self.web.borrow().clone();
        let Some(w) = web else { return Ok(()) };
        let name = wide("Page.fileChooserOpened");
        let me = Rc::downgrade(self);
        let mut token = 0;
        unsafe {
            w.GetDevToolsProtocolEventReceiver(PCWSTR(name.as_ptr()))?
                .add_DevToolsProtocolEventReceived(
                    &DevToolsProtocolEventReceivedEventHandler::create(Box::new(move |_, args| {
                        if let (Some(me), Some(args)) = (me.upgrade(), args) {
                            me.say("chooser", text(|p| args.ParameterObjectAsJson(p)));
                        }
                        Ok(())
                    })),
                    &mut token,
                )?;
        }
        self.devtools("Page.enable", "{}");
        self.devtools("Page.setInterceptFileChooserDialog", "{\"enabled\":true}");
        Ok(())
    }

    pub fn hide_pdf_toolbar(&self) -> Result<()> {
        let web = self.web.borrow().clone();
        if let Some(w) = web {
            unsafe {
                w.Settings()?
                    .cast::<ICoreWebView2Settings7>()?
                    .SetHiddenPdfToolbarItems(COREWEBVIEW2_PDF_TOOLBAR_ITEMS(0x7fff))?;
            }
        }
        Ok(())
    }

    pub fn browser_process(&self) -> u32 {
        let mut pid = 0;
        if let Some(w) = self.web.borrow().as_ref() {
            let _ = unsafe { w.BrowserProcessId(&mut pid) };
        }
        pid
    }

    pub fn close(&self) {
        if let Some(c) = self.controller.borrow_mut().take() {
            let _ = unsafe { c.Close() };
        }
        self.composition.borrow_mut().take();
        self.web.borrow_mut().take();
    }

    fn with(&self, what: &str, f: impl FnOnce(&ICoreWebView2Controller) -> Result<()>) {
        let c = self.controller.borrow().clone();
        if let Some(Err(e)) = c.map(|c| f(&c)) {
            self.say("error", format!("{what}: {e}"));
        }
    }
}

impl CompositedView for Page {
    fn set_visual(&self, visual: Option<&IDCompositionVisual>) {
        *self.visual.borrow_mut() = visual.cloned();
        let c = self.composition.borrow().clone();
        if let Some(c) = c {
            let r = unsafe {
                match visual {
                    Some(v) => c.SetRootVisualTarget(v),
                    None => c.SetRootVisualTarget(None::<&windows::core::IUnknown>),
                }
            };
            self.say("visual", format!("{} {r:?}", visual.is_some()));
        }
    }
    fn place(&self, bounds: RECT, scale: f32) {
        self.bounds.set(bounds);
        self.scale.set(scale);
        self.with("place", |c| unsafe {
            c.cast::<ICoreWebView2Controller3>()?
                .SetRasterizationScale(scale.into())?;
            c.SetBounds(bounds)
        });
    }
    fn show(&self, shown: bool) {
        self.shown.set(shown);
        self.with("show", |c| unsafe { c.SetIsVisible(shown) });
    }
    fn moved(&self) {
        self.with("moved", |c| unsafe {
            c.NotifyParentWindowPositionChanged()
        });
    }
    fn take_keyboard(&self) {
        self.with("focus", |c| unsafe {
            c.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC)
        });
    }
    fn mouse(&self, message: u32, wparam: WPARAM, at: POINT) {
        let c = self.composition.borrow().clone();
        let Some(c) = c else {
            return;
        };
        let high = (wparam.0 >> 16) as u16;
        let data = match message {
            WM_MOUSEWHEEL | WM_MOUSEHWHEEL => i32::from(high as i16) as u32,
            WM_XBUTTONDOWN | WM_XBUTTONUP | WM_XBUTTONDBLCLK => high.into(),
            _ => 0,
        };
        let keys = if message == windows::Win32::UI::Controls::WM_MOUSELEAVE {
            0
        } else {
            (wparam.0 & 0xffff) as i32
        };
        if let Err(e) = unsafe {
            c.SendMouseInput(
                COREWEBVIEW2_MOUSE_EVENT_KIND(message as i32),
                COREWEBVIEW2_MOUSE_EVENT_VIRTUAL_KEYS(keys),
                data,
                at,
            )
        } {
            self.say("error", format!("mouse {message:#x}: {e}"));
        }
    }
    fn cursor(&self) -> HCURSOR {
        let mut cursor = HCURSOR::default();
        if let Some(c) = self.composition.borrow().as_ref() {
            let _ = unsafe { c.Cursor(&mut cursor) };
        }
        cursor
    }
    fn app_waits_for_key(&self) -> bool {
        (self.waits)()
    }
    fn connect(&self, host: Host) {
        *self.host.borrow_mut() = Some(host);
    }
}
