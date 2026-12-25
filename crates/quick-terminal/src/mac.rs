//! macOS: Carbon's hot keys (`RegisterEventHotKey`, no Accessibility permission, still the only call for this) and the
//! few AppKit calls on our own panel. Everything here is for the main thread, which each function checks.

use crate::{Chord, Fault, OnPress, Rect, Support, codes, screen_at};
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_app_kit::{NSApplication, NSEvent, NSFloatingWindowLevel, NSScreen, NSView, NSWindow};
use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSPoint, NSRect, NSSize, NSString};
use raw_window_handle::RawWindowHandle;
use std::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr;
use std::sync::atomic::{AtomicU32, Ordering};

type Ref = *mut c_void;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct EventHotKeyId {
    signature: u32,
    id: u32,
}

#[repr(C)]
struct EventTypeSpec {
    class: u32,
    kind: u32,
}

type Handler = extern "C" fn(call: Ref, event: Ref, data: *mut c_void) -> i32;

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    static kTISPropertyUnicodeKeyLayoutData: Ref;

    fn GetApplicationEventTarget() -> Ref;
    fn InstallEventHandler(
        target: Ref,
        handler: Handler,
        types: usize,
        list: *const EventTypeSpec,
        data: *mut c_void,
        out: *mut Ref,
    ) -> i32;
    fn RemoveEventHandler(handler: Ref) -> i32;
    fn GetEventParameter(
        event: Ref,
        name: u32,
        want: u32,
        got: *mut u32,
        size: usize,
        used: *mut usize,
        out: *mut c_void,
    ) -> i32;
    fn RegisterEventHotKey(
        code: u32,
        modifiers: u32,
        id: EventHotKeyId,
        target: Ref,
        options: u32,
        out: *mut Ref,
    ) -> i32;
    fn UnregisterEventHotKey(key: Ref) -> i32;
    fn CopySymbolicHotKeys(out: *mut Ref) -> i32;
    fn TISCopyCurrentASCIICapableKeyboardLayoutInputSource() -> Ref;
    fn TISGetInputSourceProperty(source: Ref, property: Ref) -> Ref;
    fn LMGetKbdType() -> u8;
    fn UCKeyTranslate(
        layout: *const c_void,
        code: u16,
        action: u16,
        modifiers: u32,
        keyboard: u32,
        options: u32,
        dead: *mut u32,
        max: usize,
        len: *mut usize,
        out: *mut u16,
    ) -> i32;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(object: Ref);
    fn CFDataGetBytePtr(data: Ref) -> *const u8;
}

const fn four(code: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*code)
}

const SIGNATURE: u32 = four(b"MyXq");
const KEYBOARD: u32 = four(b"keyb");
const HOT_KEY_PRESSED: u32 = 5;
const DIRECT_OBJECT: u32 = four(b"----");
const HOT_KEY_ID: u32 = four(b"hkid");
/// Fail when somebody has the key, instead of sharing it (`kEventHotKeyExclusive`).
const EXCLUSIVE: u32 = 1;
const EXISTS: i32 = -9878;
/// `eventNotHandledErr`: the next handler looks at the event.
const NOT_HANDLED: i32 = -9874;

const CMD: u32 = 0x0100;
const SHIFT: u32 = 0x0200;
const OPTION: u32 = 0x0800;
const CONTROL: u32 = 0x1000;

/// What the handler gets.
struct Told {
    id: u32,
    on_press: OnPress,
}

/// The raw pointers keep it on the thread it was made on, the main one.
pub(crate) struct HotKey {
    key: Ref,
    handler: Ref,
    told: *mut Told,
}

impl Drop for HotKey {
    fn drop(&mut self) {
        // SAFETY: all three come from `register`, on this thread, and are given back once. After the handler is removed
        // nothing refers to `told` any more (the handler runs on this thread only).
        unsafe {
            UnregisterEventHotKey(self.key);
            RemoveEventHandler(self.handler);
            drop(Box::from_raw(self.told));
        }
    }
}

