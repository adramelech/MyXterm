//! The macOS page: a `WKWebView` (a subclass that trims its context menu, refuses link previews and drags out of the
//! app) with one delegate object for navigation and UI, made through the Objective-C runtime as GPUI's `native_view`
//! example does. All of this crate's `unsafe` is here; each block says why it holds.
//!
//! WebKit is opened with `dlopen` when the first page is made, so nothing of the engine loads at start (W14).
//!
//! Rules this module keeps (code review FABLE_WEB_TAB_CODE_404):
//! - Every callback from WebKit or AppKit runs inside `catch_unwind` (M3): a panic answers WebKit's handler
//!   "cancel" and marks the page crashed; it never unwinds into Objective-C (which aborts the process).
//! - A completion handler WebKit gives us is answered exactly once: held in [`Once`] while the callback runs, then in
//!   `Shared::pending` under a process-wide id until the tab answers; never called while `pending` is borrowed.
//! - What the strip shows (the committed address, form post, loading, crashed, title, how the certificate was
//!   accepted) lives here, in `Shared::core`; events only wake the tab, which reads [`Page::state`] (M4).
//! - The server-trust check's block captures only two ids; the handler and the certificate wait in `pending` (M2).

#![allow(unsafe_code)]

use crate::policy::{self, Nav, NavState, Origin, Stop, Target, Trust};
use crate::{
    Accepted, Config, Denied, DialogAnswer, DialogKind, Event, LoadError, PageState, Probe,
};
use block2::{Block, RcBlock};
use futures_channel::mpsc;
use objc2::encode::{Encode, Encoding, RefEncode};
use objc2::rc::{Allocated, Retained};
use objc2::runtime::{AnyClass, AnyObject, Bool, ClassBuilder, Sel};
use objc2::{class, msg_send, sel};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr::{self, NonNull};
use std::rc::{Rc, Weak};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

// ------------------------------------------------------------------------------------------------- C declarations

#[repr(C)]
#[derive(Clone, Copy)]
struct CGPoint {
    x: f64,
    y: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CGSize {
    width: f64,
    height: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CGRect {
    origin: CGPoint,
    size: CGSize,
}

// SAFETY: the layouts above are CoreGraphics' (two doubles; a point and a size), with the names the runtime uses.
unsafe impl Encode for CGPoint {
    const ENCODING: Encoding = Encoding::Struct("CGPoint", &[f64::ENCODING, f64::ENCODING]);
}
// SAFETY: as above.
unsafe impl Encode for CGSize {
    const ENCODING: Encoding = Encoding::Struct("CGSize", &[f64::ENCODING, f64::ENCODING]);
}
// SAFETY: as above.
unsafe impl Encode for CGRect {
    const ENCODING: Encoding = Encoding::Struct("CGRect", &[CGPoint::ENCODING, CGSize::ENCODING]);
}

/// `SecTrustRef`'s target, so that the runtime's type checks see `^{__SecTrust=}`.
#[repr(C)]
struct SecTrust {
    _p: [u8; 0],
}
// SAFETY: an opaque CoreFoundation type, only ever used behind a pointer.
unsafe impl RefEncode for SecTrust {
    const ENCODING_REF: Encoding = Encoding::Pointer(&Encoding::Struct("__SecTrust", &[]));
}

#[repr(C)]
struct DispatchQueue {
    _p: [u8; 0],
}

type TrustCallback = Block<dyn Fn(*mut SecTrust, u8, *mut c_void)>;

#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    fn SecTrustEvaluateAsyncWithError(
        trust: *mut SecTrust,
        queue: *const DispatchQueue,
        result: *const TrustCallback,
    ) -> i32;
    fn SecTrustGetCertificateCount(trust: *mut SecTrust) -> isize;
    fn SecTrustGetCertificateAtIndex(trust: *mut SecTrust, ix: isize) -> *const c_void;
    fn SecCertificateCopyData(cert: *const c_void) -> *const c_void;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRetain(cf: *const c_void) -> *const c_void;
    fn CFRelease(cf: *const c_void);
    fn CFDataGetLength(data: *const c_void) -> isize;
    fn CFDataGetBytePtr(data: *const c_void) -> *const u8;
}

unsafe extern "C" {
    static _dispatch_main_q: DispatchQueue;
    fn dlopen(path: *const c_char, mode: c_int) -> *mut c_void;
}

const RTLD_LAZY: c_int = 0x1;

// WebKit and Foundation constants.
const POLICY_CANCEL: isize = 0;
const POLICY_ALLOW: isize = 1;
const CHALLENGE_USE: isize = 0;
const CHALLENGE_CANCEL: isize = 2;
const CHALLENGE_REJECT_SPACE: isize = 3;
/// `NSURLCredentialPersistenceForSession`: kept in the page's own in-memory store only (a non-persistent data store
/// keeps nothing on disk, W8), so a page with many resources behind one sign-in asks once (review S11).
const CREDENTIAL_FOR_SESSION: usize = 1;
const PERMISSION_DENY: isize = 2;
const UTF8: usize = 4;
/// `NSDraggingContextOutsideApplication`.
const DRAG_OUTSIDE_APP: isize = 0;

/// Page-driven notes (blocked links, refused downloads, denied permissions) per committed page: past this the page
/// can't fill the tab's queue with them (review M4).
const NOTES_PER_PAGE: u32 = 16;

// ------------------------------------------------------------------------------------------------------- helpers

/// Opens WebKit once (lazily: the first web tab, never at start).
fn webkit() -> bool {
    static OPEN: OnceLock<bool> = OnceLock::new();
    *OPEN.get_or_init(|| {
        // SAFETY: a constant, nul-terminated path to a system framework; dlopen of an already loaded image is a no-op.
        let h = unsafe {
            dlopen(
                c"/System/Library/Frameworks/WebKit.framework/WebKit".as_ptr(),
                RTLD_LAZY,
            )
        };
        !h.is_null() && AnyClass::get(c"WKWebView").is_some()
    })
}

fn wk(name: &CStr) -> Result<&'static AnyClass, String> {
    AnyClass::get(name).ok_or_else(|| format!("WebKit has no {}", name.to_string_lossy()))
}

fn ns_string(s: &str) -> Option<Retained<AnyObject>> {
    // SAFETY: NSString's initializer copies `len` bytes of UTF-8 from a live slice.
    unsafe {
        let a: Allocated<AnyObject> = msg_send![class!(NSString), alloc];
        msg_send![a, initWithBytes: s.as_ptr().cast::<c_void>(), length: s.len(), encoding: UTF8]
    }
}

/// An `NSString` (or nil) as Rust text.
///
/// # Safety
///
/// `obj` is nil or a live `NSString`.
unsafe fn string(obj: *mut AnyObject) -> String {
    if obj.is_null() {
        return String::new();
    }
    // SAFETY: `obj` is a live NSString (the caller's promise); UTF8String is valid while it lives.
    unsafe {
        let p: *const c_char = msg_send![obj, UTF8String];
        if p.is_null() {
            String::new()
        } else {
            CStr::from_ptr(p).to_string_lossy().into_owned()
        }
    }
}

/// `[url absoluteString]` of an `NSURL` (or nil).
///
/// # Safety
///
/// `url` is nil or a live `NSURL`.
unsafe fn url_text(url: *mut AnyObject) -> String {
    if url.is_null() {
        return String::new();
    }
    // SAFETY: as documented.
    unsafe { string(msg_send![url, absoluteString]) }
}

/// A message to an object whose class answers it only by forwarding (WebKit's `WKNSURLAuthenticationChallenge` wraps
/// the challenge that way), so `msg_send!`'s debug check, which looks the method up on the class, can't be used.
///
/// # Safety
///
/// `obj` is a live object that answers `sel` with no arguments and an object (or nil) result.
unsafe fn forwarded_obj(obj: *mut AnyObject, sel: Sel) -> *mut AnyObject {
    // SAFETY: objc_msgSend called through the signature of the method it reaches (the caller's promise).
    unsafe {
        let f: unsafe extern "C-unwind" fn(*mut AnyObject, Sel) -> *mut AnyObject =
            std::mem::transmute(objc2::ffi::objc_msgSend as unsafe extern "C-unwind" fn());
        f(obj, sel)
    }
}

/// As [`forwarded_obj`], for an `NSInteger` result.
///
/// # Safety
///
/// As [`forwarded_obj`], with an `NSInteger` result.
unsafe fn forwarded_int(obj: *mut AnyObject, sel: Sel) -> isize {
    // SAFETY: as above.
    unsafe {
        let f: unsafe extern "C-unwind" fn(*mut AnyObject, Sel) -> isize =
            std::mem::transmute(objc2::ffi::objc_msgSend as unsafe extern "C-unwind" fn());
        f(obj, sel)
    }
}

/// # Safety
///
/// `obj` is a live object.
unsafe fn responds(obj: *mut AnyObject, sel: Sel) -> bool {
    // SAFETY: every NSObject answers respondsToSelector:.
    unsafe { msg_send![obj, respondsToSelector: sel] }
}

/// `domain`, `code` and `localizedDescription` of an `NSError`.
///
/// # Safety
///
/// `err` is nil or a live `NSError` (a `CFErrorRef` is the same object).
unsafe fn load_error(err: *mut AnyObject) -> LoadError {
    if err.is_null() {
        return LoadError {
            domain: String::new(),
            code: 0,
            text: String::new(),
        };
    }
    // SAFETY: as documented.
    unsafe {
        let code: isize = msg_send![err, code];
        LoadError {
            domain: string(msg_send![err, domain]),
            code: code as i64,
            text: string(msg_send![err, localizedDescription]),
        }
    }
}

