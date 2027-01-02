//! The active keyboard input source, for the password-field hint ("Keyboard: Русская — passwords usually need a
//! Latin layout"). A password typed on a Cyrillic layout arrives as Cyrillic and the server rejects it.
//!
//! - macOS: Text Input Sources (`TISCopyCurrentKeyboardInputSource`): the localized name, and whether the source is
//!   ASCII-capable (Russian, Greek, Hebrew, Kana... are not; US, ABC, German, French are).
//! - Windows: `GetKeyboardLayout(0)` of the calling (UI) thread: the layout's language decides Latin or not
//!   ([`windows_langid_is_latin`]), `GetLocaleInfoW` gives its native name.
//! - Linux and others: `None` (no portable way without a display-server dependency; the hint is skipped).
//!
//! It also reads which Option key is held on macOS ([`option_keys`], `CGEventSourceFlagsState`) for the terminal's
//! "Option as Meta: Left / Right" setting.
//!
//! And it turns macOS Secure Keyboard Entry on while a secret field has the keyboard ([`SecureEntry`],
//! `EnableSecureEventInput` / `DisableSecureEventInput`), so other processes' event taps don't see a password being
//! typed.
//!
//! This crate exists so that the `unsafe` these OS calls need lives in one small reviewed file and the app stays
//! `#![forbid(unsafe_code)]` (the same arrangement as `myxterm-pty-tap`). Call [`current`] on the UI thread (macOS
//! requires the main thread for Text Input Sources). It never changes the input source; the only state it changes
//! is the process's secure-event-input count, always paired.

#![deny(unsafe_code)]

/// The keyboard input source in use.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InputSource {
    /// Its name as the OS shows it (localized), at most [`MAX_NAME`] characters.
    pub name: String,
    /// Whether it types ASCII letters (a Latin layout).
    pub latin: bool,
}

/// Longest name kept (characters).
pub const MAX_NAME: usize = 64;

/// The active keyboard input source, or `None` when the platform can't tell.
pub fn current() -> Option<InputSource> {
    imp::current()
}

/// Windows: whether a keyboard layout's language (a LANGID) types Latin letters. Non-Latin scripts by primary
/// language, plus the Cyrillic variants of languages that have both scripts. Unknown languages count as Latin, so
/// the hint never appears without a reason.
pub fn windows_langid_is_latin(langid: u16) -> bool {
    let primary = langid & 0x3FF;
    let sub = langid >> 10;
    const NON_LATIN: &[u16] = &[
        0x01, // Arabic
        0x02, // Bulgarian
        0x04, // Chinese
        0x08, // Greek
        0x0D, // Hebrew
        0x11, // Japanese
        0x12, // Korean
        0x19, // Russian
        0x1E, // Thai
        0x20, // Urdu
        0x22, // Ukrainian
        0x23, // Belarusian
        0x28, // Tajik
        0x29, // Persian
        0x2B, // Armenian
        0x2F, // Macedonian
        0x37, // Georgian
        0x39, // Hindi
        0x3F, // Kazakh
        0x40, // Kyrgyz
        0x44, // Tatar
        0x45, // Bengali
        0x46, // Punjabi
        0x47, // Gujarati
        0x48, // Odia
        0x49, // Tamil
        0x4A, // Telugu
        0x4B, // Kannada
        0x4C, // Malayalam
        0x4D, // Assamese
        0x4E, // Marathi
        0x4F, // Sanskrit
        0x50, // Mongolian (Cyrillic and traditional script)
        0x51, // Tibetan
        0x53, // Khmer
        0x54, // Lao
        0x55, // Burmese
        0x5A, // Syriac
        0x5B, // Sinhala
        0x5E, // Amharic
        0x61, // Nepali
        0x63, // Pashto
        0x65, // Divehi
        0x6D, // Bashkir
        0x73, // Tigrinya
        0x78, // Yi
        0x80, // Uyghur
        0x85, // Sakha
        0x92, // Central Kurdish
    ];
    if NON_LATIN.contains(&primary) {
        return false;
    }
    let cyrillic_variant = match primary {
        0x1A => matches!(sub, 0x03 | 0x07 | 0x08 | 0x0A | 0x0C), // Serbian / Bosnian (Cyrillic)
        0x2C => sub == 0x02,                                     // Azerbaijani (Cyrillic)
        0x43 => sub == 0x02,                                     // Uzbek (Cyrillic)
        _ => false,
    };
    !cyrillic_variant
}

