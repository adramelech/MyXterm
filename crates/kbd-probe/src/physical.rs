//! Which key of the keyboard was pressed, whatever it types (issue #544): GPUI's key events have a name and a character,
//! the remote desktop's keyboard layout needs the key. Answers are set-1 scancodes, `0xE0xx` for the extended keys.
//!
//! - macOS: the key code of the event AppKit is handling (`NSApp.currentEvent`).
//! - Windows: the scancode of the key message, seen by a `WH_GETMESSAGE` hook on this one thread, which is there only
//!   while a [`PhysicalKeys`] is.
//! - Linux: neither X11 nor Wayland says it to a second reader, so it is looked up the other way round: the key that types
//!   this character in the layout in use, from the system's own layout files. Without them there is no answer.
//!
//! Text that some program types without a key has no answer either; the caller sends it as text.

use std::marker::PhantomData;

/// A key, and whether the layout here needed AltGr for it and the platform doesn't say so itself (Linux).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Physical {
    pub scancode: u16,
    pub altgr: bool,
}

/// Knows the key of the key event being handled, on the thread it was made on (the UI thread).
pub struct PhysicalKeys {
    os: os::Keys,
    _thread: PhantomData<*const ()>,
}

impl PhysicalKeys {
    pub fn start() -> PhysicalKeys {
        PhysicalKeys {
            os: os::Keys::start(),
            _thread: PhantomData,
        }
    }

    /// Call while handling a key-down. `name` and `typed` as GPUI reports them, `layout` as the system calls the layout
    /// in use (only Linux needs the three).
    pub fn key(&mut self, name: &str, typed: Option<&str>, layout: &str) -> Option<Physical> {
        self.os.key(name, typed, layout)
    }
}

/// Whether Num Lock is on; on where the platform has none (macOS) or doesn't say (Linux, where a digit arrives as a digit
/// anyway).
pub fn num_lock() -> bool {
    os::num_lock()
}

/// Whether the right Alt (Option) key alone is held, the one that is AltGr on a PC keyboard. False where it can't be told.
pub fn altgr() -> bool {
    os::altgr()
}