/// The host and port of a protection space as [`Origin`] spells them (an IPv6 literal unbracketed, IDN in punycode),
/// or `None` if the space's host isn't one an address could have (review S4).
fn space_origin(raw_host: &str, port: u16, https: bool) -> Option<(String, u16)> {
    let host = if raw_host.contains(':') && !raw_host.starts_with('[') {
        format!("[{raw_host}]")
    } else {
        raw_host.to_string()
    };
    let scheme = if https { "https" } else { "http" };
    Origin::of(&format!("{scheme}://{host}:{port}/")).map(|o| (o.host, o.port))
}

/// The origin of the frame that asked (a JavaScript dialog's `initiatedByFrame`), as `scheme://host[:port]`.
///
/// # Safety
///
/// `frame` is nil or a live `WKFrameInfo`.
unsafe fn frame_origin(frame: *mut AnyObject) -> String {
    if frame.is_null() {
        return String::new();
    }
    // SAFETY: public WebKit API on a live WKFrameInfo; the security origin lives as long as the frame info.
    unsafe {
        let request: *mut AnyObject = msg_send![frame, request];
        if request.is_null() {
            return String::new();
        }
        let url = url_text(msg_send![request, URL]);
        Origin::of(&url).map(|o| o.label()).unwrap_or_default()
    }
}

/// Runs a callback body; a panic in it never unwinds into Objective-C (review M3). `on_panic` answers whatever
/// WebKit is still waiting on; the page is then marked crashed.
fn guard(this: *mut AnyObject, body: impl FnOnce(), on_panic: impl FnOnce()) {
    if catch_unwind(AssertUnwindSafe(body)).is_err() {
        let _ = catch_unwind(AssertUnwindSafe(on_panic));
        // SAFETY: `this` is our delegate, or our web view (whose delegate is looked up), as each callback promises.
        if let Some(sh) = unsafe { shared_any(this) } {
            sh.crashed();
        }
    }
}

/// A WebKit completion handler we own (recheck R2). It is answered exactly once: [`Answer::send`] hands out the block
/// to be called at once; dropped unanswered (an early return, a panic unwinding past it, a page going away) it
/// answers "cancel". So no path destroys an unanswered handler, which WebKit treats as a fatal error.
struct Answer<F: ?Sized> {
    block: Option<RcBlock<F>>,
    cancel: fn(&RcBlock<F>),
}

impl<F: ?Sized> Answer<F> {
    fn new(block: RcBlock<F>, cancel: fn(&RcBlock<F>)) -> Self {
        Answer {
            block: Some(block),
            cancel,
        }
    }

    /// The block, now counted as answered: call it at once, with its arguments made before this.
    fn send(mut self) -> RcBlock<F> {
        match self.block.take() {
            Some(b) => b,
            // `send` consumes the owner and nothing else takes the block out.
            None => unreachable!("a handler is sent once"),
        }
    }
}

impl<F: ?Sized> Drop for Answer<F> {
    fn drop(&mut self) {
        if let Some(b) = self.block.take() {
            let cancel = self.cancel;
            let _ = catch_unwind(AssertUnwindSafe(|| cancel(&b)));
        }
    }
}

/// The handler of one callback, held for its length: taken at most once; whatever is left at the end (or after a
/// panic) answers "cancel" through [`Answer`]'s drop.
struct Once<F: ?Sized>(RefCell<Option<Answer<F>>>);

impl<F: ?Sized> Once<F> {
    fn new(b: RcBlock<F>, cancel: fn(&RcBlock<F>)) -> Self {
        Once(RefCell::new(Some(Answer::new(b, cancel))))
    }

    fn take(&self) -> Option<Answer<F>> {
        self.0.borrow_mut().take()
    }
}

fn cancel_policy(b: &RcBlock<dyn Fn(isize)>) {
    b.call((POLICY_CANCEL,));
}

fn deny_permission(b: &RcBlock<dyn Fn(isize)>) {
    b.call((PERMISSION_DENY,));
}

fn cancel_challenge(b: &RcBlock<dyn Fn(isize, *mut AnyObject)>) {
    b.call((CHALLENGE_CANCEL, ptr::null_mut()));
}

fn close_alert(b: &RcBlock<dyn Fn()>) {
    b.call(());
}

fn cancel_confirm(b: &RcBlock<dyn Fn(Bool)>) {
    b.call((Bool::NO,));
}

fn cancel_object(b: &RcBlock<dyn Fn(*mut AnyObject)>) {
    b.call((ptr::null_mut(),));
}

// ------------------------------------------------------------------------------------------------- shared state

/// Ids of waiting handlers, unique in the process: a late answer for an unloaded page can never reach a handler of
/// a newer one (review S2).
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn next_id() -> u64 {
    NEXT_ID.fetch_add(1, Ordering::Relaxed)
}

thread_local! {
    /// The live pages on this (the main) thread, by id: what the server-trust result finds its page by.
    static PAGES: RefCell<HashMap<u64, Weak<Shared>>> = RefCell::new(HashMap::new());
}

/// The certificate a server-trust check holds until it is answered; released once, on the main thread.
struct HeldTrust(*mut SecTrust);

impl Drop for HeldTrust {
    fn drop(&mut self) {
        // Null only in this file's unit tests, which never evaluate.
        if !self.0.is_null() {
            // SAFETY: retained once in `server_trust`, released once here.
            unsafe { CFRelease(self.0 as *const c_void) }
        }
    }
}

/// A completion handler WebKit is waiting on.
enum Pending {
    Alert(Answer<dyn Fn()>),
    Confirm(Answer<dyn Fn(Bool)>),
    Prompt(Answer<dyn Fn(*mut AnyObject)>),
    Auth(Answer<dyn Fn(isize, *mut AnyObject)>),
    Files(Answer<dyn Fn(*mut AnyObject)>),
    Trust(Box<TrustWait>),
}

struct TrustWait {
    handler: Answer<dyn Fn(isize, *mut AnyObject)>,
    trust: HeldTrust,
    host: String,
    port: u16,
    url: String,
    top: bool,
}

impl Pending {
    /// Answers "cancel" (each [`Answer`] does so when dropped unanswered).
    fn cancel(self) {
        drop(self);
    }
}

/// What the engine says the page is (M4): set by the callbacks, read by the tab.
#[derive(Default)]
struct Core {
    committed: Option<String>,
    posted: bool,
    loading: bool,
    crashed: bool,
    title: String,
    trust: Option<Accepted>,
    commits: u64,
}

struct Shared {
    id: u64,
    nav: RefCell<NavState>,
    pins: crate::PinFn,
    tx: RefCell<mpsc::Sender<Event>>,
    pending: RefCell<HashMap<u64, Pending>>,
    /// The top-level address being loaded and whether it is a form post.
    loading: RefCell<Option<(String, bool)>>,
    /// The web view, for reading its committed address and title in callbacks (not retained: the page owns it).
    view: Cell<*mut AnyObject>,
    core: RefCell<Core>,
    /// How each host:port's certificate was accepted on this page, for the strip (review S9).
    accepted: RefCell<HashMap<(String, u16), Accepted>>,
    /// A wake-up is queued and the tab hasn't read the state since.
    woken: Cell<bool>,
    notes_left: Cell<u32>,
    /// "Stop dialogs from this page": JavaScript dialogs are answered "cancel" until the next commit (review S8).
    mute_dialogs: Cell<bool>,
    /// A provisional top-level navigation is running (started, not yet committed or failed): only then is `loading`
    /// the page's place for a sign-in (recheck RS1; a same-document navigation or a 204 leaves `loading` behind).
    provisional: Cell<bool>,
}

impl Shared {
    fn emit(&self, ev: Event) -> bool {
        self.tx.borrow_mut().try_send(ev).is_ok()
    }

    /// Tells the tab the state changed; one wake-up waits at a time (titles and the like coalesce).
    fn wake(&self) {
        if !self.woken.get() && self.emit(Event::Changed) {
            self.woken.set(true);
        }
    }

    /// A note the page caused, within the page's budget.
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

    /// Sends an event that waits for an answer; a full queue answers "cancel" at once.
    fn ask(&self, pending: Pending, ev: impl FnOnce(u64) -> Event) {
        let id = next_id();
        self.pending.borrow_mut().insert(id, pending);
        if !self.emit(ev(id)) {
            // Out of the map first, then answered: WebKit may call back into us from inside its handler (M3).
            let p = self.pending.borrow_mut().remove(&id);
            if let Some(p) = p {
                p.cancel();
            }
        }
    }

    fn take(&self, id: u64) -> Option<Pending> {
        self.pending.borrow_mut().remove(&id)
    }

    /// The top-level origin this page is loading or showing: what a challenge must match to get a card (M5).
    fn top_origin(&self) -> Option<(String, u16)> {
        let from = |u: &str| Origin::of(u).map(|o| (o.host, o.port));
        if self.provisional.get()
            && let Some((u, _)) = self.loading.borrow().as_ref()
        {
            return from(u);
        }
        self.core.borrow().committed.as_deref().and_then(from)
    }
}

const SHARED: &CStr = c"myxterm_shared";