/// Windows: the language of the *layout* in an HKL (high word = device / layout id when it is a LANGID; an `0xF…`
/// value is a layout index, then the input language in the low word is the best there is).
pub fn windows_layout_langid(hkl: usize) -> u16 {
    let low = (hkl & 0xFFFF) as u16;
    let device = ((hkl >> 16) & 0xFFFF) as u16;
    if device == 0 || device & 0xF000 == 0xF000 {
        low
    } else {
        device
    }
}

/// Which Option keys are held right now (macOS), for "Option as Meta: Left / Right" in the terminal: the app's key
/// event says only "Alt", not which side. `None` off macOS.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OptionKeys {
    pub left: bool,
    pub right: bool,
}

/// The Option keys held now, from the HID system's modifier state (`CGEventSourceFlagsState`), or `None` where the
/// platform can't tell (everything but macOS).
pub fn option_keys() -> Option<OptionKeys> {
    meta::flags().map(option_keys_from_flags)
}

/// The device-dependent bits of a `CGEventFlags` value (IOKit `NX_DEVICELALTKEYMASK` = 0x20,
/// `NX_DEVICERALTKEYMASK` = 0x40).
pub fn option_keys_from_flags(flags: u64) -> OptionKeys {
    OptionKeys {
        left: flags & 0x20 != 0,
        right: flags & 0x40 != 0,
    }
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod meta {
    /// `kCGEventSourceStateHIDSystemState`: the hardware's view, which keeps the left/right device bits.
    const HID_SYSTEM_STATE: i32 = 1;

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGEventSourceFlagsState(state_id: i32) -> u64;
    }

    pub fn flags() -> Option<u64> {
        // SAFETY: a pure query with a valid constant; no pointers cross the boundary.
        Some(unsafe { CGEventSourceFlagsState(HID_SYSTEM_STATE) })
    }
}

#[cfg(not(target_os = "macos"))]
mod meta {
    pub fn flags() -> Option<u64> {
        None
    }
}

/// The OS switch behind [`SecureEntry`] (a trait so the pairing of the calls is tested without an OS).
pub trait SecureEventInput {
    /// Raises this process's secure-event-input count. `false` when the OS refused: then nothing is owed.
    fn enable(&self) -> bool;
    /// Lowers the count raised by one successful [`SecureEventInput::enable`].
    fn disable(&self);
}

/// The real switch: Carbon `EnableSecureEventInput` / `DisableSecureEventInput` on macOS. On Windows and Linux both
/// calls do nothing and `enable` reports `false`: Windows has no per-application equivalent (low-level hooks of
/// the same desktop see keys; only a separate secure desktop hides them), X11 has none either (`XGrabKeyboard` does
/// not stop `XRecord`/XInput2 listeners) and Wayland compositors already keep keys from unfocused clients.
pub struct SystemSecureEventInput;

impl SecureEventInput for SystemSecureEventInput {
    fn enable(&self) -> bool {
        secure::enable()
    }

    fn disable(&self) {
        secure::disable()
    }
}

/// Secure keyboard entry for one secret field: on exactly while the field has the keyboard focus *and* its window is
/// the active (key) window.
///
/// macOS counts enables per process and keeps key events from every other process's event taps while the count is
/// above zero, also when the enabling application is in the background (which is how a forgotten enable breaks
/// text expanders and shortcut tools system-wide). So this type:
/// - holds at most one count, raised by one `enable` that succeeded, and lowers it with exactly one `disable`;
/// - lowers it as soon as the field is blurred or its window stops being active (another window or application,
///   hide, close), the same rule Terminal, iTerm2 and browsers follow for password fields;
/// - lowers it in `Drop`, so a closed form, a closed window and a panic unwinding through the owner all release it.
///
/// If the process dies without unwinding, the OS drops its count with it. Use it on the UI thread only.
pub struct SecureEntry {
    os: Box<dyn SecureEventInput>,
    focused: bool,
    window_active: bool,
    held: bool,
}

impl SecureEntry {
    pub fn new(os: Box<dyn SecureEventInput>) -> SecureEntry {
        SecureEntry {
            os,
            focused: false,
            window_active: false,
            held: false,
        }
    }

    /// With the operating system's switch.
    pub fn system() -> SecureEntry {
        SecureEntry::new(Box::new(SystemSecureEventInput))
    }