/// A macOS virtual key code as a set-1 scancode. `iso`: the keyboard has the ISO key beside the left Shift; macOS then
/// swaps the codes of that key and the one left of 1.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn scancode_of_mac(code: u16, iso: bool) -> Option<u16> {
    let code = match (code, iso) {
        (0x0A, true) => 0x32,
        (0x32, true) => 0x0A,
        (c, _) => c,
    };
    Some(match code {
        0x00 => 0x1E,   // A
        0x01 => 0x1F,   // S
        0x02 => 0x20,   // D
        0x03 => 0x21,   // F
        0x04 => 0x23,   // H
        0x05 => 0x22,   // G
        0x06 => 0x2C,   // Z
        0x07 => 0x2D,   // X
        0x08 => 0x2E,   // C
        0x09 => 0x2F,   // V
        0x0A => 0x56,   // beside the left Shift
        0x0B => 0x30,   // B
        0x0C => 0x10,   // Q
        0x0D => 0x11,   // W
        0x0E => 0x12,   // E
        0x0F => 0x13,   // R
        0x10 => 0x15,   // Y
        0x11 => 0x14,   // T
        0x12 => 0x02,   // 1
        0x13 => 0x03,   // 2
        0x14 => 0x04,   // 3
        0x15 => 0x05,   // 4
        0x16 => 0x07,   // 6
        0x17 => 0x06,   // 5
        0x18 => 0x0D,   // =
        0x19 => 0x0A,   // 9
        0x1A => 0x08,   // 7
        0x1B => 0x0C,   // -
        0x1C => 0x09,   // 8
        0x1D => 0x0B,   // 0
        0x1E => 0x1B,   // ]
        0x1F => 0x18,   // O
        0x20 => 0x16,   // U
        0x21 => 0x1A,   // [
        0x22 => 0x17,   // I
        0x23 => 0x19,   // P
        0x24 => 0x1C,   // Return
        0x25 => 0x26,   // L
        0x26 => 0x24,   // J
        0x27 => 0x28,   // '
        0x28 => 0x25,   // K
        0x29 => 0x27,   // ;
        0x2A => 0x2B,   // \
        0x2B => 0x33,   // ,
        0x2C => 0x35,   // /
        0x2D => 0x31,   // N
        0x2E => 0x32,   // M
        0x2F => 0x34,   // .
        0x30 => 0x0F,   // Tab
        0x31 => 0x39,   // Space
        0x32 => 0x29,   // `
        0x33 => 0x0E,   // Delete (Backspace)
        0x35 => 0x01,   // Escape
        0x40 => 0x68,   // F17
        0x41 => 0x53,   // keypad .
        0x43 => 0x37,   // keypad *
        0x45 => 0x4E,   // keypad +
        0x4B => 0xE035, // keypad /
        0x4C => 0xE01C, // keypad Enter
        0x4E => 0x4A,   // keypad -
        0x4F => 0x69,   // F18
        0x50 => 0x6A,   // F19
        0x51 => 0x59,   // keypad =
        0x52 => 0x52,   // keypad 0
        0x53 => 0x4F,
        0x54 => 0x50,
        0x55 => 0x51,
        0x56 => 0x4B,
        0x57 => 0x4C,
        0x58 => 0x4D,
        0x59 => 0x47,
        0x5A => 0x6B, // F20
        0x5B => 0x48,
        0x5C => 0x49,   // keypad 9
        0x5D => 0x7D,   // JIS yen
        0x5E => 0x73,   // JIS underscore
        0x5F => 0x7E,   // JIS keypad comma
        0x60 => 0x3F,   // F5
        0x61 => 0x40,   // F6
        0x62 => 0x41,   // F7
        0x63 => 0x3D,   // F3
        0x64 => 0x42,   // F8
        0x65 => 0x43,   // F9
        0x66 => 0x7B,   // JIS Eisu
        0x67 => 0x57,   // F11
        0x68 => 0x79,   // JIS Kana
        0x69 => 0x64,   // F13
        0x6A => 0x67,   // F16
        0x6B => 0x65,   // F14
        0x6D => 0x44,   // F10
        0x6E => 0xE05D, // menu
        0x6F => 0x58,   // F12
        0x71 => 0x66,   // F15
        0x72 => 0xE052, // Help (Insert)
        0x73 => 0xE047, // Home
        0x74 => 0xE049, // Page Up
        0x75 => 0xE053, // Forward Delete
        0x76 => 0x3E,   // F4
        0x77 => 0xE04F, // End
        0x78 => 0x3C,   // F2
        0x79 => 0xE051, // Page Down
        0x7A => 0x3B,   // F1
        0x7B => 0xE04B, // Left
        0x7C => 0xE04D, // Right
        0x7D => 0xE050, // Down
        0x7E => 0xE048, // Up
        _ => return None,
    })
}

/// The scancode in a Windows key message (its virtual key and `lparam`); `scan_of` finds the one of a virtual key that
/// came without (an on-screen keyboard).
#[cfg_attr(not(windows), allow(dead_code))]
fn scancode_of_message(vk: u16, lparam: isize, scan_of: impl Fn(u16) -> u16) -> Option<u16> {
    const VK_PAUSE: u16 = 0x13;
    const VK_NUMLOCK: u16 = 0x90;
    const VK_PACKET: u16 = 0xE7;
    // Text without a key; and the two whose scancode means the other one in a set-1 stream.
    if matches!(vk, VK_PACKET | VK_PAUSE | VK_NUMLOCK) {
        return None;
    }
    let scan = ((lparam >> 16) & 0xFF) as u16;
    if scan == 0 {
        return Some(scan_of(vk)).filter(|s| *s != 0);
    }
    let extended = lparam & (1 << 24) != 0;
    Some(if extended { 0xE000 | scan } else { scan })
}