/// The delegate's shared state, if the page still exists.
///
/// # Safety
///
/// `this` is a live delegate of the class made by [`delegate_class`].
unsafe fn shared(this: *mut AnyObject) -> Option<Rc<Shared>> {
    // SAFETY: `this` is our delegate (the caller's promise); its ivar holds null or a pointer from `Rc::into_raw`
    // whose count the page keeps until it clears the ivar.
    unsafe {
        let ivar = delegate_class().instance_variable(SHARED)?;
        let p = *ivar.load::<*const c_void>(&*this);
        if p.is_null() {
            return None;
        }
        let p = p.cast::<Shared>();
        Rc::increment_strong_count(p);
        Some(Rc::from_raw(p))
    }
}

/// [`shared`] from either our delegate or our web view (whose navigation delegate is ours).
///
/// # Safety
///
/// `this` is a live delegate of [`delegate_class`] or a live view of [`view_class`].
unsafe fn shared_any(this: *mut AnyObject) -> Option<Rc<Shared>> {
    // SAFETY: as documented; `isKindOfClass:` tells the two apart.
    unsafe {
        if this.is_null() {
            return None;
        }
        let is_delegate: bool = msg_send![this, isKindOfClass: delegate_class()];
        if is_delegate {
            return shared(this);
        }
        let d: *mut AnyObject = msg_send![this, navigationDelegate];
        if d.is_null() {
            return None;
        }
        let ours: bool = msg_send![d, isKindOfClass: delegate_class()];
        if ours { shared(d) } else { None }
    }
}

// --------------------------------------------------------------------------------------------- delegate methods

extern "C" fn decide_action(
    this: *mut AnyObject,
    _: Sel,
    _wv: *mut AnyObject,
    action: *mut AnyObject,
    handler: *mut Block<dyn Fn(isize)>,
) {
    // SAFETY: WebKit passes a live decision handler of this type.
    let h = Once::new(unsafe { (*handler).copy() }, cancel_policy);
    let answer = |v: isize| {
        if let Some(b) = h.take() {
            b.send().call((v,));
        }
    };
    guard(
        this,
        || {
            // SAFETY: WebKit passes a live navigation action; `this` is our delegate.
            unsafe {
                let Some(sh) = shared(this) else {
                    return answer(POLICY_CANCEL);
                };
                let request: *mut AnyObject = msg_send![action, request];
                let url = url_text(msg_send![request, URL]);
                let frame: *mut AnyObject = msg_send![action, targetFrame];
                let target = if frame.is_null() {
                    // With script-opened windows off, only a user's gesture gets this far (review deviation 1).
                    Target::NewWindow { user: true }
                } else {
                    let main: bool = msg_send![frame, isMainFrame];
                    if main { Target::Main } else { Target::Frame }
                };
                // A link with `download` (macOS 11.3+): not in this step (W11).
                if responds(action, sel!(shouldPerformDownload)) {
                    let download: bool = msg_send![action, shouldPerformDownload];
                    if download {
                        answer(POLICY_CANCEL);
                        let name = url.rsplit('/').next().unwrap_or_default().to_string();
                        sh.note(Event::Download { name });
                        return;
                    }
                }
                let decision = policy::decide(&mut sh.nav.borrow_mut(), &url, target);
                match decision {
                    Nav::Allow => {
                        if target == Target::Main {
                            let method = string(msg_send![request, HTTPMethod]);
                            *sh.loading.borrow_mut() =
                                Some((url, method.eq_ignore_ascii_case("POST")));
                        }
                        answer(POLICY_ALLOW);
                    }
                    Nav::Cancel(stop) => {
                        answer(POLICY_CANCEL);
                        // A frame's refused scheme is dropped quietly; the top level and pop-ups are reported, all
                        // within the page's note budget: a page looping `location = other-host` can't fill the queue
                        // and crowd out a certificate card or a load error (recheck RS3).
                        if target != Target::Frame {
                            sh.note(Event::Stopped(stop));
                        }
                    }
                }
            }
        },
        || answer(POLICY_CANCEL),
    );
}

extern "C" fn decide_response(
    this: *mut AnyObject,
    _: Sel,
    _wv: *mut AnyObject,
    response: *mut AnyObject,
    handler: *mut Block<dyn Fn(isize)>,
) {
    // SAFETY: WebKit passes a live decision handler of this type.
    let h = Once::new(unsafe { (*handler).copy() }, cancel_policy);
    let answer = |v: isize| {
        if let Some(b) = h.take() {
            b.send().call((v,));
        }
    };
    guard(
        this,
        || {
            // SAFETY: WebKit passes a live navigation response.
            unsafe {
                let Some(sh) = shared(this) else {
                    return answer(POLICY_CANCEL);
                };
                let can_show: bool = msg_send![response, canShowMIMEType];
                let r: *mut AnyObject = msg_send![response, response];
                let mut attachment = false;
                if !r.is_null() {
                    let http: bool = msg_send![r, isKindOfClass: class!(NSHTTPURLResponse)];
                    if http && let Some(key) = ns_string("Content-Disposition") {
                        let v = string(msg_send![r, valueForHTTPHeaderField: &*key]);
                        attachment = v
                            .trim_start()
                            .to_ascii_lowercase()
                            .starts_with("attachment");
                    }
                }
                if can_show && !attachment {
                    return answer(POLICY_ALLOW);
                }
                answer(POLICY_CANCEL);
                let name = if r.is_null() {
                    String::new()
                } else {
                    string(msg_send![r, suggestedFilename])
                };
                sh.note(Event::Download { name });
            }
        },
        || answer(POLICY_CANCEL),
    );
}

extern "C" fn did_start(this: *mut AnyObject, _: Sel, _wv: *mut AnyObject, _nav: *mut AnyObject) {
    guard(
        this,
        || {
            // SAFETY: `this` is our delegate.
            if let Some(sh) = unsafe { shared(this) } {
                {
                    let mut c = sh.core.borrow_mut();
                    c.loading = true;
                    c.crashed = false;
                }
                sh.provisional.set(true);
                sh.wake();
            }
        },
        || {},
    );
}

extern "C" fn did_commit(this: *mut AnyObject, _: Sel, wv: *mut AnyObject, _nav: *mut AnyObject) {
    guard(
        this,
        || {
            // SAFETY: `this` is our delegate and `wv` the live web view it serves.
            unsafe {
                let Some(sh) = shared(this) else { return };
                sh.provisional.set(false);
                let url = url_text(msg_send![wv, URL]);
                let title = string(msg_send![wv, title]);
                let origin = Origin::of(&url);
                sh.nav.borrow_mut().commit(origin.clone());
                let posted = sh
                    .loading
                    .borrow()
                    .as_ref()
                    .is_some_and(|(u, p)| *p && *u == url);
                let trust = origin
                    .as_ref()
                    .filter(|o| o.https)
                    .and_then(|o| sh.accepted.borrow().get(&(o.host.clone(), o.port)).copied());
                {
                    let mut c = sh.core.borrow_mut();
                    c.committed = Some(url);
                    c.posted = posted;
                    c.title = title;
                    c.trust = trust;
                    c.crashed = false;
                    c.commits += 1;
                }
                sh.notes_left.set(NOTES_PER_PAGE);
                sh.mute_dialogs.set(false);
                sh.wake();
            }
        },
        || {},
    );
}

extern "C" fn did_finish(this: *mut AnyObject, _: Sel, wv: *mut AnyObject, _nav: *mut AnyObject) {
    guard(
        this,
        || {
            // SAFETY: as above.
            unsafe {
                let Some(sh) = shared(this) else { return };
                let title = string(msg_send![wv, title]);
                {
                    let mut c = sh.core.borrow_mut();
                    c.loading = false;
                    c.title = title;
                }
                *sh.loading.borrow_mut() = None;
                sh.provisional.set(false);
                sh.wake();
            }
        },
        || {},
    );
}

/// Key-value observation of the web view's `title`: the title arrives from the content process on its own, often
/// after the load finished. It only updates the state: a page changing its title a thousand times wakes the tab
/// once (M4).
extern "C" fn observe(
    this: *mut AnyObject,
    _: Sel,
    key: *mut AnyObject,
    object: *mut AnyObject,
    _change: *mut AnyObject,
    _context: *mut c_void,
) {
    guard(
        this,
        || {
            // SAFETY: KVO passes the key path (an NSString) and the observed web view.
            unsafe {
                let Some(sh) = shared(this) else { return };
                if string(key) == "title" && !object.is_null() {
                    let title = string(msg_send![object, title]);
                    sh.core.borrow_mut().title = title;
                    sh.wake();
                }
            }
        },
        || {},
    );
}

extern "C" fn did_fail(
    this: *mut AnyObject,
    _: Sel,
    _wv: *mut AnyObject,
    _nav: *mut AnyObject,
    err: *mut AnyObject,
) {
    guard(
        this,
        || {
            // SAFETY: WebKit passes a live NSError.
            unsafe {
                let Some(sh) = shared(this) else { return };
                sh.core.borrow_mut().loading = false;
                *sh.loading.borrow_mut() = None;
                sh.provisional.set(false);
                sh.emit(Event::Failed(load_error(err)));
                sh.wake();
            }
        },
        || {},
    );
}

extern "C" fn did_terminate(this: *mut AnyObject, _: Sel, _wv: *mut AnyObject) {
    guard(
        this,
        || {
            // SAFETY: `this` is our delegate.
            if let Some(sh) = unsafe { shared(this) } {
                sh.crashed();
            }
        },
        || {},
    );
}