extern "C" fn pressed(_: Ref, event: Ref, data: *mut c_void) -> i32 {
    let mut id = EventHotKeyId::default();
    // SAFETY: `event` is valid for this call; the out value has the size and the type asked for.
    let got = unsafe {
        GetEventParameter(
            event,
            DIRECT_OBJECT,
            HOT_KEY_ID,
            ptr::null_mut(),
            size_of::<EventHotKeyId>(),
            ptr::null_mut(),
            (&raw mut id).cast(),
        )
    };
    // SAFETY: `data` is the `Told` of `register`; it lives until the handler is removed, on this same thread.
    let told = unsafe { &*data.cast::<Told>() };
    if got != 0 || id.signature != SIGNATURE || id.id != told.id {
        return NOT_HANDLED;
    }
    // A panic must not cross into the system.
    let _ = catch_unwind(AssertUnwindSafe(|| (told.on_press)()));
    0
}

pub(crate) fn support() -> Support {
    Support::Key
}

pub(crate) fn register(chord: &Chord, on_press: OnPress) -> Result<HotKey, Fault> {
    static NEXT: AtomicU32 = AtomicU32::new(1);
    let _main = MainThreadMarker::new().ok_or(Fault::NoKey)?;
    let code = code_of(&chord.key).ok_or(Fault::NoKey)?;
    let mods = [
        (chord.cmd, CMD),
        (chord.shift, SHIFT),
        (chord.alt, OPTION),
        (chord.ctrl, CONTROL),
    ];
    let mods = mods.iter().filter(|(on, _)| *on).map(|(_, bit)| bit).sum();
    if system_has(code, mods) {
        return Err(Fault::System);
    }
    let told = Box::into_raw(Box::new(Told {
        id: NEXT.fetch_add(1, Ordering::Relaxed),
        on_press,
    }));
    let types = EventTypeSpec {
        class: KEYBOARD,
        kind: HOT_KEY_PRESSED,
    };
    let (mut handler, mut key) = (ptr::null_mut(), ptr::null_mut());
    // SAFETY: one event type is passed with its count; `told` outlives the handler (see `Drop`); the out pointers are
    // valid. Each failure gives back what was made before it.
    unsafe {
        let target = GetApplicationEventTarget();
        let e = InstallEventHandler(target, pressed, 1, &types, told.cast(), &mut handler);
        if e != 0 {
            drop(Box::from_raw(told));
            return Err(other(e));
        }
        let id = EventHotKeyId {
            signature: SIGNATURE,
            id: (*told).id,
        };
        let e = RegisterEventHotKey(code, mods, id, target, EXCLUSIVE, &mut key);
        if e != 0 {
            RemoveEventHandler(handler);
            drop(Box::from_raw(told));
            return Err(if e == EXISTS { Fault::Taken } else { other(e) });
        }
    }
    Ok(HotKey { key, handler, told })
}

fn other(error: i32) -> Fault {
    Fault::Other(format!("OSStatus {error}"))
}

/// Whether the system's own shortcuts (Mission Control, Spotlight, …: System Settings, Keyboard) have it switched on.
/// They get the key before a program's hot key does.
fn system_has(code: u32, mods: u32) -> bool {
    let mut list: Ref = ptr::null_mut();
    // SAFETY: a valid out pointer; on success it holds a CFArray of CFDictionaries that is ours to release, which
    // `Retained` does (CFArray, CFDictionary, CFString, CFNumber and CFBoolean are their Foundation classes).
    let list = unsafe {
        if CopySymbolicHotKeys(&mut list) != 0 {
            return false;
        }
        Retained::from_raw(list.cast::<NSArray<NSDictionary<NSString, NSNumber>>>())
    };
    let Some(list) = list else {
        return false;
    };
    let name = [
        "kHISymbolicHotKeyCode",
        "kHISymbolicHotKeyModifiers",
        "kHISymbolicHotKeyEnabled",
    ]
    .map(NSString::from_str);
    list.iter().any(|k| {
        let [key, held, on] = name.each_ref().map(|n| k.objectForKey(n));
        on.is_some_and(|on| on.boolValue())
            && key.is_some_and(|key| key.unsignedIntValue() == code)
            // Other bits only say that a key is on the keypad or needs Fn.
            && held.is_some_and(|m| m.unsignedIntValue() & (CMD | SHIFT | OPTION | CONTROL) == mods)
    })
}

