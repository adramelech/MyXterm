//! WebView2 composition backend. The native COM boundary is isolated here; the tab policy remains shared with the
//! macOS and Linux engines.
#![allow(unsafe_code)]

use crate::policy::{self, Nav, NavState, Origin, Target};
use crate::{
    Config, Denied, DialogAnswer, DialogKind, Event, FormCredentials, LoadError, PageState,
};
use futures_channel::mpsc;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::{
    cell::RefCell,
    collections::HashMap,
    ffi::c_void,
    os::windows::ffi::OsStrExt,
    path::PathBuf,
    ptr::NonNull,
    rc::{Rc, Weak},
    sync::mpsc as sync_mpsc,
};
use webview2_com_sys::Microsoft::Web::WebView2::Win32::*;
use windows::{
    Win32::{
        Foundation::{HWND, RECT},
        System::Com::*,
        UI::WindowsAndMessaging::{DispatchMessageW, GetMessageW, MSG, TranslateMessage},
    },
    core::{HRESULT, Interface, PCWSTR, PWSTR, Ref, implement},
};
use zeroize::{Zeroize, Zeroizing};

struct AuthPending {
    host: String,
    port: u16,
    args: ICoreWebView2BasicAuthenticationRequestedEventArgs,
    response: ICoreWebView2BasicAuthenticationResponse,
    deferral: ICoreWebView2Deferral,
}

struct DialogPending {
    kind: DialogKind,
    args: ICoreWebView2ScriptDialogOpeningEventArgs,
    deferral: ICoreWebView2Deferral,
}

struct Shared {
    events: mpsc::Sender<Event>,
    nav: NavState,
    state: PageState,
    active_origin: Option<Origin>,
    pending_auth: HashMap<u64, AuthPending>,
    pending_dialogs: HashMap<u64, DialogPending>,
    auth_attempts: HashMap<(String, u16), u32>,
    next_id: u64,
    mute_dialogs: bool,
    core: Option<ICoreWebView2>,
}

pub(crate) struct Page {
    shared: Rc<RefCell<Shared>>,
    directory: PathBuf,
    composition: RefCell<Option<ICoreWebView2CompositionController>>,
    attached: RefCell<bool>,
    com_initialized: RefCell<bool>,
}