extern "C" fn challenge(
    this: *mut AnyObject,
    _: Sel,
    _wv: *mut AnyObject,
    ch: *mut AnyObject,
    handler: *mut Block<dyn Fn(isize, *mut AnyObject)>,
) {
    // SAFETY: WebKit passes a completion handler of this type.
    let h = Once::new(unsafe { (*handler).copy() }, cancel_challenge);
    let cancel = || {
        if let Some(b) = h.take() {
            b.send().call((CHALLENGE_CANCEL, ptr::null_mut()));
        }
    };
    guard(
        this,
        || {
            // SAFETY: WebKit passes a live NSURLAuthenticationChallenge.
            unsafe { challenge_body(this, ch, &h) }
        },
        cancel,
    );
}

/// # Safety
///
/// `this` is our delegate; `ch` a live authentication challenge.
unsafe fn challenge_body(
    this: *mut AnyObject,
    ch: *mut AnyObject,
    h: &Once<dyn Fn(isize, *mut AnyObject)>,
) {
    let answer = |v: isize| {
        if let Some(b) = h.take() {
            b.send().call((v, ptr::null_mut()));
        }
    };
    // SAFETY: as documented; every selector is public Foundation API on the challenge's protection space.
    unsafe {
        let Some(sh) = shared(this) else {
            return answer(CHALLENGE_CANCEL);
        };
        let space = forwarded_obj(ch, sel!(protectionSpace));
        if space.is_null() {
            return answer(CHALLENGE_CANCEL);
        }
        let method = string(msg_send![space, authenticationMethod]);
        let raw_host = string(msg_send![space, host]);
        let port: isize = msg_send![space, port];
        let protocol = string(msg_send![space, protocol]);
        let https = protocol.eq_ignore_ascii_case("https");
        let port = u16::try_from(port)
            .ok()
            .filter(|p| *p != 0)
            .unwrap_or(if https { 443 } else { 80 });
        let (host, port) = space_origin(&raw_host, port, https).unwrap_or((raw_host, port));
        // M5, S5: a card only for the top-level page's own host and port.
        let top = policy::same_place(sh.top_origin().as_ref(), &host, port);
        match method.as_str() {
            "NSURLAuthenticationMethodServerTrust" => {
                let trust: *mut SecTrust = msg_send![space, serverTrust];
                // No trust object: the handler left in `h` answers "cancel" when the callback ends.
                if !trust.is_null()
                    && let Some(handler) = h.take()
                {
                    server_trust(&sh, trust, host, port, top, handler);
                }
            }
            "NSURLAuthenticationMethodHTTPBasic"
            | "NSURLAuthenticationMethodHTTPDigest"
            | "NSURLAuthenticationMethodNTLM"
            | "NSURLAuthenticationMethodDefault" => {
                let proxy: bool = msg_send![space, isProxy];
                if !policy::sign_in_card(top, proxy) {
                    answer(CHALLENGE_CANCEL);
                    sh.note(Event::SignInRefused { host, proxy });
                    return;
                }
                let Some(handler) = h.take() else { return };
                let realm = string(msg_send![space, realm]);
                let failures = forwarded_int(ch, sel!(previousFailureCount));
                sh.ask(Pending::Auth(handler), |id| Event::Auth {
                    id,
                    host,
                    port,
                    realm,
                    https,
                    retry: failures > 0,
                });
            }
            "NSURLAuthenticationMethodClientCertificate" => {
                answer(CHALLENGE_REJECT_SPACE);
                sh.note(Event::Denied(Denied::ClientCertificate));
            }
            "NSURLAuthenticationMethodNegotiate" => {
                answer(CHALLENGE_REJECT_SPACE);
                sh.note(Event::Denied(Denied::Negotiate));
            }
            _ => answer(CHALLENGE_CANCEL),
        }
    }
}

/// What a server-trust result carries: plain data only.
struct TrustResult {
    page: u64,
    id: u64,
    ok: bool,
    der: Option<Vec<u8>>,
    reason: String,
}

/// The server-trust challenge (W4): the system evaluates (off the main thread, calling back on it); a certificate the
/// system doesn't trust meets the pin of this host:port. WebKit's handler, the certificate and the host wait in
/// `pending` under an id (M2).
fn server_trust(
    sh: &Rc<Shared>,
    trust: *mut SecTrust,
    host: String,
    port: u16,
    top: bool,
    handler: Answer<dyn Fn(isize, *mut AnyObject)>,
) {
    let url = sh
        .loading
        .borrow()
        .as_ref()
        .map(|(u, _)| u.clone())
        .unwrap_or_default();
    // SAFETY: the challenge's trust is live for this call; retained here, released once by `HeldTrust`.
    let held = unsafe {
        CFRetain(trust as *const c_void);
        HeldTrust(trust)
    };
    let id = next_id();
    sh.pending.borrow_mut().insert(
        id,
        Pending::Trust(Box::new(TrustWait {
            handler,
            trust: held,
            host,
            port,
            url,
            top,
        })),
    );
    let page = sh.id;
    // The system calls back on the queue the evaluation was started from (it must be the same queue), here the main
    // one. The block captures two integers: wherever the system drops its copy, nothing else is freed there; the
    // handler, the certificate and the host are found again by id.
    let done = RcBlock::new(move |trust: *mut SecTrust, ok: u8, err: *mut c_void| {
        let answered = catch_unwind(AssertUnwindSafe(|| {
            // SAFETY: the system passes the trust it evaluated (alive for this call) and a CFError (an NSError) or
            // null.
            let (der, reason) = unsafe {
                (
                    if ok != 0 { None } else { leaf(trust) },
                    load_error(err.cast()).text,
                )
            };
            trust_answer(TrustResult {
                page,
                id,
                ok: ok != 0,
                der,
                reason,
            });
        }));
        if answered.is_err() {
            // The handler was already answered "cancel" by its owner's drop; the page says it broke (as `guard`).
            let page = PAGES.with(|p| p.borrow().get(&page).and_then(Weak::upgrade));
            if let Some(sh) = page {
                let _ = catch_unwind(AssertUnwindSafe(|| sh.crashed()));
            }
        }
    });
    // SAFETY: on the main thread (pages exist only there), with the main queue as the callback queue; the trust is
    // retained (above); the block is copied by the call.
    let status =
        unsafe { SecTrustEvaluateAsyncWithError(trust, &raw const _dispatch_main_q, &*done) };
    if status != 0 {
        // Not evaluated: nothing is trusted. The waiting handler is cancelled here, once; if the system calls the
        // block anyway, it finds nothing under `id`.
        let p = sh.take(id);
        if let Some(p) = p {
            let top = matches!(&p, Pending::Trust(t) if t.top);
            p.cancel();
            if top {
                sh.emit(Event::Failed(LoadError {
                    domain: "MyXterm".into(),
                    code: i64::from(status),
                    text: "The certificate couldn't be checked.".into(),
                }));
            }
        }
    }
}

/// On the main thread: the verdict on one server-trust check.
fn trust_answer(r: TrustResult) {
    let Some(sh) = PAGES.with(|p| p.borrow().get(&r.page).and_then(Weak::upgrade)) else {
        return;
    };
    let Some(Pending::Trust(t)) = sh.take(r.id) else {
        return;
    };
    // From here on `handler` answers "cancel" if anything below returns or panics before it is sent (R2).
    let TrustWait {
        handler,
        trust,
        host,
        port,
        url,
        top,
    } = *t;
    let (how, refused) = match (r.ok, r.der) {
        (true, _) => (Some(Accepted::System), None),
        // No certificate to show: refused, and said plainly (never a "changed" card with nothing in it: M2).
        (false, None) => (None, None),
        (false, Some(der)) => {
            let verdict = policy::trust((sh.pins)(&host, port), &policy::sha256(&der));
            if verdict == Trust::Accept {
                (Some(Accepted::Pinned), None)
            } else {
                (None, Some((der, verdict)))
            }
        }
    };
    if let Some(how) = how {
        // SAFETY: the held trust is live; NSURLCredential copies what it needs.
        unsafe {
            let cred: *mut AnyObject =
                msg_send![class!(NSURLCredential), credentialForTrust: trust.0];
            handler.send().call((CHALLENGE_USE, cred));
        }
        sh.accepted.borrow_mut().insert((host, port), how);
        return;
    }
    drop(handler);
    match refused {
        None if top => {
            sh.emit(Event::Failed(LoadError {
                domain: "MyXterm".into(),
                code: 0,
                text: r.reason,
            }));
        }
        None => {}
        Some((der, verdict)) if top => {
            sh.emit(Event::Certificate {
                host,
                port,
                url,
                der,
                trust: verdict,
                reason: r.reason,
                why: None,
            });
        }
        Some(_) => sh.note(Event::SubresourceCertificate { host }),
    }
}

/// The leaf certificate's DER.
///
/// # Safety
///
/// `trust` is a live `SecTrustRef`.
unsafe fn leaf(trust: *mut SecTrust) -> Option<Vec<u8>> {
    // SAFETY: as documented; the copied data is released here.
    unsafe {
        if trust.is_null() || SecTrustGetCertificateCount(trust) < 1 {
            return None;
        }
        let cert = SecTrustGetCertificateAtIndex(trust, 0);
        if cert.is_null() {
            return None;
        }
        let data = SecCertificateCopyData(cert);
        if data.is_null() {
            return None;
        }
        let len = usize::try_from(CFDataGetLength(data)).unwrap_or(0);
        let p = CFDataGetBytePtr(data);
        let out = if p.is_null() {
            Vec::new()
        } else {
            std::slice::from_raw_parts(p, len).to_vec()
        };
        CFRelease(data);
        Some(out)
    }
}