/// The xkb layout and variant with this description, from the text of `evdev.lst`: "Russian" is `ru`, "German (no dead
/// keys)" is `de` with `nodeadkeys`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn xkb_names(list: &str, description: &str) -> Option<(String, String)> {
    let mut section = "";
    for line in list.lines() {
        if let Some(s) = line.strip_prefix('!') {
            section = s.trim();
            continue;
        }
        let Some((code, rest)) = line.trim().split_once(char::is_whitespace) else {
            continue;
        };
        let rest = rest.trim();
        let found = match section {
            "layout" if rest == description => (code, ""),
            "variant" => match rest.split_once(": ") {
                Some((layout, d)) if d.trim() == description => (layout, code),
                _ => continue,
            },
            _ => continue,
        };
        let plain = |s: &str| {
            s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        };
        return (plain(found.0) && plain(found.1)).then(|| (found.0.into(), found.1.into()));
    }
    None
}

/// The scancode of an X11 key code (evdev plus 8) in the block of keys that type.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn scancode_of_x11(code: u32) -> Option<u16> {
    match code.checked_sub(8)? {
        // 1 to 53, the main block, and 86, the key beside the left Shift: evdev kept the set-1 numbers.
        c @ (2..=13 | 16..=27 | 30..=41 | 43..=53 | 86) => u16::try_from(c).ok(),
        89 => Some(0x73),  // beside the right Shift (Brazil, Japan)
        124 => Some(0x7D), // yen
        _ => None,
    }
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod os {
    use super::{Physical, scancode_of_mac};
    use std::ffi::{CStr, c_char, c_void};

    type Id = *mut c_void;

    #[link(name = "objc")]
    unsafe extern "C" {
        fn objc_getClass(name: *const c_char) -> Id;
        fn sel_registerName(name: *const c_char) -> *const c_void;
        fn objc_msgSend();
    }

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGEventGetIntegerValueField(event: *const c_void, field: u32) -> i64;
    }

    #[link(name = "Carbon", kind = "framework")]
    unsafe extern "C" {
        fn LMGetKbdType() -> u8;
        fn KBGetLayoutType(keyboard: i16) -> u32;
    }

    unsafe extern "C" {
        fn pthread_main_np() -> i32;
    }

    const KEY_DOWN: usize = 10;
    const KEY_A: u16 = 0;
    /// `kCGEventSourceUnixProcessID`: the program that made the event, 0 for the keyboard.
    const SOURCE_PROCESS: u32 = 41;
    /// `kKeyboardISO`.
    const ISO: u32 = u32::from_be_bytes(*b"ISO ");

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

    pub struct Keys;

    impl Keys {
        pub fn start() -> Keys {
            Keys
        }

        pub fn key(&mut self, _: &str, _: Option<&str>, _: &str) -> Option<Physical> {
            // SAFETY: AppKit is used on the main thread only. `NSApp`'s `currentEvent` is alive while the event is
            // handled, which is now; `keyCode` is asked of a key-down only, where it is defined. `CGEvent` is null or
            // borrowed from that event.
            let (code, process, iso) = unsafe {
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
                let code = (send(event, c"keyCode") & 0xFFFF) as u16;
                let cg = send(event, c"CGEvent") as *const c_void;
                let process = if cg.is_null() {
                    0
                } else {
                    CGEventGetIntegerValueField(cg, SOURCE_PROCESS)
                };
                let iso = KBGetLayoutType(i16::from(LMGetKbdType())) == ISO;
                (code, process, iso)
            };
            // Programs that type text give every character the key code of A.
            if code == KEY_A && process != 0 {
                return None;
            }
            scancode_of_mac(code, iso).map(|scancode| Physical {
                scancode,
                altgr: false,
            })
        }
    }

    pub fn num_lock() -> bool {
        true
    }

    pub fn altgr() -> bool {
        crate::option_keys().is_some_and(|o| o.right && !o.left)
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod os {
    use super::{Physical, scancode_of_message};
    use std::cell::Cell;

    type Handle = *mut core::ffi::c_void;

    /// The start of `MSG`, all that is read of it.
    #[repr(C)]
    struct Msg {
        hwnd: Handle,
        message: u32,
        wparam: usize,
        lparam: isize,
    }

    type HookProc = unsafe extern "system" fn(i32, usize, isize) -> isize;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn SetWindowsHookExW(id: i32, proc: HookProc, module: Handle, thread: u32) -> Handle;
        fn UnhookWindowsHookEx(hook: Handle) -> i32;
        fn CallNextHookEx(hook: Handle, code: i32, wparam: usize, lparam: isize) -> isize;
        fn MapVirtualKeyW(code: u32, map: u32) -> u32;
        fn GetKeyState(vk: i32) -> i16;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentThreadId() -> u32;
    }

    const WH_GETMESSAGE: i32 = 3;
    const PM_REMOVE: usize = 1;
    const WM_KEYDOWN: u32 = 0x0100;
    const WM_SYSKEYDOWN: u32 = 0x0104;
    const MAPVK_VK_TO_VSC_EX: u32 = 4;
    const VK_NUMLOCK: i32 = 0x90;
    const VK_RMENU: i32 = 0xA5;

    thread_local! {
        /// The scancode of the key-down message this thread took last.
        static LAST: Cell<Option<u16>> = const { Cell::new(None) };
    }

    unsafe extern "system" fn hook(code: i32, wparam: usize, lparam: isize) -> isize {
        // Code 0 (`HC_ACTION`) with `PM_REMOVE`: the message is on its way to its window.
        if code == 0 && wparam == PM_REMOVE && lparam != 0 {
            // SAFETY: for this hook and code, `lparam` points to the `MSG` this thread is taking, valid for the call.
            let msg = unsafe { &*(lparam as *const Msg) };
            if matches!(msg.message, WM_KEYDOWN | WM_SYSKEYDOWN) {
                let scan_of = |vk: u16| {
                    // SAFETY: a table lookup by value.
                    unsafe { MapVirtualKeyW(u32::from(vk), MAPVK_VK_TO_VSC_EX) as u16 }
                };
                LAST.set(scancode_of_message(
                    (msg.wparam & 0xFFFF) as u16,
                    msg.lparam,
                    scan_of,
                ));
            }
        }
        // SAFETY: passes on what Windows gave this hook; the first argument is ignored.
        unsafe { CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam) }
    }

    pub struct Keys(Handle);

    impl Keys {
        pub fn start() -> Keys {
            LAST.set(None);
            // SAFETY: a hook on this thread alone, so its procedure needs no module; it is removed in `Drop`, on this
            // thread, since `PhysicalKeys` can't leave it.
            Keys(unsafe {
                SetWindowsHookExW(
                    WH_GETMESSAGE,
                    hook,
                    std::ptr::null_mut(),
                    GetCurrentThreadId(),
                )
            })
        }

        pub fn key(&mut self, _: &str, _: Option<&str>, _: &str) -> Option<Physical> {
            if self.0.is_null() {
                return None;
            }
            // Taken: a key event without a message of its own never gets the key before it.
            LAST.take().map(|scancode| Physical {
                scancode,
                altgr: false,
            })
        }
    }

    impl Drop for Keys {
        fn drop(&mut self) {
            LAST.set(None);
            if !self.0.is_null() {
                // SAFETY: the handle came from `SetWindowsHookExW` and is used once.
                unsafe { UnhookWindowsHookEx(self.0) };
            }
        }
    }

    pub fn num_lock() -> bool {
        // SAFETY: a query by value.
        unsafe { GetKeyState(VK_NUMLOCK) & 1 != 0 }
    }

    pub fn altgr() -> bool {
        // SAFETY: a query by value.
        unsafe { GetKeyState(VK_RMENU) < 0 }
    }
}

