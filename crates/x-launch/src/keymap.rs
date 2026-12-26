//! Which compiled keymap the server gets. It takes one at its start and does not follow a later switch.

/// The keymap file for Windows' keyboard layout handle (`HKL`). Four layouts are compiled; everything else, and every
/// layout without Latin letters, gets the US one: since a switch isn't followed, a Cyrillic keymap would leave no way to
/// type a command.
pub fn for_layout(hkl: usize) -> &'static str {
    let high = ((hkl >> 16) & 0xffff) as u16;
    match high {
        0x0809 => "gb.xkm",
        0x0407 | 0x0c07 | 0x1007 => "de.xkm",
        0x040c => "fr.xkm",
        _ => "us.xkm",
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
}