extern "C" fn create_window(
    this: *mut AnyObject,
    _: Sel,
    _wv: *mut AnyObject,
    _config: *mut AnyObject,
    action: *mut AnyObject,
    _features: *mut AnyObject,
) -> *mut AnyObject {
    guard(
        this,
        || {
            // SAFETY: WebKit passes a live navigation action. Returning nil opens nothing.
            unsafe {
                let Some(sh) = shared(this) else { return };
                let request: *mut AnyObject = msg_send![action, request];
                let url = url_text(msg_send![request, URL]);
                // With script-opened windows off, WebKit asks only for a user's gesture: a link with a target, or a
                // click handler's window.open (review deviation 1). Each is offered, never opened.
                let decision = policy::decide(
                    &mut sh.nav.borrow_mut(),
                    &url,
                    Target::NewWindow { user: true },
                );
                if let Nav::Cancel(stop @ Stop::NewWindow { .. }) = decision {
                    sh.note(Event::Stopped(stop));
                }
            }
        },
        || {},
    );
    ptr::null_mut()
}

/// A JavaScript dialog: waits for the tab, unless dialogs from this page were stopped (S8).
fn dialog<F: ?Sized>(
    this: *mut AnyObject,
    h: &Once<F>,
    make: impl FnOnce(Answer<F>) -> Pending,
    kind: DialogKind,
    text: String,
    origin: String,
) {
    // SAFETY: `this` is our delegate.
    let Some(sh) = (unsafe { shared(this) }) else {
        // The handler left in `h` answers "cancel" when the callback ends.
        return;
    };
    if sh.mute_dialogs.get() {
        return;
    }
    let Some(b) = h.take() else { return };
    sh.ask(make(b), |id| Event::Dialog {
        id,
        kind,
        text,
        origin,
    });
}

extern "C" fn js_alert(
    this: *mut AnyObject,
    _: Sel,
    _wv: *mut AnyObject,
    message: *mut AnyObject,
    frame: *mut AnyObject,
    handler: *mut Block<dyn Fn()>,
) {
    // SAFETY: WebKit passes a handler of this type.
    let h = Once::new(unsafe { (*handler).copy() }, close_alert);
    guard(
        this,
        || {
            // SAFETY: WebKit passes a live NSString and frame info.
            let (text, origin) = unsafe { (string(message), frame_origin(frame)) };
            dialog(this, &h, Pending::Alert, DialogKind::Alert, text, origin);
        },
        || {
            if let Some(b) = h.take() {
                b.send().call(());
            }
        },
    );
}

extern "C" fn js_confirm(
    this: *mut AnyObject,
    _: Sel,
    _wv: *mut AnyObject,
    message: *mut AnyObject,
    frame: *mut AnyObject,
    handler: *mut Block<dyn Fn(Bool)>,
) {
    // SAFETY: as above.
    let h = Once::new(unsafe { (*handler).copy() }, cancel_confirm);
    guard(
        this,
        || {
            // SAFETY: as above.
            let (text, origin) = unsafe { (string(message), frame_origin(frame)) };
            dialog(
                this,
                &h,
                Pending::Confirm,
                DialogKind::Confirm,
                text,
                origin,
            );
        },
        || {
            if let Some(b) = h.take() {
                b.send().call((Bool::NO,));
            }
        },
    );
}

extern "C" fn js_prompt(
    this: *mut AnyObject,
    _: Sel,
    _wv: *mut AnyObject,
    prompt: *mut AnyObject,
    default: *mut AnyObject,
    frame: *mut AnyObject,
    handler: *mut Block<dyn Fn(*mut AnyObject)>,
) {
    // SAFETY: as above.
    let h = Once::new(unsafe { (*handler).copy() }, cancel_object);
    guard(
        this,
        || {
            // SAFETY: as above.
            let (text, default, origin) =
                unsafe { (string(prompt), string(default), frame_origin(frame)) };
            dialog(
                this,
                &h,
                Pending::Prompt,
                DialogKind::Prompt { default },
                text,
                origin,
            );
        },
        || {
            if let Some(b) = h.take() {
                b.send().call((ptr::null_mut(),));
            }
        },
    );
}

extern "C" fn open_panel(
    this: *mut AnyObject,
    _: Sel,
    _wv: *mut AnyObject,
    params: *mut AnyObject,
    _frame: *mut AnyObject,
    handler: *mut Block<dyn Fn(*mut AnyObject)>,
) {
    // SAFETY: WebKit passes a handler of this type.
    let h = Once::new(unsafe { (*handler).copy() }, cancel_object);
    let cancel = || {
        if let Some(b) = h.take() {
            b.send().call((ptr::null_mut(),));
        }
    };
    guard(
        this,
        || {
            // SAFETY: WebKit passes live open-panel parameters; `this` is our delegate.
            unsafe {
                let Some(sh) = shared(this) else {
                    return cancel();
                };
                let multiple: bool = msg_send![params, allowsMultipleSelection];
                if let Some(b) = h.take() {
                    sh.ask(Pending::Files(b), |id| Event::Files { id, multiple });
                }
            }
        },
        cancel,
    );
}

extern "C" fn media_permission(
    this: *mut AnyObject,
    _: Sel,
    _wv: *mut AnyObject,
    _origin: *mut AnyObject,
    _frame: *mut AnyObject,
    kind: isize,
    handler: *mut Block<dyn Fn(isize)>,
) {
    // SAFETY: WebKit passes a decision handler of this type.
    let h = Once::new(unsafe { (*handler).copy() }, deny_permission);
    let deny = || {
        if let Some(b) = h.take() {
            b.send().call((PERMISSION_DENY,));
        }
    };
    guard(
        this,
        || {
            deny();
            // SAFETY: `this` is our delegate.
            if let Some(sh) = unsafe { shared(this) } {
                sh.note(Event::Denied(if kind == 1 {
                    Denied::Microphone
                } else {
                    Denied::Camera
                }));
            }
        },
        deny,
    );
}

// ------------------------------------------------------------------------------------------------- the view class

/// `WKWebView`, the class our view subclasses: "super" calls go here, never to a class read from the instance, which
/// key-value observation replaces with its own subclass (review M1: that recursed until the stack ran out).
fn wk_web_view() -> Option<&'static AnyClass> {
    AnyClass::get(c"WKWebView")
}

/// The context menu keeps copy, paste and following a link in this tab; everything that would leave the tab or start
/// another program goes (open in a new window, download, search the web, look up, share, services, inspect, reload,
/// back and forward: our toolbar has those).
extern "C" fn will_open_menu(
    this: *mut AnyObject,
    _: Sel,
    menu: *mut AnyObject,
    event: *mut AnyObject,
) {
    guard(
        this,
        || {
            // SAFETY: AppKit passes the live menu about to open; `this` is our WKWebView subclass, whose static
            // superclass WKWebView implements this method.
            unsafe {
                if let Some(sup) = wk_web_view() {
                    let _: () = msg_send![super(&*this, sup), willOpenMenu: menu, withEvent: event];
                }
                trim_menu(menu);
            }
        },
        || {},
    );
}

/// # Safety
///
/// `menu` is nil or a live `NSMenu`.
unsafe fn trim_menu(menu: *mut AnyObject) {
    const KEEP_IDS: &[&str] = &[
        "WKMenuItemIdentifierCopy",
        "WKMenuItemIdentifierCopyImage",
        "WKMenuItemIdentifierCopyLink",
        "WKMenuItemIdentifierCopyMediaLink",
        "WKMenuItemIdentifierPaste",
        "WKMenuItemIdentifierOpenLink",
    ];
    const KEEP_ACTIONS: &[&str] = &[
        "cut:",
        "copy:",
        "paste:",
        "pasteAsPlainText:",
        "selectAll:",
        "undo:",
        "redo:",
        "delete:",
    ];
    if menu.is_null() {
        return;
    }
    // SAFETY: public AppKit API on a live menu and its items.
    unsafe {
        let items: *mut AnyObject = msg_send![menu, itemArray];
        let n: usize = msg_send![items, count];
        for i in 0..n {
            let item: *mut AnyObject = msg_send![items, objectAtIndex: i];
            let sep: bool = msg_send![item, isSeparatorItem];
            if sep {
                continue;
            }
            let id = string(msg_send![item, identifier]);
            let action: Option<Sel> = msg_send![item, action];
            let has_sub: bool = msg_send![item, hasSubmenu];
            let keep = !has_sub
                && (KEEP_IDS.contains(&id.as_str())
                    || action.is_some_and(|a| {
                        a.name().to_str().is_ok_and(|n| KEEP_ACTIONS.contains(&n))
                    }));
            if !keep {
                let _: () = msg_send![menu, removeItem: item];
            }
        }
        // No separator first, last or twice.
        let items: *mut AnyObject = msg_send![menu, itemArray];
        let n: usize = msg_send![items, count];
        let mut last_sep = true;
        let mut drop = Vec::new();
        for i in 0..n {
            let item: *mut AnyObject = msg_send![items, objectAtIndex: i];
            let sep: bool = msg_send![item, isSeparatorItem];
            if sep && last_sep {
                drop.push(item);
            }
            last_sep = sep;
        }
        if n > 0 {
            let item: *mut AnyObject = msg_send![items, objectAtIndex: n - 1];
            let sep: bool = msg_send![item, isSeparatorItem];
            if sep && !drop.contains(&item) {
                drop.push(item);
            }
        }
        for item in drop {
            let _: () = msg_send![menu, removeItem: item];
        }
    }
}