#[cfg(target_os = "linux")]
mod os {
    use super::{Physical, scancode_of_x11, xkb_names};
    use std::collections::HashMap;
    use xkbcommon::xkb;

    /// The layout in use and its keys by the character they type.
    #[derive(Default)]
    pub struct Keys {
        layout: String,
        by_char: HashMap<char, Physical>,
    }

    /// More would be no key list.
    const MAX_LIST: u64 = 4 << 20;

    fn list() -> Option<String> {
        use std::io::Read;
        let own = std::env::var_os("XKB_CONFIG_ROOT").map(std::path::PathBuf::from);
        let known = ["/usr/share/X11/xkb", "/usr/share/xkeyboard-config-2"].map(Into::into);
        own.into_iter().chain(known).find_map(|root| {
            let file = std::fs::File::open(root.join("rules/evdev.lst")).ok()?;
            let mut text = String::new();
            file.take(MAX_LIST).read_to_string(&mut text).ok()?;
            Some(text)
        })
    }

    fn keys_of(layout: &str) -> Option<HashMap<char, Physical>> {
        let (layout, variant) = xkb_names(&list()?, layout)?;
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let map = xkb::Keymap::new_from_names(
            &context,
            "evdev",
            "pc105",
            layout.as_str(),
            variant.as_str(),
            None,
            xkb::KEYMAP_COMPILE_NO_FLAGS,
        )?;
        let mut by_char = HashMap::new();
        // The plain character of a key before one that needs Shift, and that before AltGr.
        for level in 0..4 {
            for code in map.min_keycode().raw()..=map.max_keycode().raw() {
                let Some(scancode) = scancode_of_x11(code) else {
                    continue;
                };
                let key = xkb::Keycode::new(code);
                if level >= map.num_levels_for_key(key, 0) {
                    continue;
                }
                let [sym] = map.key_get_syms_by_level(key, 0, level) else {
                    continue;
                };
                let typed = char::from_u32(xkb::keysym_to_utf32(*sym));
                if let Some(c) = typed.filter(char::is_ascii_graphic) {
                    by_char.entry(c.to_ascii_lowercase()).or_insert(Physical {
                        scancode,
                        altgr: level >= 2,
                    });
                }
            }
        }
        Some(by_char)
    }