impl Page {
    pub(crate) fn new(config: Config, events: mpsc::Sender<Event>) -> Result<Self, String> {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let directory = std::env::temp_dir().join(format!(
            "MyXterm-WebView2-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        std::fs::create_dir(&directory)
            .map_err(|e| format!("Creating temporary web profile: {e}"))?;
        Ok(Self {
            shared: Rc::new(RefCell::new(Shared {
                events,
                nav: NavState::new(config.home),
                state: PageState::default(),
                active_origin: None,
                pending_auth: HashMap::new(),
                pending_dialogs: HashMap::new(),
                auth_attempts: HashMap::new(),
                next_id: 1,
                mute_dialogs: false,
                core: None,
            })),
            directory,
            composition: RefCell::new(None),
            attached: RefCell::new(false),
            com_initialized: RefCell::new(false),
        })
    }

    pub(crate) fn attach(
        &self,
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) -> Result<gpui::NativeView, String> {
        if self.attached.replace(true) {
            return Err("the page is already shown".into());
        }
        let hwnd = match window.window_handle().map_err(|e| e.to_string())?.as_raw() {
            RawWindowHandle::Win32(handle) => HWND(handle.hwnd.get() as *mut c_void),
            _ => return Err("WebView2 requires a Win32 window".into()),
        };
        initialize_com()?;
        self.com_initialized.replace(true);
        let environment = create_environment(&self.directory)?;
        let composition = create_composition_controller(&environment, hwnd)?;
        let core: ICoreWebView2 = composition.cast().map_err(|e| e.to_string())?;
        configure(&core, &composition, hwnd, self.shared.clone())?;
        *self.composition.borrow_mut() = Some(composition.clone());
        self.shared.borrow_mut().core = Some(core);

        let raw = NonNull::new(composition.as_raw().cast())
            .ok_or_else(|| "WebView2 returned a null composition controller".to_string())?;
        // SAFETY: a live WebView2 composition controller owned by this page; GPUI retains the native attachment
        // and its Windows backend adds the controller's visual to the shared DirectComposition tree.
        unsafe { gpui::NativeView::new(raw, window, cx) }.map_err(|e| e.to_string())
    }

    pub(crate) fn load(&self, url: &str) {
        let mut shared = self.shared.borrow_mut();
        shared.nav.once = Some(url.to_string());
        shared.state.loading = true;
        if let Some(core) = &shared.core {
            if let Ok(url) = wide(url) {
                let _ = unsafe { core.Navigate(PCWSTR(url.as_ptr())) };
            }
        }
    }

    pub(crate) fn allow_host(&self, host: &str) {
        let mut shared = self.shared.borrow_mut();
        if !shared.nav.allowed.iter().any(|allowed| allowed == host) {
            shared.nav.allowed.push(host.to_string());
        }
    }

    pub(crate) fn back(&self) {
        if let Some(core) = self.shared.borrow().core.as_ref() {
            let _ = unsafe { core.GoBack() };
        }
    }
    pub(crate) fn forward(&self) {
        if let Some(core) = self.shared.borrow().core.as_ref() {
            let _ = unsafe { core.GoForward() };
        }
    }
    pub(crate) fn reload(&self) {
        if let Some(core) = self.shared.borrow().core.as_ref() {
            let _ = unsafe { core.Reload() };
        }
    }
    pub(crate) fn stop(&self) {
        if let Some(core) = self.shared.borrow().core.as_ref() {
            let _ = unsafe { core.Stop() };
        }
        self.shared.borrow_mut().state.loading = false;
    }

    pub(crate) fn fill_login(&self, username: Option<&str>, password: &str) {
        let Ok(user) = serde_json::to_string(username.unwrap_or_default()).map(Zeroizing::new)
        else {
            return;
        };
        let Ok(pass) = serde_json::to_string(password).map(Zeroizing::new) else {
            return;
        };
        let source = Zeroizing::new(format!(
            "(()=>{{const u={user},p={pass};const vis=e=>{{const r=e.getBoundingClientRect(),s=getComputedStyle(e);return r.width>0&&r.height>0&&s.visibility!=='hidden'&&s.display!=='none'}};const ps=[...document.querySelectorAll('input[type=password]:not(:disabled)')].filter(vis);if(!ps.length)return;const q=ps[0],f=q.form;if(f&&new URL(f.action||location.href,location.href).origin!==location.origin)return;const x=f&&f.querySelector('input[autocomplete=username],input[type=email],input[type=text]:not(:disabled)');if(x&&vis(x)&&u){{x.value=u;x.dispatchEvent(new Event('input',{{bubbles:true}}));x.dispatchEvent(new Event('change',{{bubbles:true}}))}}q.value=p;q.dispatchEvent(new Event('input',{{bubbles:true}}));q.dispatchEvent(new Event('change',{{bubbles:true}}))}})()",
            user = user.as_str(),
            pass = pass.as_str(),
        ));
        let Ok(mut script) = wide(&source) else {
            return;
        };
        if let Some(core) = self.shared.borrow().core.as_ref() {
            let _ = unsafe {
                core.ExecuteScript(
                    PCWSTR(script.as_ptr()),
                    None::<&ICoreWebView2ExecuteScriptCompletedHandler>,
                )
            };
        }
        script.zeroize();
    }
    pub(crate) fn state(&self) -> PageState {
        self.shared.borrow().state.clone()
    }
    pub(crate) fn mute_dialogs(&self) {
        let pending = {
            let mut shared = self.shared.borrow_mut();
            shared.mute_dialogs = true;
            std::mem::take(&mut shared.pending_dialogs)
        };
        for (_, pending) in pending {
            unsafe {
                let _ = pending.deferral.Complete();
            }
        }
    }
    pub(crate) fn answer_dialog(&self, id: u64, answer: DialogAnswer) {
        let Some(pending) = self.shared.borrow_mut().pending_dialogs.remove(&id) else {
            return;
        };
        unsafe {
            if let DialogAnswer::Ok(text) = answer {
                if matches!(pending.kind, DialogKind::Prompt { .. }) {
                    if let Ok(text) = wide(&text) {
                        let _ = pending.args.SetResultText(PCWSTR(text.as_ptr()));
                    }
                }
                let _ = pending.args.Accept();
            }
            let _ = pending.deferral.Complete();
        }
    }
    pub(crate) fn answer_files(&self, _id: u64, _files: Vec<PathBuf>) {}

    pub(crate) fn answer_auth(&self, id: u64, answer: Option<(&str, &str)>) {
        let Some(pending) = self.shared.borrow_mut().pending_auth.remove(&id) else {
            return;
        };
        if answer.is_some() {
            let mut shared = self.shared.borrow_mut();
            let key = (pending.host.clone(), pending.port);
            let attempts = shared.auth_attempts.entry(key).or_default();
            *attempts = attempts.saturating_add(1);
        }
        unsafe {
            if let Some((username, password)) = answer {
                if let (Ok(username), Ok(password)) = (wide(username), wide(password)) {
                    let _ = pending.response.SetUserName(PCWSTR(username.as_ptr()));
                    let _ = pending.response.SetPassword(PCWSTR(password.as_ptr()));
                } else {
                    let _ = pending.args.SetCancel(true);
                }
            } else {
                let _ = pending.args.SetCancel(true);
            }
            let _ = pending.deferral.Complete();
        }
    }
}

impl Drop for Page {
    fn drop(&mut self) {
        if let Some(controller) = self.composition.get_mut().take() {
            let base: windows::core::Result<ICoreWebView2Controller> = controller.cast();
            if let Ok(base) = base {
                unsafe {
                    let _ = base.Close();
                }
            }
        }
        if let Some(shared) = Rc::get_mut(&mut self.shared) {
            shared.get_mut().core.take();
        }
        if std::mem::replace(self.com_initialized.get_mut(), false) {
            unsafe { CoUninitialize() };
        }
        // WebView2 can briefly retain its profile directory after controller.Close(); cleanup is best effort.
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

fn initialize_com() -> Result<(), String> {
    unsafe {
        let result = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        if result.is_ok() {
            Ok(())
        } else {
            Err(format!("Initializing WebView2 COM: {result:?}"))
        }
    }
}

fn wait<T>(receiver: sync_mpsc::Receiver<windows::core::Result<T>>) -> Result<T, String> {
    loop {
        match receiver.try_recv() {
            Ok(Ok(value)) => return Ok(value),
            Ok(Err(error)) => return Err(format!("WebView2 initialization: {error}")),
            Err(sync_mpsc::TryRecvError::Disconnected) => {
                return Err("WebView2 initialization callback was lost".into());
            }
            Err(sync_mpsc::TryRecvError::Empty) => {}
        }
        let mut message = MSG::default();
        let result = unsafe { GetMessageW(&mut message, None, 0, 0) }.0;
        if result <= 0 {
            return Err("WebView2 initialization message pump stopped".into());
        }
        unsafe {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}

fn create_environment(directory: &std::path::Path) -> Result<ICoreWebView2Environment, String> {
    let path = wide(&directory.to_string_lossy())?;
    let (sender, receiver) = sync_mpsc::channel();
    let handler: ICoreWebView2CreateCoreWebView2EnvironmentCompletedHandler =
        EnvironmentCompleted { sender }.into();
    unsafe {
        CreateCoreWebView2EnvironmentWithOptions(
            PCWSTR::null(),
            PCWSTR(path.as_ptr()),
            None::<&ICoreWebView2EnvironmentOptions>,
            &handler,
        )
        .map_err(|e| format!("Starting WebView2: {e}"))?;
    }
    wait(receiver)?.ok_or_else(|| "WebView2 environment was null".into())
}

fn create_composition_controller(
    environment: &ICoreWebView2Environment,
    hwnd: HWND,
) -> Result<ICoreWebView2CompositionController, String> {
    let environment3: ICoreWebView2Environment3 = environment
        .cast()
        .map_err(|_| "The installed WebView2 runtime lacks composition support".to_string())?;
    let (sender, receiver) = sync_mpsc::channel();
    let handler: ICoreWebView2CreateCoreWebView2CompositionControllerCompletedHandler =
        CompositionCompleted { sender }.into();
    unsafe {
        environment3
            .CreateCoreWebView2CompositionController(hwnd, &handler)
            .map_err(|e| format!("Creating WebView2 composition controller: {e}"))?;
    }
    wait(receiver)?.ok_or_else(|| "WebView2 composition controller was null".into())
}

#[implement(ICoreWebView2CreateCoreWebView2EnvironmentCompletedHandler)]
struct EnvironmentCompleted {
    sender: sync_mpsc::Sender<windows::core::Result<Option<ICoreWebView2Environment>>>,
}
impl ICoreWebView2CreateCoreWebView2EnvironmentCompletedHandler_Impl for EnvironmentCompleted_Impl {
    fn Invoke(
        &self,
        error: HRESULT,
        environment: Ref<ICoreWebView2Environment>,
    ) -> windows::core::Result<()> {
        let result = error.ok().map(|()| environment.cloned());
        let _ = self.sender.send(result);
        Ok(())
    }
}

#[implement(ICoreWebView2CreateCoreWebView2CompositionControllerCompletedHandler)]
struct CompositionCompleted {
    sender: sync_mpsc::Sender<windows::core::Result<Option<ICoreWebView2CompositionController>>>,
}
impl ICoreWebView2CreateCoreWebView2CompositionControllerCompletedHandler_Impl
    for CompositionCompleted_Impl
{
    fn Invoke(
        &self,
        error: HRESULT,
        controller: Ref<ICoreWebView2CompositionController>,
    ) -> windows::core::Result<()> {
        let result = error.ok().map(|()| controller.cloned());
        let _ = self.sender.send(result);
        Ok(())
    }
}

fn configure(
    core: &ICoreWebView2,
    composition: &ICoreWebView2CompositionController,
    hwnd: HWND,
    shared: Rc<RefCell<Shared>>,
) -> Result<(), String> {
    unsafe {
        let settings = core.Settings().map_err(|e| e.to_string())?;
        settings
            .SetAreDevToolsEnabled(false)
            .map_err(|e| e.to_string())?;
        settings
            .SetAreDefaultContextMenusEnabled(false)
            .map_err(|e| e.to_string())?;
        settings
            .SetIsZoomControlEnabled(false)
            .map_err(|e| e.to_string())?;
        settings
            .SetIsWebMessageEnabled(true)
            .map_err(|e| e.to_string())?;
        settings
            .SetAreHostObjectsAllowed(false)
            .map_err(|e| e.to_string())?;
        let mut monitor = wide(crate::FORM_MONITOR_SCRIPT)?;
        core.AddScriptToExecuteOnDocumentCreated(
            PCWSTR(monitor.as_ptr()),
            None::<&ICoreWebView2AddScriptToExecuteOnDocumentCreatedCompletedHandler>,
        )
        .map_err(|e| format!("Installing the web-form password prompt: {e}"))?;
        monitor.zeroize();
        let controller: ICoreWebView2Controller = composition.cast().map_err(|e| e.to_string())?;
        controller
            .SetBounds(RECT {
                left: 0,
                top: 0,
                right: 1,
                bottom: 1,
            })
            .map_err(|e| e.to_string())?;
        controller.SetIsVisible(false).map_err(|e| e.to_string())?;

        let navigation: ICoreWebView2NavigationStartingEventHandler = NavigationStarting {
            shared: Rc::downgrade(&shared),
        }
        .into();
        let mut token = 0;
        let form_message: ICoreWebView2WebMessageReceivedEventHandler = FormMessageReceived {
            shared: Rc::downgrade(&shared),
        }
        .into();
        core.add_WebMessageReceived(&form_message, &mut token)
            .map_err(|e| e.to_string())?;
        core.add_NavigationStarting(&navigation, &mut token)
            .map_err(|e| e.to_string())?;
        let completed: ICoreWebView2NavigationCompletedEventHandler = NavigationCompleted {
            shared: Rc::downgrade(&shared),
        }
        .into();
        core.add_NavigationCompleted(&completed, &mut token)
            .map_err(|e| e.to_string())?;
        let popup: ICoreWebView2NewWindowRequestedEventHandler = NewWindowRequested {
            shared: Rc::downgrade(&shared),
        }
        .into();
        core.add_NewWindowRequested(&popup, &mut token)
            .map_err(|e| e.to_string())?;
        let dialog: ICoreWebView2ScriptDialogOpeningEventHandler = ScriptDialogOpening {
            shared: Rc::downgrade(&shared),
        }
        .into();
        core.add_ScriptDialogOpening(&dialog, &mut token)
            .map_err(|e| e.to_string())?;
        let permission: ICoreWebView2PermissionRequestedEventHandler = PermissionRequested {
            shared: Rc::downgrade(&shared),
        }
        .into();
        core.add_PermissionRequested(&permission, &mut token)
            .map_err(|e| e.to_string())?;
        let core4: ICoreWebView2_4 = core.cast().map_err(|_| {
            "The installed WebView2 runtime lacks download control support".to_string()
        })?;
        let download: ICoreWebView2DownloadStartingEventHandler = DownloadStarting {
            shared: Rc::downgrade(&shared),
        }
        .into();
        core4
            .add_DownloadStarting(&download, &mut token)
            .map_err(|e| e.to_string())?;
        let core5: ICoreWebView2_5 = core.cast().map_err(|_| {
            "The installed WebView2 runtime lacks client-certificate control support".to_string()
        })?;
        let client_certificate: ICoreWebView2ClientCertificateRequestedEventHandler =
            ClientCertificateRequested {
                shared: Rc::downgrade(&shared),
            }
            .into();
        core5
            .add_ClientCertificateRequested(&client_certificate, &mut token)
            .map_err(|e| e.to_string())?;
        let core10: ICoreWebView2_10 = core.cast().map_err(|_| {
            "The installed WebView2 runtime lacks HTTP authentication support".to_string()
        })?;
        let auth: ICoreWebView2BasicAuthenticationRequestedEventHandler = BasicAuthentication {
            shared: Rc::downgrade(&shared),
        }
        .into();
        core10
            .add_BasicAuthenticationRequested(&auth, &mut token)
            .map_err(|e| e.to_string())?;
        let core14: ICoreWebView2_14 = core.cast().map_err(|_| {
            "The installed WebView2 runtime cannot apply MyXterm's certificate policy".to_string()
        })?;
        let cert: ICoreWebView2ServerCertificateErrorDetectedEventHandler = CertificateError.into();
        core14
            .add_ServerCertificateErrorDetected(&cert, &mut token)
            .map_err(|e| e.to_string())?;
        let _ = hwnd;
    }
    Ok(())
}

#[implement(ICoreWebView2NewWindowRequestedEventHandler)]
struct NewWindowRequested {
    shared: Weak<RefCell<Shared>>,
}
impl ICoreWebView2NewWindowRequestedEventHandler_Impl for NewWindowRequested_Impl {
    fn Invoke(
        &self,
        _sender: Ref<ICoreWebView2>,
        args: Ref<ICoreWebView2NewWindowRequestedEventArgs>,
    ) -> windows::core::Result<()> {
        let Some(args) = args.as_ref() else {
            return Ok(());
        };
        unsafe { args.SetHandled(true)? };
        let Some(shared) = self.shared.upgrade() else {
            return Ok(());
        };
        let url = unsafe { read_string(|out| args.Uri(out)) }.unwrap_or_default();
        let user = unsafe {
            let mut value = windows::core::BOOL(0);
            args.IsUserInitiated(&mut value).is_ok() && value.as_bool()
        };
        let mut shared = shared.borrow_mut();
        if let Nav::Cancel(stop) = policy::decide(&mut shared.nav, &url, Target::NewWindow { user })
        {
            let _ = shared.events.try_send(Event::Stopped(stop));
        }
        Ok(())
    }
}

#[implement(ICoreWebView2WebMessageReceivedEventHandler)]
struct FormMessageReceived {
    shared: Weak<RefCell<Shared>>,
}
impl ICoreWebView2WebMessageReceivedEventHandler_Impl for FormMessageReceived_Impl {
    fn Invoke(
        &self,
        _sender: Ref<ICoreWebView2>,
        args: Ref<ICoreWebView2WebMessageReceivedEventArgs>,
    ) -> windows::core::Result<()> {
        let Some(args) = args.as_ref() else {
            return Ok(());
        };
        let Some(shared) = self.shared.upgrade() else {
            return Ok(());
        };
        let mut message =
            unsafe { read_string(|out| args.TryGetWebMessageAsString(out)) }.unwrap_or_default();
        let source = unsafe { read_string(|out| args.Source(out)) }.unwrap_or_default();
        if let Some(form) = FormCredentials::parse_bridge(&mut message, &source) {
            let _ = shared
                .borrow_mut()
                .events
                .try_send(Event::FormSubmitted(form));
        } else {
            message.zeroize();
        }
        Ok(())
    }
}

#[implement(ICoreWebView2ScriptDialogOpeningEventHandler)]
struct ScriptDialogOpening {
    shared: Weak<RefCell<Shared>>,
}
impl ICoreWebView2ScriptDialogOpeningEventHandler_Impl for ScriptDialogOpening_Impl {
    fn Invoke(
        &self,
        _sender: Ref<ICoreWebView2>,
        args: Ref<ICoreWebView2ScriptDialogOpeningEventArgs>,
    ) -> windows::core::Result<()> {
        let Some(args) = args.as_ref() else {
            return Ok(());
        };
        let Some(shared) = self.shared.upgrade() else {
            return Ok(());
        };
        let mut message = unsafe { read_string(|out| args.Message(out)) }.unwrap_or_default();
        if message.starts_with("MYXTERM_FORM_V1:") {
            let url = unsafe { read_string(|out| args.Uri(out)) }.unwrap_or_default();
            let deferral = unsafe { args.GetDeferral()? };
            if let Some(form) = FormCredentials::parse_bridge(&mut message, &url) {
                let _ = shared
                    .borrow_mut()
                    .events
                    .try_send(Event::FormSubmitted(form));
            } else {
                message.zeroize();
            }
            unsafe { deferral.Complete()? };
            return Ok(());
        }
        let mut kind = COREWEBVIEW2_SCRIPT_DIALOG_KIND(0);
        unsafe { args.Kind(&mut kind)? };
        let dialog_kind = match kind {
            COREWEBVIEW2_SCRIPT_DIALOG_KIND_ALERT => DialogKind::Alert,
            COREWEBVIEW2_SCRIPT_DIALOG_KIND_CONFIRM
            | COREWEBVIEW2_SCRIPT_DIALOG_KIND_BEFOREUNLOAD => DialogKind::Confirm,
            COREWEBVIEW2_SCRIPT_DIALOG_KIND_PROMPT => DialogKind::Prompt {
                default: policy::clean_text(
                    &unsafe { read_string(|out| args.DefaultText(out)) }.unwrap_or_default(),
                    256,
                ),
            },
            // Future dialog types never get a browser-owned window.
            _ => {
                let deferral = unsafe { args.GetDeferral()? };
                unsafe { deferral.Complete()? };
                return Ok(());
            }
        };
        let deferral = unsafe { args.GetDeferral()? };
        let mut shared = shared.borrow_mut();
        if shared.mute_dialogs {
            unsafe { deferral.Complete()? };
            return Ok(());
        }
        let id = shared.next_id;
        shared.next_id = shared.next_id.saturating_add(1);
        let text = policy::clean_text(
            &unsafe { read_string(|out| args.Message(out)) }.unwrap_or_default(),
            1024,
        );
        let origin = unsafe { read_string(|out| args.Uri(out)) }.unwrap_or_default();
        shared.pending_dialogs.insert(
            id,
            DialogPending {
                kind: dialog_kind.clone(),
                args: args.clone(),
                deferral,
            },
        );
        if shared
            .events
            .try_send(Event::Dialog {
                id,
                kind: dialog_kind,
                text,
                origin,
            })
            .is_err()
        {
            if let Some(pending) = shared.pending_dialogs.remove(&id) {
                unsafe { pending.deferral.Complete()? };
            }
        }
        Ok(())
    }
}

#[implement(ICoreWebView2PermissionRequestedEventHandler)]
struct PermissionRequested {
    shared: Weak<RefCell<Shared>>,
}
impl ICoreWebView2PermissionRequestedEventHandler_Impl for PermissionRequested_Impl {
    fn Invoke(
        &self,
        _sender: Ref<ICoreWebView2>,
        args: Ref<ICoreWebView2PermissionRequestedEventArgs>,
    ) -> windows::core::Result<()> {
        let Some(args) = args.as_ref() else {
            return Ok(());
        };
        let mut kind = COREWEBVIEW2_PERMISSION_KIND(0);
        unsafe {
            args.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY)?;
            args.PermissionKind(&mut kind)?;
        }
        let denied = match kind {
            COREWEBVIEW2_PERMISSION_KIND_CAMERA => Some(Denied::Camera),
            COREWEBVIEW2_PERMISSION_KIND_MICROPHONE => Some(Denied::Microphone),
            _ => None,
        };
        if let (Some(shared), Some(denied)) = (self.shared.upgrade(), denied) {
            let _ = shared.borrow_mut().events.try_send(Event::Denied(denied));
        }
        Ok(())
    }
}

#[implement(ICoreWebView2DownloadStartingEventHandler)]
struct DownloadStarting {
    shared: Weak<RefCell<Shared>>,
}
impl ICoreWebView2DownloadStartingEventHandler_Impl for DownloadStarting_Impl {
    fn Invoke(
        &self,
        _sender: Ref<ICoreWebView2>,
        args: Ref<ICoreWebView2DownloadStartingEventArgs>,
    ) -> windows::core::Result<()> {
        let Some(args) = args.as_ref() else {
            return Ok(());
        };
        unsafe {
            args.SetCancel(true)?;
            args.SetHandled(true)?;
        }
        let Some(shared) = self.shared.upgrade() else {
            return Ok(());
        };
        let name = unsafe {
            let operation = args.DownloadOperation()?;
            read_string(|out| operation.Uri(out)).unwrap_or_default()
        }
        .split(['?', '#'])
        .next()
        .unwrap_or_default()
        .rsplit('/')
        .next()
        .filter(|name| !name.is_empty())
        .map(|name| policy::clean_text(name, 120))
        .unwrap_or_else(|| "download".into());
        let _ = shared
            .borrow_mut()
            .events
            .try_send(Event::Download { name });
        Ok(())
    }
}

#[implement(ICoreWebView2ClientCertificateRequestedEventHandler)]
struct ClientCertificateRequested {
    shared: Weak<RefCell<Shared>>,
}
impl ICoreWebView2ClientCertificateRequestedEventHandler_Impl for ClientCertificateRequested_Impl {
    fn Invoke(
        &self,
        _sender: Ref<ICoreWebView2>,
        args: Ref<ICoreWebView2ClientCertificateRequestedEventArgs>,
    ) -> windows::core::Result<()> {
        if let Some(args) = args.as_ref() {
            unsafe {
                args.SetCancel(true)?;
                args.SetHandled(true)?;
            }
            if let Some(shared) = self.shared.upgrade() {
                let _ = shared
                    .borrow_mut()
                    .events
                    .try_send(Event::Denied(Denied::ClientCertificate));
            }
        }
        Ok(())
    }
}

#[implement(ICoreWebView2NavigationStartingEventHandler)]
struct NavigationStarting {
    shared: Weak<RefCell<Shared>>,
}
impl ICoreWebView2NavigationStartingEventHandler_Impl for NavigationStarting_Impl {
    fn Invoke(
        &self,
        _sender: Ref<ICoreWebView2>,
        args: Ref<ICoreWebView2NavigationStartingEventArgs>,
    ) -> windows::core::Result<()> {
        let args = args.ok()?;
        let Some(shared) = self.shared.upgrade() else {
            return Ok(());
        };
        let url = unsafe { read_string(|out| args.Uri(out)) }.unwrap_or_default();
        let mut shared = shared.borrow_mut();
        let user = unsafe {
            let mut value = windows::core::BOOL(0);
            args.IsUserInitiated(&mut value).is_ok() && value.as_bool()
        };
        match policy::decide(&mut shared.nav, &url, Target::Main) {
            Nav::Allow => {
                shared.active_origin = Origin::of(&url);
                shared.state.loading = true;
                shared.state.crashed = false;
            }
            Nav::Cancel(stop) => {
                unsafe {
                    args.SetCancel(true)?;
                }
                let _ = shared.events.try_send(Event::Stopped(stop));
                if user && url.starts_with("http") {
                    // The policy event remains authoritative; this only preserves the fact that the attempt came
                    // from a user gesture for future UI that may offer an explicit Open Here action.
                }
            }
        }
        Ok(())
    }
}

#[implement(ICoreWebView2NavigationCompletedEventHandler)]
struct NavigationCompleted {
    shared: Weak<RefCell<Shared>>,
}
impl ICoreWebView2NavigationCompletedEventHandler_Impl for NavigationCompleted_Impl {
    fn Invoke(
        &self,
        sender: Ref<ICoreWebView2>,
        args: Ref<ICoreWebView2NavigationCompletedEventArgs>,
    ) -> windows::core::Result<()> {
        let (Some(sender), Some(args)) = (sender.as_ref(), args.as_ref()) else {
            return Ok(());
        };
        let Some(shared) = self.shared.upgrade() else {
            return Ok(());
        };
        let success = unsafe {
            let mut value = windows::core::BOOL(0);
            args.IsSuccess(&mut value).is_ok() && value.as_bool()
        };
        let source = unsafe { read_string(|out| sender.Source(out)) }.unwrap_or_default();
        let title = unsafe { read_string(|out| sender.DocumentTitle(out)) }.unwrap_or_default();
        let (can_go_back, can_go_forward) = unsafe {
            let mut back = windows::core::BOOL(0);
            let mut forward = windows::core::BOOL(0);
            let _ = sender.CanGoBack(&mut back);
            let _ = sender.CanGoForward(&mut forward);
            (back.as_bool(), forward.as_bool())
        };
        let mut shared = shared.borrow_mut();
        shared.state.loading = false;
        shared.state.can_go_back = can_go_back;
        shared.state.can_go_forward = can_go_forward;
        shared.state.title = policy::clean_text(&title, 200);
        if success {
            let origin = Origin::of(&source);
            shared.nav.commit(origin.clone());
            shared.active_origin = origin.clone();
            shared.state.committed = Some(source);
            shared.state.posted = false;
            shared.state.commits = shared.state.commits.saturating_add(1);
            shared.state.crashed = false;
            if let Some(origin) = origin {
                shared.auth_attempts.remove(&(origin.host, origin.port));
            }
        } else {
            shared.state.crashed = true;
            let _ = shared.events.try_send(Event::Failed(LoadError {
                domain: "WebView2".into(),
                code: 1,
                text: "The page could not be loaded.".into(),
            }));
        }
        let _ = shared.events.try_send(Event::Changed);
        Ok(())
    }
}

#[implement(ICoreWebView2BasicAuthenticationRequestedEventHandler)]
struct BasicAuthentication {
    shared: Weak<RefCell<Shared>>,
}
impl ICoreWebView2BasicAuthenticationRequestedEventHandler_Impl for BasicAuthentication_Impl {
    fn Invoke(
        &self,
        _sender: Ref<ICoreWebView2>,
        args: Ref<ICoreWebView2BasicAuthenticationRequestedEventArgs>,
    ) -> windows::core::Result<()> {
        let Some(args) = args.as_ref() else {
            return Ok(());
        };
        let Some(shared) = self.shared.upgrade() else {
            return Ok(());
        };
        let uri = unsafe { read_string(|out| args.Uri(out)) }.unwrap_or_default();
        let request_origin = Origin::of(&uri);
        let mut shared = shared.borrow_mut();
        let page_origin = shared
            .active_origin
            .as_ref()
            .or(shared.nav.current.as_ref());
        let same_page = request_origin
            .as_ref()
            .zip(page_origin)
            .is_some_and(|(r, p)| r.host == p.host && r.port == p.port);
        let https = request_origin.as_ref().is_some_and(|o| o.https);
        if !same_page {
            let _ = unsafe { args.SetCancel(true) };
            let host = request_origin.map(|o| o.host).unwrap_or_default();
            let _ = shared
                .events
                .try_send(Event::SignInRefused { host, proxy: false });
            return Ok(());
        }
        let response = unsafe { args.Response()? };
        let deferral = unsafe { args.GetDeferral()? };
        let challenge = unsafe { read_string(|out| args.Challenge(out)) }.unwrap_or_default();
        let realm = policy::clean_text(parse_realm(&challenge), 256);
        let host = request_origin
            .as_ref()
            .map(|o| o.host.clone())
            .unwrap_or_default();
        let port = request_origin.as_ref().map(|o| o.port).unwrap_or(443);
        let id = shared.next_id;
        shared.next_id = shared.next_id.saturating_add(1);
        let retry = shared
            .auth_attempts
            .get(&(host.clone(), port))
            .is_some_and(|attempts| *attempts > 0);
        shared.pending_auth.insert(
            id,
            AuthPending {
                host: host.clone(),
                port,
                args: args.clone(),
                response,
                deferral,
            },
        );
        if shared
            .events
            .try_send(Event::Auth {
                id,
                host,
                port,
                realm,
                https,
                retry,
            })
            .is_err()
        {
            if let Some(pending) = shared.pending_auth.remove(&id) {
                unsafe {
                    let _ = pending.args.SetCancel(true);
                    let _ = pending.deferral.Complete();
                }
            }
        }
        Ok(())
    }
}

#[implement(ICoreWebView2ServerCertificateErrorDetectedEventHandler)]
struct CertificateError;
impl ICoreWebView2ServerCertificateErrorDetectedEventHandler_Impl for CertificateError_Impl {
    fn Invoke(
        &self,
        _sender: Ref<ICoreWebView2>,
        args: Ref<ICoreWebView2ServerCertificateErrorDetectedEventArgs>,
    ) -> windows::core::Result<()> {
        if let Some(args) = args.as_ref() {
            // Deliberately matches the user's explicit choice for web tabs: proceed through TLS without validating
            // the server certificate. HTTP-auth saving still requires a separate checkbox and successful sign-in.
            unsafe {
                args.SetAction(COREWEBVIEW2_SERVER_CERTIFICATE_ERROR_ACTION_ALWAYS_ALLOW)?;
            }
        }
        Ok(())
    }
}

fn parse_realm(challenge: &str) -> &str {
    let Some((scheme, rest)) = challenge.split_once(' ') else {
        return "";
    };
    if !scheme.eq_ignore_ascii_case("basic") {
        return "";
    }
    let Some((_, realm)) = rest.split_once("realm=") else {
        return "";
    };
    realm.trim().trim_matches('"')
}

fn wide(value: &str) -> Result<Vec<u16>, String> {
    if value.contains('\0') {
        return Err("text contains a NUL character".into());
    }
    Ok(std::ffi::OsStr::new(value)
        .encode_wide()
        .chain(Some(0))
        .collect())
}

unsafe fn read_string(
    read: impl FnOnce(*mut PWSTR) -> windows::core::Result<()>,
) -> windows::core::Result<String> {
    let mut value = PWSTR::null();
    read(&mut value)?;
    if value.is_null() {
        return Ok(String::new());
    }
    let text = unsafe { value.to_string() }?;
    unsafe {
        CoTaskMemFree(Some(value.0.cast::<c_void>()));
    }
    Ok(text)
}