/// Look Up (three-finger tap) would send the page's text to a system service and can open a link preview: nothing.
extern "C" fn quick_look(_this: *mut AnyObject, _: Sel, _event: *mut AnyObject) {}

/// A drag out of the page to Finder or another app would write a file or hand a link to another program (review,
/// deviation 4): only drags inside MyXterm keep the engine's operations.
extern "C" fn drag_mask(
    this: *mut AnyObject,
    _: Sel,
    session: *mut AnyObject,
    context: isize,
) -> usize {
    let mut out = 0usize;
    guard(
        this,
        || {
            if context == DRAG_OUTSIDE_APP {
                return;
            }
            // SAFETY: the method exists on WKWebView (checked when the class was made); `this` is our subclass.
            unsafe {
                if let Some(sup) = wk_web_view() {
                    out = msg_send![
                        super(&*this, sup),
                        draggingSession: session,
                        sourceOperationMaskForDraggingContext: context
                    ];
                }
            }
        },
        || {},
    );
    out
}

/// After AppKit puts the view in a window, the engine may add its immediate-action (force click) recognizer again:
/// it goes (M9).
extern "C" fn did_move_to_window(this: *mut AnyObject, _: Sel) {
    guard(
        this,
        || {
            // SAFETY: WKWebView implements viewDidMoveToWindow (it is NSView API); `this` is our subclass.
            unsafe {
                if let Some(sup) = wk_web_view() {
                    let _: () = msg_send![super(&*this, sup), viewDidMoveToWindow];
                }
                no_previews(this);
            }
        },
        || {},
    );
}

/// Is this one of the recognizers of a force click? AppKit's class for them is in no public header.
///
/// # Safety
///
/// `g` is a live gesture recognizer, on the main thread.
#[cfg(not(feature = "public-api-only"))]
unsafe fn is_force_click(g: *mut AnyObject) -> bool {
    AnyClass::get(c"NSImmediateActionGestureRecognizer")
        // SAFETY: NSObject's own question to a live object.
        .is_some_and(|cls| unsafe { msg_send![g, isKindOfClass: cls] })
}

/// The same for a program that must not name a private class: every recognizer that is none of the documented kinds.
/// WebKit adds no other undocumented one (tests/engine.rs counts what is left).
///
/// # Safety
///
/// `g` is a live gesture recognizer, on the main thread.
#[cfg(feature = "public-api-only")]
unsafe fn is_force_click(g: *mut AnyObject) -> bool {
    let known = [
        class!(NSClickGestureRecognizer),
        class!(NSMagnificationGestureRecognizer),
        class!(NSPanGestureRecognizer),
        class!(NSPressGestureRecognizer),
        class!(NSRotationGestureRecognizer),
    ];
    // SAFETY: NSObject's own question to a live object.
    (known.iter()).all(|cls| unsafe { !msg_send![g, isKindOfClass: *cls] })
}

/// Link previews off, and no immediate-action recognizer left on the view (force click, Look Up: M9).
///
/// # Safety
///
/// `view` is a live web view of [`view_class`], on the main thread.
unsafe fn no_previews(view: *mut AnyObject) {
    // SAFETY: public WebKit/AppKit API on a live view.
    unsafe {
        let _: () = msg_send![view, setAllowsLinkPreview: false];
        let list: *mut AnyObject = msg_send![view, gestureRecognizers];
        if list.is_null() {
            return;
        }
        let n: usize = msg_send![list, count];
        let found: Vec<*mut AnyObject> = (0..n)
            .map(|i| msg_send![list, objectAtIndex: i])
            .filter(|g: &*mut AnyObject| is_force_click(*g))
            .collect();
        // Removed after the walk: the view's own array isn't changed while it is read.
        for g in found {
            let _: () = msg_send![view, removeGestureRecognizer: g];
        }
    }
}

// --------------------------------------------------------------------------------------------------- classes

fn delegate_class() -> &'static AnyClass {
    static CLASS: OnceLock<&'static AnyClass> = OnceLock::new();
    CLASS.get_or_init(|| {
        let mut b = ClassBuilder::new(c"MyXtermWebDelegate", class!(NSObject))
            .expect("the class is only registered here");
        b.add_ivar::<*const c_void>(SHARED);
        // SAFETY: each function's signature matches the WebKit delegate method of its selector (objects and blocks as
        // pointers, NSInteger as isize, BOOL as bool/Bool).
        unsafe {
            b.add_method(
                sel!(webView:decidePolicyForNavigationAction:decisionHandler:),
                decide_action as extern "C" fn(_, _, _, _, _),
            );
            b.add_method(
                sel!(webView:decidePolicyForNavigationResponse:decisionHandler:),
                decide_response as extern "C" fn(_, _, _, _, _),
            );
            b.add_method(
                sel!(webView:didStartProvisionalNavigation:),
                did_start as extern "C" fn(_, _, _, _),
            );
            b.add_method(sel!(webView:didCommitNavigation:), did_commit as extern "C" fn(_, _, _, _));
            b.add_method(sel!(webView:didFinishNavigation:), did_finish as extern "C" fn(_, _, _, _));
            b.add_method(
                sel!(webView:didFailProvisionalNavigation:withError:),
                did_fail as extern "C" fn(_, _, _, _, _),
            );
            b.add_method(
                sel!(webView:didFailNavigation:withError:),
                did_fail as extern "C" fn(_, _, _, _, _),
            );
            b.add_method(
                sel!(webView:didReceiveAuthenticationChallenge:completionHandler:),
                challenge as extern "C" fn(_, _, _, _, _),
            );
            b.add_method(
                sel!(observeValueForKeyPath:ofObject:change:context:),
                observe as extern "C" fn(_, _, _, _, _, _),
            );
            b.add_method(
                sel!(webViewWebContentProcessDidTerminate:),
                did_terminate as extern "C" fn(_, _, _),
            );
            b.add_method(
                sel!(webView:createWebViewWithConfiguration:forNavigationAction:windowFeatures:),
                create_window as extern "C" fn(_, _, _, _, _, _) -> _,
            );
            b.add_method(
                sel!(webView:runJavaScriptAlertPanelWithMessage:initiatedByFrame:completionHandler:),
                js_alert as extern "C" fn(_, _, _, _, _, _),
            );
            b.add_method(
                sel!(webView:runJavaScriptConfirmPanelWithMessage:initiatedByFrame:completionHandler:),
                js_confirm as extern "C" fn(_, _, _, _, _, _),
            );
            b.add_method(
                sel!(webView:runJavaScriptTextInputPanelWithPrompt:defaultText:initiatedByFrame:completionHandler:),
                js_prompt as extern "C" fn(_, _, _, _, _, _, _),
            );
            b.add_method(
                sel!(webView:runOpenPanelWithParameters:initiatedByFrame:completionHandler:),
                open_panel as extern "C" fn(_, _, _, _, _, _),
            );
            b.add_method(
                sel!(webView:requestMediaCapturePermissionForOrigin:initiatedByFrame:type:decisionHandler:),
                media_permission as extern "C" fn(_, _, _, _, _, _, _),
            );
        }
        b.register()
    })
}

fn view_class() -> Result<&'static AnyClass, String> {
    static CLASS: OnceLock<Option<&'static AnyClass>> = OnceLock::new();
    CLASS
        .get_or_init(|| {
            let sup = wk_web_view()?;
            let mut b = ClassBuilder::new(c"MyXtermWKWebView", sup)?;
            // SAFETY: each signature matches the NSView / NSDraggingSource method of its selector.
            unsafe {
                b.add_method(
                    sel!(willOpenMenu:withEvent:),
                    will_open_menu as extern "C" fn(_, _, _, _),
                );
                b.add_method(
                    sel!(quickLookWithEvent:),
                    quick_look as extern "C" fn(_, _, _),
                );
                b.add_method(
                    sel!(viewDidMoveToWindow),
                    did_move_to_window as extern "C" fn(_, _),
                );
                let drag = sel!(draggingSession:sourceOperationMaskForDraggingContext:);
                let wk_drags: bool = msg_send![sup, instancesRespondToSelector: drag];
                if wk_drags {
                    b.add_method(drag, drag_mask as extern "C" fn(_, _, _, _) -> _);
                }
            }
            Some(b.register())
        })
        .ok_or_else(|| "WKWebView can't be subclassed".to_string())
}

// ------------------------------------------------------------------------------------------------------ the page

pub(crate) struct Page {
    view: Retained<AnyObject>,
    delegate: Retained<AnyObject>,
    shared: Rc<Shared>,
    attached: Cell<bool>,
}