    impl Keys {
        pub fn start() -> Keys {
            Keys::default()
        }

        pub fn key(&mut self, name: &str, typed: Option<&str>, layout: &str) -> Option<Physical> {
            // GPUI names a key by the ASCII character it types, else by its place on a US keyboard.
            if typed.is_some_and(|t| !t.is_ascii()) {
                return None;
            }
            let mut chars = name.chars();
            let (Some(c), None) = (chars.next(), chars.next()) else {
                return None;
            };
            if self.layout != layout {
                self.by_char = keys_of(layout).unwrap_or_default();
                self.layout = layout.to_owned();
            }
            self.by_char.get(&c.to_ascii_lowercase()).copied()
        }
    }

    pub fn num_lock() -> bool {
        true
    }

    pub fn altgr() -> bool {
        false
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// With the system's layout files (every desktop has them; without, there is nothing to look up).
        #[test]
        fn a_german_keyboard_has_y_and_z_the_other_way_round() {
            if list().is_none() {
                eprintln!("no xkb layout files here: not tested");
                return;
            }
            let mut k = Keys::start();
            let mut key = |name: &str, typed: Option<&str>| k.key(name, typed, "German");
            let plain = |scancode| {
                Some(Physical {
                    scancode,
                    altgr: false,
                })
            };
            assert_eq!(key("z", Some("z")), plain(0x15));
            assert_eq!(key("z", None), plain(0x15), "Ctrl+Z");
            assert_eq!(key("y", Some("Y")), plain(0x2C));
            assert_eq!(
                key("@", Some("@")),
                Some(Physical {
                    scancode: 0x10,
                    altgr: true
                })
            );
            assert_eq!(key("[", Some("ü")), None, "named by its place already");
            assert_eq!(key("enter", None), None);
        }
    }
}