/// The position that types `key`: on the current layout (the Latin one, when that is not), else on the US keyboard.
fn code_of(key: &str) -> Option<u32> {
    let mut one = key.chars();
    if let (Some(c), None) = (one.next(), one.next())
        && let Some(code) = on_layout(c)
    {
        return Some(code);
    }
    codes::mac(key)
}

fn on_layout(wanted: char) -> Option<u32> {
    const DISPLAY: u16 = 3; // kUCKeyActionDisplay
    const NO_DEAD_KEYS: u32 = 1;
    // SAFETY: the source is ours to release and is released after the last use of its layout data, which belongs to it;
    // the output buffer is passed with its size.
    unsafe {
        let source = TISCopyCurrentASCIICapableKeyboardLayoutInputSource();
        if source.is_null() {
            return None;
        }
        let data = TISGetInputSourceProperty(source, kTISPropertyUnicodeKeyLayoutData);
        let mut found = None;
        if !data.is_null() {
            let layout = CFDataGetBytePtr(data);
            let keyboard = u32::from(LMGetKbdType());
            // The main block; the keypad behind it types the same digits.
            found = (0..=50u16).find(|code| {
                let (mut dead, mut len, mut out) = (0, 0, [0u16; 4]);
                let e = UCKeyTranslate(
                    layout.cast(),
                    *code,
                    DISPLAY,
                    0,
                    keyboard,
                    NO_DEAD_KEYS,
                    &mut dead,
                    out.len(),
                    &mut len,
                    out.as_mut_ptr(),
                );
                let text = String::from_utf16_lossy(&out[..len.min(out.len())]);
                e == 0 && text.chars().eq([wanted])
            });
        }
        CFRelease(source);
        found.map(u32::from)
    }
}

pub(crate) fn handle(h: RawWindowHandle) -> Option<isize> {
    match h {
        RawWindowHandle::AppKit(h) => Some(h.ns_view.as_ptr() as isize),
        _ => None,
    }
}

/// The window of a view that [`handle`] gave.
fn window(view: isize) -> Option<(MainThreadMarker, Retained<NSWindow>)> {
    let mtm = MainThreadMarker::new()?;
    // SAFETY: the caller took the view from its open window right before this call (see `Handle`); on the main thread
    // nothing can have closed it since.
    let view = unsafe { (view as *const NSView).as_ref() }?;
    Some((mtm, view.window()?))
}

/// AppKit counts from the bottom of the first screen; a [`Rect`] counts downwards, so its `y` is the negated top edge.
fn down(f: NSRect) -> Rect {
    Rect {
        x: f.origin.x,
        y: -(f.origin.y + f.size.height),
        w: f.size.width,
        h: f.size.height,
    }
}

pub(crate) fn pointer_area() -> Option<Rect> {
    let screens = NSScreen::screens(MainThreadMarker::new()?);
    let whole: Vec<Rect> = screens.iter().map(|s| down(s.frame())).collect();
    let p = NSEvent::mouseLocation();
    let i = screen_at(p.x, -p.y, &whole)?;
    Some(down(screens.objectAtIndex(i).visibleFrame()))
}

pub(crate) fn show(view: isize, at: Rect) {
    let Some((mtm, w)) = window(view) else {
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    // Command+H hid every window; a panel ordered in would stay hidden with them.
    if app.isHidden() {
        app.unhideWithoutActivation();
    }
    // Above other programs' windows, but below the windows of input methods, which GPUI's pop-up level would cover.
    w.setLevel(NSFloatingWindowLevel);
    let frame = NSRect::new(NSPoint::new(at.x, -at.y - at.h), NSSize::new(at.w, at.h));
    w.setFrame_display(frame, true);
    w.makeKeyAndOrderFront(None);
}

pub(crate) fn hide(view: isize) {
    // A non-activating panel: the keyboard goes back to the program in front by itself.
    if let Some((_, w)) = window(view) {
        w.orderOut(None);
    }
}

pub(crate) fn visible(view: isize) -> bool {
    window(view).is_some_and(|(_, w)| w.isVisible())
}