impl Page {
    pub(crate) fn new(config: Config, tx: mpsc::Sender<Event>) -> Result<Page, String> {
        // SAFETY: NSThread answers isMainThread from any thread.
        let main: bool = unsafe { msg_send![class!(NSThread), isMainThread] };
        if !main {
            return Err("a web page can only be made on the main thread".into());
        }
        if !webkit() {
            return Err("WebKit couldn't be loaded".into());
        }
        let shared = Rc::new(Shared {
            id: next_id(),
            nav: RefCell::new(NavState::new(config.home)),
            pins: config.pins,
            tx: RefCell::new(tx),
            pending: RefCell::new(HashMap::new()),
            loading: RefCell::new(None),
            view: Cell::new(ptr::null_mut()),
            core: RefCell::new(Core::default()),
            accepted: RefCell::new(HashMap::new()),
            woken: Cell::new(false),
            notes_left: Cell::new(NOTES_PER_PAGE),
            mute_dialogs: Cell::new(false),
            provisional: Cell::new(false),
        });
        let cfg_class = wk(c"WKWebViewConfiguration")?;
        let store_class = wk(c"WKWebsiteDataStore")?;
        let view_class = view_class()?;
        // SAFETY: on the main thread (checked above), with WebKit loaded; every selector is public WebKit/AppKit API
        // of the class it is sent to, guarded by respondsToSelector: where it is newer than macOS 11.
        unsafe {
            let config: Retained<AnyObject> = msg_send![cfg_class, new];
            // W8: nothing of this page reaches the disk, and no two pages share cookies.
            let store: Retained<AnyObject> = msg_send![store_class, nonPersistentDataStore];
            let _: () = msg_send![&*config, setWebsiteDataStore: &*store];
            // S14: no AirPlay of page media (a system picker and another device).
            if responds(
                Retained::as_ptr(&config).cast_mut(),
                sel!(setAllowsAirPlayForMediaPlayback:),
            ) {
                let _: () = msg_send![&*config, setAllowsAirPlayForMediaPlayback: false];
            }
            let prefs: *mut AnyObject = msg_send![&*config, preferences];
            let _: () = msg_send![prefs, setJavaScriptCanOpenWindowsAutomatically: false];
            // W10: no Safe Browsing lookups from a device-admin tool (docs/security/THREAT_MODEL.md, Privacy).
            if responds(prefs, sel!(setFraudulentWebsiteWarningEnabled:)) {
                let _: () = msg_send![prefs, setFraudulentWebsiteWarningEnabled: false];
            }
            let rect = CGRect {
                origin: CGPoint { x: 0.0, y: 0.0 },
                size: CGSize {
                    width: 0.0,
                    height: 0.0,
                },
            };
            let a: Allocated<AnyObject> = msg_send![view_class, alloc];
            let view: Option<Retained<AnyObject>> =
                msg_send![a, initWithFrame: rect, configuration: &*config];
            let view = view.ok_or("WKWebView couldn't be made")?;
            let vp = Retained::as_ptr(&view).cast_mut();
            // W13: no back/forward by trackpad swipe; zoom is ours, not pinch.
            let _: () = msg_send![vp, setAllowsBackForwardNavigationGestures: false];
            let _: () = msg_send![vp, setAllowsMagnification: false];
            // M9: no force-click link preview (it loads outside our policy and can hand the link to a browser).
            no_previews(vp);
            // W2: the inspector stays closed (macOS 13.3+; it is off by default before).
            if responds(vp, sel!(setInspectable:)) {
                let _: () = msg_send![vp, setInspectable: false];
            }
            let a: Allocated<AnyObject> = msg_send![delegate_class(), alloc];
            let delegate: Retained<AnyObject> = msg_send![a, init];
            let dp = Retained::as_ptr(&delegate).cast_mut();
            if let Some(ivar) = delegate_class().instance_variable(SHARED) {
                ivar.load_ptr::<*const c_void>(&*dp)
                    .write(Rc::into_raw(shared.clone()).cast());
            }
            let _: () = msg_send![vp, setNavigationDelegate: dp];
            let _: () = msg_send![vp, setUIDelegate: dp];
            if let Some(key) = ns_string("title") {
                let _: () = msg_send![
                    vp,
                    addObserver: dp,
                    forKeyPath: &*key,
                    options: 1usize,
                    context: ptr::null_mut::<c_void>()
                ];
            }
            shared.view.set(vp);
            PAGES.with(|p| p.borrow_mut().insert(shared.id, Rc::downgrade(&shared)));
            Ok(Page {
                view,
                delegate,
                shared,
                attached: Cell::new(false),
            })
        }
    }

    fn vp(&self) -> *mut AnyObject {
        Retained::as_ptr(&self.view).cast_mut()
    }

    pub(crate) fn attach(
        &self,
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) -> Result<gpui::NativeView, String> {
        if self.attached.replace(true) {
            return Err("the page is already shown".into());
        }
        // SAFETY: a live WKWebView made by this page and never put in a view hierarchy; GPUI retains it and owns its
        // frame, visibility and order from now on (we never touch those).
        unsafe { gpui::NativeView::new(NonNull::from(&*self.view).cast(), window, cx) }
            .map_err(|e| e.to_string())
    }

    pub(crate) fn load(&self, url: &str) {
        self.shared.nav.borrow_mut().once = Some(url.to_string());
        // SAFETY: main thread; public Foundation/WebKit API on live objects.
        unsafe {
            let Some(s) = ns_string(url) else { return };
            let u: *mut AnyObject = msg_send![class!(NSURL), URLWithString: &*s];
            if u.is_null() {
                return;
            }
            let req: *mut AnyObject = msg_send![class!(NSURLRequest), requestWithURL: u];
            let _: *mut AnyObject = msg_send![self.vp(), loadRequest: req];
        }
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
        // SAFETY: main thread; public WebKit API.
        unsafe {
            let _: *mut AnyObject = msg_send![self.vp(), goBack];
        }
    }

    pub(crate) fn forward(&self) {
        // SAFETY: as above.
        unsafe {
            let _: *mut AnyObject = msg_send![self.vp(), goForward];
        }
    }

    pub(crate) fn reload(&self) {
        // SAFETY: as above.
        unsafe {
            let _: *mut AnyObject = msg_send![self.vp(), reload];
        }
    }

    pub(crate) fn stop(&self) {
        // SAFETY: as above.
        unsafe {
            let _: () = msg_send![self.vp(), stopLoading];
        }
    }

    /// What the engine says the page is now; reading it lets the next change wake the tab again.
    pub(crate) fn state(&self) -> PageState {
        self.shared.woken.set(false);
        let c = self.shared.core.borrow();
        // SAFETY: main thread; public WebKit API.
        let (back, forward) = unsafe {
            (
                msg_send![self.vp(), canGoBack],
                msg_send![self.vp(), canGoForward],
            )
        };
        PageState {
            committed: c.committed.clone(),
            posted: c.posted,
            loading: c.loading,
            crashed: c.crashed,
            title: c.title.clone(),
            can_go_back: back,
            can_go_forward: forward,
            trust: c.trust,
            commits: c.commits,
        }
    }

    pub(crate) fn answer_dialog(&self, id: u64, answer: DialogAnswer) {
        let Some(p) = self.shared.take(id) else {
            return;
        };
        match (p, answer) {
            (Pending::Alert(h), _) => h.send().call(()),
            (Pending::Confirm(h), a) => {
                let ok = Bool::new(matches!(a, DialogAnswer::Ok(_)));
                h.send().call((ok,))
            }
            (Pending::Prompt(h), DialogAnswer::Ok(text)) => {
                // Text that can't be made a string: `h` is dropped, which answers "cancel".
                if let Some(s) = ns_string(&text) {
                    let text = Retained::as_ptr(&s).cast_mut();
                    h.send().call((text,));
                }
            }
            (other, _) => other.cancel(),
        }
    }

    pub(crate) fn answer_auth(&self, id: u64, answer: Option<(&str, &str)>) {
        let Some(p) = self.shared.take(id) else {
            return;
        };
        let Pending::Auth(h) = p else {
            return p.cancel();
        };
        // Every early return drops `h`, which answers "cancel".
        let Some((user, password)) = answer else {
            // Cancel on the card: no credential is sent, and the page goes on to show the server's own answer (its
            // 401 page), as browsers do. "Cancel" here would end the load instead on some WebKit versions (an
            // NSURLErrorCancelled page on macOS 15).
            return h.send().call((CHALLENGE_REJECT_SPACE, ptr::null_mut()));
        };
        let (Some(u), Some(pw)) = (ns_string(user), ns_string(password)) else {
            return;
        };
        // SAFETY: public Foundation API. "For session": kept in this page's own in-memory store and gone with it (W7,
        // W8: the data store is non-persistent); MyXterm itself keeps nothing.
        unsafe {
            let cred: *mut AnyObject = msg_send![
                class!(NSURLCredential),
                credentialWithUser: &*u,
                password: &*pw,
                persistence: CREDENTIAL_FOR_SESSION
            ];
            h.send().call((CHALLENGE_USE, cred));
        }
    }

    pub(crate) fn answer_files(&self, id: u64, files: Vec<std::path::PathBuf>) {
        let Some(p) = self.shared.take(id) else {
            return;
        };
        let Pending::Files(h) = p else {
            return p.cancel();
        };
        if files.is_empty() {
            return h.send().call((ptr::null_mut(),));
        }
        // SAFETY: public Foundation API; the URLs live in the array, which lives until the handler returns.
        unsafe {
            let urls: Vec<Retained<AnyObject>> = files
                .iter()
                .filter_map(|f| f.to_str())
                .filter_map(ns_string)
                .filter_map(|s| {
                    let u: Option<Retained<AnyObject>> =
                        msg_send![class!(NSURL), fileURLWithPath: &*s];
                    u
                })
                .collect();
            let ptrs: Vec<*mut AnyObject> = urls
                .iter()
                .map(|u| Retained::as_ptr(u).cast_mut())
                .collect();
            let array: *mut AnyObject = msg_send![
                class!(NSArray),
                arrayWithObjects: ptrs.as_ptr(),
                count: ptrs.len()
            ];
            h.send().call((array,));
        }
    }