#[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
mod os {
    pub struct Keys;

    impl Keys {
        pub fn start() -> Keys {
            Keys
        }

        pub fn key(&mut self, _: &str, _: Option<&str>, _: &str) -> Option<super::Physical> {
            None
        }
    }

    pub fn num_lock() -> bool {
        true
    }

    pub fn altgr() -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mac_key_codes_are_scancodes_and_no_two_are_one() {
        assert_eq!(scancode_of_mac(0x00, false), Some(0x1E));
        assert_eq!(scancode_of_mac(0x7B, false), Some(0xE04B));
        // Left of 1, and beside the left Shift.
        assert_eq!(scancode_of_mac(0x32, false), Some(0x29));
        assert_eq!(scancode_of_mac(0x0A, true), Some(0x29));
        assert_eq!(scancode_of_mac(0x32, true), Some(0x56));
        assert_eq!(scancode_of_mac(0x37, false), None, "Cmd is a modifier");
        for iso in [false, true] {
            let mut all: Vec<u16> = (0..=0xFF).filter_map(|c| scancode_of_mac(c, iso)).collect();
            let n = all.len();
            all.sort_unstable();
            all.dedup();
            assert_eq!(all.len(), n);
        }
    }

    #[test]
    fn windows_key_messages_have_the_scancode() {
        let none = |_| 0;
        assert_eq!(scancode_of_message(0x41, 0x001E_0001, none), Some(0x1E));
        // Repeated, and with the extended bit: the left arrow, not the keypad's 4.
        assert_eq!(scancode_of_message(0x25, 0x414B_0001, none), Some(0xE04B));
        assert_eq!(scancode_of_message(0xE7, 0x0444_0001, none), None, "text");
        assert_eq!(scancode_of_message(0x41, 1, |_| 0x1E), Some(0x1E));
        assert_eq!(scancode_of_message(0x41, 1, none), None);
        assert_eq!(scancode_of_message(0x90, 0x0145_0001, none), None);
    }

    #[test]
    fn a_layouts_description_has_an_xkb_name() {
        let list = "! model\n  pc105           Generic 105-key PC\n\n! layout\n  us              English (US)\n  \
                    de              German\n  ru              Russian\n\n! variant\n  \
                    nodeadkeys      de: German (no dead keys)\n  phonetic        ru: Russian (phonetic)\n  \
                    bad/../x        ru: Odd\n\n! option\n  grp             Switching to another layout\n";
        let names = |d| xkb_names(list, d);
        let of = |l: &str, v: &str| Some((l.to_string(), v.to_string()));
        assert_eq!(names("Russian"), of("ru", ""));
        assert_eq!(names("German (no dead keys)"), of("de", "nodeadkeys"));
        assert_eq!(names("Generic 105-key PC"), None);
        assert_eq!(names("Odd"), None);
        assert_eq!(names("unknown"), None);
    }

    #[test]
    fn x11_key_codes_are_scancodes_in_the_typing_block() {
        assert_eq!(scancode_of_x11(24), Some(0x10)); // Q
        assert_eq!(scancode_of_x11(29), Some(0x15)); // Y
        assert_eq!(scancode_of_x11(94), Some(0x56)); // beside the left Shift
        assert_eq!(scancode_of_x11(36), None, "Enter has a name");
        assert_eq!(scancode_of_x11(3), None);
    }

    /// Off the UI thread, as every test is, there is no key and nothing breaks.
    #[test]
    fn without_a_key_event_there_is_no_key() {
        let mut k = PhysicalKeys::start();
        assert_eq!(k.key("a", Some("ф"), "Russian"), None);
        let _ = (num_lock(), altgr());
    }
}
