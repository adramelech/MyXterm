//! Which compiled keymap the server gets. It takes one at its start and does not follow a later switch.
//!
//! `keymaps/*.xkm` come from X.Org's xkeyboard-config; `packaging/windows/x-server/build.sh` compiles them anew and fails when
//! one of them differs.

/// The keymap file for Windows' keyboard layout handle (`HKL`). Four layouts are compiled; everything else, and every
/// layout without Latin letters, gets the US one: since a switch isn't followed, a Cyrillic keymap would leave no way to
/// type a command.
fn for_layout(hkl: usize) -> &'static str {
    let high = ((hkl >> 16) & 0xffff) as u16;
    match high {
        0x0809 => "gb.xkm",
        0x0407 | 0x0c07 | 0x1007 => "de.xkm",
        0x040c => "fr.xkm",
        _ => "us.xkm",
    }
}

/// The keymap itself, for the same handle.
pub fn compiled(hkl: usize) -> &'static [u8] {
    match for_layout(hkl) {
        "gb.xkm" => include_bytes!("../keymaps/gb.xkm"),
        "de.xkm" => include_bytes!("../keymaps/de.xkm"),
        "fr.xkm" => include_bytes!("../keymaps/fr.xkm"),
        _ => include_bytes!("../keymaps/us.xkm"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_layouts_and_us_for_the_rest() {
        for (hkl, want) in [
            (0x0409_0409, "us.xkm"),
            (0x0809_0809, "gb.xkm"),
            (0x0407_0407, "de.xkm"),
            (0x0409_0407, "us.xkm"), // German language with the US layout
            (0x0807_0807, "us.xkm"), // Swiss
            (0x0419_0419, "us.xkm"),
            (0xf002_0409, "us.xkm"), // Dvorak
            (0, "us.xkm"),
        ] {
            assert_eq!(for_layout(hkl), want, "{hkl:x}");
        }
        assert_eq!(for_layout(0xffff_ffff_f012_0409_usize), "us.xkm");
    }

    /// The server numbers keys as in its `hw/xwin/winkeynames.h`, plus 8. With evdev's numbers the letters were right and
    /// the arrows were not (BUG-264).
    #[test]
    fn the_keys_have_the_numbers_the_server_sends() {
        for hkl in [0x0409_0409, 0x0809_0809, 0x0407_0407, 0x040c_040c] {
            let map = compiled(hkl);
            let find = |from: usize, name: &[u8; 4]| {
                let at = map[from..].windows(4).position(|w| w == name);
                from + at.unwrap_or_else(|| panic!("{hkl:x}: no {name:?}"))
            };
            // The names of all keys in order, four bytes each.
            let esc = find(0, b"ESC\0");
            for (name, sent) in [
                (b"FK11", 87),
                (b"FK12", 88),
                (b"HOME", 89),
                (b"UP\0\0", 90),
                (b"PGUP", 91),
                (b"LEFT", 92),
                (b"RGHT", 94),
                (b"END\0", 95),
                (b"DOWN", 96),
                (b"PGDN", 97),
                (b"INS\0", 98),
                (b"DELE", 99),
                (b"KPEN", 100),
                (b"RCTL", 101),
                (b"PAUS", 102),
                (b"PRSC", 103),
                (b"KPDV", 104),
                (b"RALT", 105),
                (b"LWIN", 107),
                (b"RWIN", 108),
            ] {
                let at = find(esc, name);
                assert_eq!((at - esc) / 4 + 9, sent + 8, "{hkl:x} {name:?}");
            }
        }
    }

    #[test]
    fn every_keymap_is_one_and_fits_into_the_start_block() {
        let all = [0x0409_0409, 0x0809_0809, 0x0407_0407, 0x040c_040c].map(compiled);
        for (i, k) in all.iter().enumerate() {
            assert!(k.starts_with(b"\x0fmkx") && k.len() <= myxterm_x_server::KEYMAP_MAX);
            assert!(!all[..i].contains(k));
        }
    }
}