    /// For tests: what the context menu keeps of a menu with these item identifiers (sent through the view, as AppKit
    /// does), and whether link previews and force-click recognizers are off.
    pub(crate) fn probe(&self, ids: &[&str]) -> Probe {
        // SAFETY: main thread; public AppKit API; the menu lives until it is released at the end.
        unsafe {
            let a: Allocated<AnyObject> = msg_send![class!(NSMenu), alloc];
            let title = ns_string("").expect("empty string");
            let menu: Retained<AnyObject> = msg_send![a, initWithTitle: &*title];
            for id in ids {
                let a: Allocated<AnyObject> = msg_send![class!(NSMenuItem), alloc];
                let t = ns_string(id).expect("text");
                let empty = ns_string("").expect("empty string");
                let nil: Option<Sel> = None;
                let item: Retained<AnyObject> =
                    msg_send![a, initWithTitle: &*t, action: nil, keyEquivalent: &*empty];
                let _: () = msg_send![&*item, setIdentifier: &*t];
                let _: () = msg_send![&*menu, addItem: &*item];
            }
            let nil: *mut AnyObject = ptr::null_mut();
            let _: () = msg_send![self.vp(), willOpenMenu: &*menu, withEvent: nil];
            let items: *mut AnyObject = msg_send![&*menu, itemArray];
            let n: usize = msg_send![items, count];
            let kept = (0..n)
                .map(|i| {
                    let item: *mut AnyObject = msg_send![items, objectAtIndex: i];
                    string(msg_send![item, identifier])
                })
                .collect();
            let preview: bool = msg_send![self.vp(), allowsLinkPreview];
            let mut force = 0;
            let list: *mut AnyObject = msg_send![self.vp(), gestureRecognizers];
            let n: usize = if list.is_null() {
                0
            } else {
                msg_send![list, count]
            };
            for i in 0..n {
                let g: *mut AnyObject = msg_send![list, objectAtIndex: i];
                force += usize::from(is_force_click(g));
            }
            Probe {
                menu_kept: kept,
                link_preview: preview,
                force_click_recognizers: force,
            }
        }
    }
}

impl Drop for Page {
    fn drop(&mut self) {
        PAGES.with(|p| p.borrow_mut().remove(&self.shared.id));
        // SAFETY: main thread (the page is not Send); public WebKit API. The view may outlive this page inside GPUI or
        // an autorelease pool (review S1): the delegate stays attached (the view keeps it weakly, so it is retained
        // until here and then released by the view's own lifetime), with its state cleared, so any late callback
        // finds no page and cancels or refuses. Every waiting handler is answered "cancel".
        unsafe {
            let vp = self.vp();
            let _: () = msg_send![vp, stopLoading];
            let dp = Retained::as_ptr(&self.delegate).cast_mut();
            if let Some(key) = ns_string("title") {
                let _: () = msg_send![vp, removeObserver: dp, forKeyPath: &*key];
            }
            self.shared.view.set(ptr::null_mut());
            let pending: Vec<Pending> = self
                .shared
                .pending
                .borrow_mut()
                .drain()
                .map(|(_, p)| p)
                .collect();
            for p in pending {
                p.cancel();
            }
            if let Some(ivar) = delegate_class().instance_variable(SHARED) {
                let slot = ivar.load_ptr::<*const c_void>(&*dp);
                let p = slot.read();
                slot.write(ptr::null());
                if !p.is_null() {
                    drop(Rc::from_raw(p.cast::<Shared>()));
                }
            }
            // The view holds its delegates weakly: keep ours alive as long as the view (an associated object owned by
            // the view), so the cleared delegate, not WebKit's default policy, answers anything that still comes.
            objc_setAssociatedObject(
                vp,
                (&raw const KEEP_DELEGATE).cast(),
                dp,
                OBJC_ASSOCIATION_RETAIN,
            );
        }
    }
}

static KEEP_DELEGATE: u8 = 0;
const OBJC_ASSOCIATION_RETAIN: usize = 0x301;

unsafe extern "C" {
    fn objc_setAssociatedObject(
        object: *mut AnyObject,
        key: *const c_void,
        value: *mut AnyObject,
        policy: usize,
    );
}

/// The change number of the general pasteboard.
pub(crate) fn clipboard_count() -> u64 {
    // SAFETY: public AppKit API; the general pasteboard lives as long as the program. Only its counter is read.
    let n: isize = unsafe {
        let board: *mut AnyObject = msg_send![class!(NSPasteboard), generalPasteboard];
        if board.is_null() {
            return 0;
        }
        msg_send![board, changeCount]
    };
    n as u64
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{EVENT_QUEUE, PinLookup};

    /// The page, the waiting id, its events, and the answers its handler got.
    type Waiting = (
        Rc<Shared>,
        u64,
        mpsc::Receiver<Event>,
        Rc<RefCell<Vec<isize>>>,
    );

    /// A page's shared state with no web view, registered like a real page; and the answers its handler got.
    fn waiting(top: bool, pins: crate::PinFn) -> Waiting {
        let (tx, rx) = mpsc::channel(EVENT_QUEUE);
        let sh = Rc::new(Shared {
            id: next_id(),
            nav: RefCell::new(NavState::new(Origin::of("https://fw.example/").expect("o"))),
            pins,
            tx: RefCell::new(tx),
            pending: RefCell::new(HashMap::new()),
            loading: RefCell::new(None),
            view: Cell::new(ptr::null_mut()),
            core: RefCell::new(Core::default()),
            accepted: RefCell::new(HashMap::new()),
            woken: Cell::new(false),
            notes_left: Cell::new(NOTES_PER_PAGE),
            mute_dialogs: Cell::new(false),
            provisional: Cell::new(false),
        });
        PAGES.with(|p| p.borrow_mut().insert(sh.id, Rc::downgrade(&sh)));
        let calls = Rc::new(RefCell::new(Vec::new()));
        let seen = calls.clone();
        let block: RcBlock<dyn Fn(isize, *mut AnyObject)> =
            RcBlock::new(move |v: isize, _: *mut AnyObject| seen.borrow_mut().push(v));
        let id = next_id();
        sh.pending.borrow_mut().insert(
            id,
            Pending::Trust(Box::new(TrustWait {
                handler: Answer::new(block, cancel_challenge),
                trust: HeldTrust(ptr::null_mut()),
                host: "fw.example".into(),
                port: 443,
                url: "https://fw.example/".into(),
                top,
            })),
        );
        (sh, id, rx, calls)
    }

    fn events(rx: &mut mpsc::Receiver<Event>) -> Vec<Event> {
        std::iter::from_fn(|| rx.try_recv().ok()).collect()
    }

    #[test]
    fn a_trust_result_without_a_certificate_is_refused_plainly_and_answered_once() {
        let (sh, id, mut rx, calls) = waiting(true, Box::new(|_, _| PinLookup::None));
        let r = || TrustResult {
            page: sh.id,
            id,
            ok: false,
            der: None,
            reason: "no certificate".into(),
        };
        trust_answer(r());
        trust_answer(r());
        assert_eq!(*calls.borrow(), vec![CHALLENGE_CANCEL], "cancelled, once");
        let ev = events(&mut rx);
        assert!(
            matches!(ev.as_slice(), [Event::Failed(f)] if f.text == "no certificate"),
            "said plainly, never a certificate card: {ev:?}"
        );
        assert!(sh.pending.borrow().is_empty());
    }

    #[test]
    fn a_panicking_pin_lookup_still_answers_cancel() {
        let (sh, id, mut rx, calls) = waiting(true, Box::new(|_, _| panic!("test: pins")));
        let r = catch_unwind(AssertUnwindSafe(|| {
            trust_answer(TrustResult {
                page: sh.id,
                id,
                ok: false,
                der: Some(vec![1, 2, 3]),
                reason: String::new(),
            })
        }));
        assert!(r.is_err(), "the lookup panicked");
        assert_eq!(
            *calls.borrow(),
            vec![CHALLENGE_CANCEL],
            "the owner's drop answered"
        );
        assert!(events(&mut rx).is_empty());
    }

    #[test]
    fn a_result_for_a_gone_page_or_id_reaches_nothing() {
        let (sh, id, _rx, calls) = waiting(false, Box::new(|_, _| PinLookup::None));
        trust_answer(TrustResult {
            page: sh.id,
            id: id + 1_000_000,
            ok: true,
            der: None,
            reason: String::new(),
        });
        assert!(calls.borrow().is_empty(), "another id: nothing");
        let page = sh.id;
        PAGES.with(|p| p.borrow_mut().remove(&page));
        trust_answer(TrustResult {
            page,
            id,
            ok: true,
            der: None,
            reason: String::new(),
        });
        assert!(calls.borrow().is_empty(), "a gone page: nothing");
        // The page's own end answers what waited.
        let p = sh
            .pending
            .borrow_mut()
            .drain()
            .map(|(_, p)| p)
            .collect::<Vec<_>>();
        drop(p);
        assert_eq!(*calls.borrow(), vec![CHALLENGE_CANCEL]);
    }
}