    /// The field gained or lost the keyboard focus.
    pub fn set_focused(&mut self, focused: bool) {
        self.focused = focused;
        self.apply();
    }

    /// The field's window became, or stopped being, the active window.
    pub fn set_window_active(&mut self, active: bool) {
        self.window_active = active;
        self.apply();
    }

    /// Both at once (what a frame knows).
    pub fn set(&mut self, focused: bool, window_active: bool) {
        self.focused = focused;
        self.window_active = window_active;
        self.apply();
    }

    /// Whether this field currently holds the OS switch on.
    pub fn is_on(&self) -> bool {
        self.held
    }

    fn apply(&mut self) {
        let want = self.focused && self.window_active;
        if want && !self.held {
            // A refusal leaves nothing held, so nothing is disabled later; the next change tries again.
            self.held = self.os.enable();
        } else if !want && self.held {
            // Cleared first: if the call unwinds, Drop must not disable a second time.
            self.held = false;
            self.os.disable();
        }
    }
}

impl Drop for SecureEntry {
    fn drop(&mut self) {
        if self.held {
            self.held = false;
            self.os.disable();
        }
    }
}

/// Whether the key-down that is being handled is a repeat of a key that stays down. Only macOS is asked, where no key-up
/// comes while Command is down; `None` elsewhere, and when it is no key-down.
pub fn repeats() -> Option<bool> {
    #[cfg(target_os = "macos")]
    return repeat::repeats();
    #[cfg(not(target_os = "macos"))]
    None
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod repeat {
    use std::ffi::{CStr, c_char, c_void};

    type Id = *mut c_void;

    #[link(name = "objc")]
    unsafe extern "C" {
        fn objc_getClass(name: *const c_char) -> Id;
        fn sel_registerName(name: *const c_char) -> *const c_void;
        fn objc_msgSend();
    }

    unsafe extern "C" {
        fn pthread_main_np() -> i32;
    }

    const KEY_DOWN: usize = 10;

    /// `[object name]` with a pointer-sized answer.
    ///
    /// SAFETY (caller): `object` is null or a live object whose method `name` takes no argument and returns a pointer or
    /// an integer of at most that size.
    unsafe fn send(object: Id, name: &CStr) -> usize {
        // SAFETY: `objc_msgSend` is called through the signature of the method, as its contract asks; a message to nil
        // returns 0.
        unsafe {
            let call: unsafe extern "C" fn(Id, *const c_void) -> usize =
                std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
            call(object, sel_registerName(name.as_ptr()))
        }
    }

    pub fn repeats() -> Option<bool> {
        // SAFETY: AppKit is used on the main thread only. `currentEvent` is null or an event that is alive while it is
        // handled; every event has a `type`, and `isARepeat` is asked of a key-down only, where it is defined. Its
        // answer is one byte, the rest is undefined.
        unsafe {
            if pthread_main_np() != 1 {
                return None;
            }
            let app = send(
                objc_getClass(c"NSApplication".as_ptr()),
                c"sharedApplication",
            );
            let event = send(app as Id, c"currentEvent") as Id;
            if event.is_null() || send(event, c"type") != KEY_DOWN {
                return None;
            }
            Some(send(event, c"isARepeat") & 0xFF != 0)
        }
    }
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod secure {
    #[link(name = "Carbon", kind = "framework")]
    unsafe extern "C" {
        /// `OSStatus EnableSecureEventInput(void)`: raises the process's count (HIToolbox, CarbonEventsCore.h).
        fn EnableSecureEventInput() -> i32;
        /// `OSStatus DisableSecureEventInput(void)`: lowers it.
        fn DisableSecureEventInput() -> i32;
    }

    pub fn enable() -> bool {
        // SAFETY: no arguments, no pointers; the call only changes this process's secure-input count.
        unsafe { EnableSecureEventInput() == 0 }
    }

    pub fn disable() {
        // SAFETY: as above. Only called after an enable that returned noErr, so the count never goes below zero.
        unsafe {
            DisableSecureEventInput();
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod secure {
    pub fn enable() -> bool {
        false
    }

    pub fn disable() {}
}

#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
fn clip(name: String) -> String {
    name.chars()
        .filter(|c| !c.is_control())
        .take(MAX_NAME)
        .collect()
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod imp {
    use super::{InputSource, MAX_NAME, clip};
    use std::ffi::c_void;

    type CFTypeRef = *const c_void;
    type CFIndex = isize;
    type CFTypeID = usize;

    #[repr(C)]
    struct CFRange {
        location: CFIndex,
        length: CFIndex,
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFRelease(cf: CFTypeRef);
        fn CFGetTypeID(cf: CFTypeRef) -> CFTypeID;
        fn CFStringGetTypeID() -> CFTypeID;
        fn CFBooleanGetTypeID() -> CFTypeID;
        fn CFBooleanGetValue(boolean: CFTypeRef) -> u8;
        fn CFStringGetLength(s: CFTypeRef) -> CFIndex;
        fn CFStringGetCharacters(s: CFTypeRef, range: CFRange, buffer: *mut u16);
    }

    #[link(name = "Carbon", kind = "framework")]
    unsafe extern "C" {
        /// Create rule: the caller releases the result.
        fn TISCopyCurrentKeyboardInputSource() -> CFTypeRef;
        /// Get rule: the result belongs to the source (not released here).
        fn TISGetInputSourceProperty(source: CFTypeRef, key: CFTypeRef) -> CFTypeRef;
        static kTISPropertyLocalizedName: CFTypeRef;
        static kTISPropertyInputSourceIsASCIICapable: CFTypeRef;
    }

    /// A CFString property → Rust string (UTF-16 copied out, at most MAX_NAME units). `s` must be a valid CF object.
    unsafe fn string(s: CFTypeRef) -> Option<String> {
        // SAFETY: `s` is a live CF object owned by the input source; its type is checked before string calls.
        unsafe {
            if s.is_null() || CFGetTypeID(s) != CFStringGetTypeID() {
                return None;
            }
            let len = CFStringGetLength(s).clamp(0, (MAX_NAME * 2) as CFIndex);
            let mut buf = vec![0u16; len as usize];
            CFStringGetCharacters(
                s,
                CFRange {
                    location: 0,
                    length: len,
                },
                buf.as_mut_ptr(),
            );
            Some(String::from_utf16_lossy(&buf))
        }
    }

    pub fn current() -> Option<InputSource> {
        // SAFETY: TIS returns a +1 reference (released below on every path) or null; property values follow the get
        // rule and are only used while the source is alive; each value's CF type is checked before it is read.
        unsafe {
            let src = TISCopyCurrentKeyboardInputSource();
            if src.is_null() {
                return None;
            }
            let name = string(TISGetInputSourceProperty(src, kTISPropertyLocalizedName));
            let ascii = TISGetInputSourceProperty(src, kTISPropertyInputSourceIsASCIICapable);
            let latin = if !ascii.is_null() && CFGetTypeID(ascii) == CFBooleanGetTypeID() {
                Some(CFBooleanGetValue(ascii) != 0)
            } else {
                None
            };
            CFRelease(src);
            Some(InputSource {
                name: clip(name.unwrap_or_default()),
                latin: latin?,
            })
        }
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod imp {
    use super::{InputSource, MAX_NAME, clip, windows_langid_is_latin, windows_layout_langid};

    #[link(name = "user32")]
    unsafe extern "system" {
        /// The active layout (HKL) of a thread; 0 = the calling thread.
        fn GetKeyboardLayout(thread_id: u32) -> usize;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetLocaleInfoW(locale: u32, lc_type: u32, data: *mut u16, cch_data: i32) -> i32;
    }

    /// The language's name in that language ("русский").
    const LOCALE_SNATIVELANGNAME: u32 = 0x0004;

    pub fn current() -> Option<InputSource> {
        // SAFETY: GetKeyboardLayout takes a thread id and returns a handle value (no pointer is dereferenced).
        let hkl = unsafe { GetKeyboardLayout(0) };
        if hkl == 0 {
            return None;
        }
        let langid = windows_layout_langid(hkl);
        let mut buf = [0u16; MAX_NAME + 1];
        // SAFETY: the buffer and its length in UTF-16 units match; the call writes at most that many, NUL included.
        let n = unsafe {
            GetLocaleInfoW(
                u32::from(langid),
                LOCALE_SNATIVELANGNAME,
                buf.as_mut_ptr(),
                buf.len() as i32,
            )
        };
        let len = usize::try_from(n)
            .unwrap_or(0)
            .saturating_sub(1)
            .min(MAX_NAME);
        let name = String::from_utf16_lossy(&buf[..len]);
        Some(InputSource {
            name: clip(if name.is_empty() {
                format!("layout {langid:04X}")
            } else {
                name
            }),
            latin: windows_langid_is_latin(langid),
        })
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
mod imp {
    use super::InputSource;

    pub fn current() -> Option<InputSource> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::rc::Rc;

    /// Counts the OS calls; `refuse` makes `enable` fail.
    #[derive(Default)]
    struct Calls {
        enables: Cell<u32>,
        disables: Cell<u32>,
        refuse: Cell<bool>,
        /// The process count as macOS would keep it; a disable at zero is the bug this guards against.
        depth: Cell<i64>,
        underflow: Cell<bool>,
    }

    struct FakeOs(Rc<Calls>);

    impl SecureEventInput for FakeOs {
        fn enable(&self) -> bool {
            if self.0.refuse.get() {
                return false;
            }
            self.0.enables.set(self.0.enables.get() + 1);
            self.0.depth.set(self.0.depth.get() + 1);
            true
        }

        fn disable(&self) {
            self.0.disables.set(self.0.disables.get() + 1);
            if self.0.depth.get() == 0 {
                self.0.underflow.set(true);
            }
            self.0.depth.set(self.0.depth.get() - 1);
        }
    }

    fn entry() -> (SecureEntry, Rc<Calls>) {
        let calls = Rc::new(Calls::default());
        (SecureEntry::new(Box::new(FakeOs(calls.clone()))), calls)
    }

    #[test]
    fn secure_entry_is_on_only_while_focused_in_the_active_window() {
        let (mut e, c) = entry();
        e.set_focused(true); // focus in a background window: not yet
        assert!(!e.is_on());
        assert_eq!(c.depth.get(), 0);
        e.set_window_active(true);
        assert!(e.is_on());
        assert_eq!(c.depth.get(), 1);
        // Repeats (every frame, every key) never stack.
        e.set(true, true);
        e.set_focused(true);
        e.set_window_active(true);
        assert_eq!((c.enables.get(), c.disables.get()), (1, 0));
        e.set_window_active(false); // another application or window took the keyboard
        assert!(!e.is_on());
        assert_eq!(c.depth.get(), 0);
        e.set_window_active(true); // back: on again
        assert_eq!(c.depth.get(), 1);
        e.set_focused(false); // Tab to the next field
        e.set_focused(false);
        e.set_window_active(false);
        assert_eq!((c.enables.get(), c.disables.get()), (2, 2));
        assert!(!c.underflow.get());
    }

    #[test]
    fn secure_entry_stays_balanced_through_any_sequence() {
        // Every sequence of 6 focus / window / frame events: the OS count is 0 or 1, equals `is_on`, matches
        // "focused and active", and is 0 after the drop.
        for seq in 0u32..(1 << 12) {
            let (mut e, c) = entry();
            let (mut focused, mut active) = (false, false);
            for step in 0..6 {
                let bits = (seq >> (step * 2)) & 3;
                match bits {
                    0 => {
                        focused = !focused;
                        e.set_focused(focused);
                    }
                    1 => {
                        active = !active;
                        e.set_window_active(active);
                    }
                    2 => e.set(focused, active),
                    _ => {
                        (focused, active) = (false, !active);
                        e.set(focused, active);
                    }
                }
                assert_eq!(e.is_on(), focused && active, "sequence {seq:#x}");
                assert_eq!(c.depth.get(), i64::from(e.is_on()), "sequence {seq:#x}");
            }
            drop(e);
            assert_eq!(c.depth.get(), 0, "sequence {seq:#x}");
            assert_eq!(c.enables.get(), c.disables.get());
            assert!(!c.underflow.get());
        }
    }

    #[test]
    fn secure_entry_is_released_on_drop_and_on_unwind() {
        let (mut e, c) = entry();
        e.set(true, true);
        drop(e); // the form or window closed with the field focused
        assert_eq!((c.enables.get(), c.disables.get()), (1, 1));

        let (mut e, c) = entry();
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            e.set(true, true);
            panic!("a task died while the field was focused");
        }));
        assert!(r.is_err());
        assert_eq!((c.enables.get(), c.disables.get()), (1, 1));
        assert_eq!(c.depth.get(), 0);
    }

    #[test]
    fn a_refused_enable_owes_no_disable() {
        let (mut e, c) = entry();
        c.refuse.set(true);
        e.set(true, true);
        assert!(!e.is_on());
        e.set_focused(false);
        e.set_window_active(false);
        assert_eq!((c.enables.get(), c.disables.get()), (0, 0));
        // Once the OS accepts again, the next change turns it on.
        c.refuse.set(false);
        e.set(true, true);
        assert!(e.is_on());
        drop(e);
        assert_eq!(c.depth.get(), 0);
        assert!(!c.underflow.get());
    }

    #[test]
    fn two_fields_hold_one_count_each() {
        // Tab from "password" to "type it again": the second field's focus event may arrive before the first one's
        // blur; the process count never drops below what is held and ends at zero.
        let calls = Rc::new(Calls::default());
        let mut a = SecureEntry::new(Box::new(FakeOs(calls.clone())));
        let mut b = SecureEntry::new(Box::new(FakeOs(calls.clone())));
        a.set(true, true);
        b.set(true, true);
        assert_eq!(calls.depth.get(), 2);
        a.set_focused(false);
        assert_eq!(calls.depth.get(), 1);
        drop(b);
        drop(a);
        assert_eq!(calls.depth.get(), 0);
        assert!(!calls.underflow.get());
    }

    #[test]
    fn the_system_switch_pairs_up() {
        // The real calls, once: on macOS this raises and lowers the process count (a session without a window
        // server may refuse, which is fine); elsewhere it is a no-op that reports "not on".
        let mut e = SecureEntry::system();
        e.set(true, true);
        if !cfg!(target_os = "macos") {
            assert!(!e.is_on());
        }
        e.set_focused(false);
        assert!(!e.is_on());
    }

    #[test]
    fn windows_languages_by_script() {
        assert!(windows_langid_is_latin(0x0409)); // en-US
        assert!(windows_langid_is_latin(0x0407)); // de-DE
        assert!(windows_langid_is_latin(0x040C)); // fr-FR
        assert!(windows_langid_is_latin(0x0415)); // pl-PL
        assert!(!windows_langid_is_latin(0x0419)); // ru-RU
        assert!(!windows_langid_is_latin(0x0422)); // uk-UA
        assert!(!windows_langid_is_latin(0x0408)); // el-GR
        assert!(!windows_langid_is_latin(0x040D)); // he-IL
        assert!(!windows_langid_is_latin(0x0411)); // ja-JP
        // Two scripts: Serbian Latin vs Cyrillic, Uzbek Latin vs Cyrillic.
        assert!(windows_langid_is_latin(0x241A)); // sr-Latn-RS
        assert!(!windows_langid_is_latin(0x281A)); // sr-Cyrl-RS
        assert!(windows_langid_is_latin(0x0443)); // uz-Latn
        assert!(!windows_langid_is_latin(0x0843)); // uz-Cyrl
        assert!(windows_langid_is_latin(0x041A)); // hr-HR
        // Unknown: Latin (no hint without a reason).
        assert!(windows_langid_is_latin(0x03FF));
    }

    #[test]
    fn the_layout_language_wins_over_the_input_language() {
        // Russian input language with the US layout: types Latin.
        assert_eq!(windows_layout_langid(0x0409_0419), 0x0409);
        // Plain Russian.
        assert_eq!(windows_layout_langid(0x0419_0419), 0x0419);
        // A layout index (0xF…): fall back to the input language.
        assert_eq!(windows_layout_langid(0xF002_0409), 0x0409);
        assert_eq!(windows_layout_langid(0x0000_0419), 0x0419);
    }

    #[test]
    fn option_sides_come_from_the_device_bits() {
        // 0x80000 = the device-independent "Alternate" flag; only the 0x20 / 0x40 bits say which side.
        assert_eq!(option_keys_from_flags(0x8_0000), OptionKeys::default());
        assert_eq!(
            option_keys_from_flags(0x8_0020),
            OptionKeys {
                left: true,
                right: false
            }
        );
        assert_eq!(
            option_keys_from_flags(0x8_0040),
            OptionKeys {
                left: false,
                right: true
            }
        );
        assert_eq!(
            option_keys_from_flags(0x8_0060),
            OptionKeys {
                left: true,
                right: true
            }
        );
    }

    #[test]
    fn names_are_clipped_and_clean() {
        assert_eq!(clip("Русская\n".into()), "Русская");
        assert_eq!(clip("x".repeat(MAX_NAME + 9)).chars().count(), MAX_NAME);
    }

    // `current()` itself is not called here: macOS requires the main thread for Text Input Sources and tests run
    // on worker threads.
}
