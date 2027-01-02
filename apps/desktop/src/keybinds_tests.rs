//! The table against the shortcuts MyXterm had before they could be changed, what is shown against what is bound, and
//! the file.

use super::*;
use gpui::{KeyContext, Keystroke, NoAction, TestAppContext};

/// Every binding of macOS on the day the table was made: key, action, context. Written out from the list the table
/// replaced. It changes only when a default changes on purpose.
const MAC: &str = "\
cmd-q Quit
cmd-t NewTab
cmd-w CloseTab
cmd-shift-] NextTab
cmd-shift-[ PrevTab
ctrl-tab NextTab
ctrl-shift-tab PrevTab
shift-right NextTab ShiftArrows && !TextInput && !SecureInput && !FindBar && !SessionTree && !WebTab && !copy_mode
shift-left PrevTab ShiftArrows && !TextInput && !SecureInput && !FindBar && !SessionTree && !WebTab && !copy_mode
cmd-k OpenPalette
cmd-o OpenPalette
cmd-c Copy
cmd-v Paste
cmd-shift-k ClearScrollback
cmd-= ZoomIn
cmd-+ ZoomIn
cmd-- ZoomOut
cmd-0 ZoomReset
cmd-b ToggleSidebar
ctrl-cmd-f ToggleFullScreen
ctrl-cmd-l LockApp
cmd-shift-m OpenCommander
cmd-shift-l ToggleFiles
cmd-shift-h ShowHosts
cmd-n NewSession
cmd-e EditSession
cmd-d SplitRight
cmd-shift-d SplitDown
cmd-] NextPane
cmd-[ PrevPane
cmd-alt-i ToggleMultiInput
shift-f10 SessionActions !Terminal && !TextInput
cmd-shift-r RenameTab
cmd-shift-left MoveTabLeft Workspace && !TextInput && !SecureInput
cmd-shift-right MoveTabRight Workspace && !TextInput && !SecureInput
cmd-f Find
cmd-f FocusSessionFilter SessionTree
cmd-shift-n NewFolder SessionTree
cmd-z TreeUndo SessionTree
cmd-a TreeSelectAll SessionTree
cmd-x TreeCut SessionTree
cmd-v TreePaste SessionTree
cmd-shift-p OpenPalette
cmd-, OpenSettings
f6 FocusWebControls WebTab
cmd-l FocusWebControls WebTab
tab FocusNextControl Workspace && !Terminal && !TextInput && !SecureInput && !FilesList && !FindBar && !UpdateSheet && !CardKeys
shift-tab FocusPrevControl Workspace && !Terminal && !TextInput && !SecureInput && !FilesList && !FindBar && !UpdateSheet && !CardKeys
cmd-up PrevPrompt Terminal
cmd-down NextPrompt Terminal
cmd-alt-left ScrollLeft Terminal && long_lines
cmd-alt-right ScrollRight Terminal && long_lines
cmd-j SuggestCommand Terminal && command_suggestions
cmd-alt-l ToggleWatchOnly Terminal
ctrl-shift-space CopyMode Terminal
cmd-alt-b SendBreak Terminal
cmd-alt-p SendSavedPassword Terminal
cmd-alt-u SendRootPassword Terminal
cmd-m Minimize
cmd-h HideApp
cmd-alt-h HideOthers
cmd-alt-n MoveTabToNewWindow
cmd-ctrl-left ResizePaneLeft Terminal
cmd-ctrl-right ResizePaneRight Terminal
cmd-ctrl-up ResizePaneUp Terminal
cmd-ctrl-down ResizePaneDown Terminal
cmd-1 SelectTab1
cmd-2 SelectTab2
cmd-3 SelectTab3
cmd-4 SelectTab4
cmd-5 SelectTab5
cmd-6 SelectTab6
cmd-7 SelectTab7
cmd-8 SelectTab8
cmd-9 SelectTab9";

/// The same for Windows and Linux.
const OTHER: &str = "\
ctrl-shift-q Quit
ctrl-shift-t NewTab
ctrl-shift-w CloseTab
ctrl-pagedown NextTab
ctrl-pageup PrevTab
ctrl-tab NextTab
ctrl-shift-tab PrevTab
shift-right NextTab ShiftArrows && !TextInput && !SecureInput && !FindBar && !SessionTree && !WebTab && !copy_mode
shift-left PrevTab ShiftArrows && !TextInput && !SecureInput && !FindBar && !SessionTree && !WebTab && !copy_mode
ctrl-shift-k OpenPalette
ctrl-shift-o OpenPalette
ctrl-shift-c Copy
ctrl-shift-v Paste
ctrl-alt-k ClearScrollback
ctrl-= ZoomIn
ctrl-+ ZoomIn
ctrl-- ZoomOut
ctrl-0 ZoomReset
ctrl-shift-b ToggleSidebar
f11 ToggleFullScreen
ctrl-shift-f12 LockApp
ctrl-shift-m OpenCommander
ctrl-shift-l ToggleFiles
ctrl-shift-h ShowHosts
ctrl-shift-n NewSession
ctrl-shift-e EditSession
ctrl-shift-d SplitRight
ctrl-shift-s SplitDown
alt-] NextPane split_tab
alt-[ PrevPane split_tab
ctrl-shift-i ToggleMultiInput
shift-f10 SessionActions !Terminal && !TextInput
ctrl-shift-f2 RenameTab
ctrl-alt-pageup MoveTabLeft Workspace && !TextInput && !SecureInput
ctrl-alt-pagedown MoveTabRight Workspace && !TextInput && !SecureInput
ctrl-shift-f Find
ctrl-shift-f FocusSessionFilter SessionTree
ctrl-shift-n NewFolder SessionTree
ctrl-z TreeUndo SessionTree
ctrl-a TreeSelectAll SessionTree
ctrl-x TreeCut SessionTree
ctrl-v TreePaste SessionTree
ctrl-shift-p OpenPalette
ctrl-shift-, OpenSettings
f6 FocusWebControls WebTab
ctrl-l FocusWebControls WebTab
tab FocusNextControl Workspace && !Terminal && !TextInput && !SecureInput && !FilesList && !FindBar && !UpdateSheet && !CardKeys
shift-tab FocusPrevControl Workspace && !Terminal && !TextInput && !SecureInput && !FilesList && !FindBar && !UpdateSheet && !CardKeys
ctrl-shift-pageup PrevPrompt Terminal
ctrl-shift-pagedown NextPrompt Terminal
ctrl-shift-home ScrollLeft Terminal && long_lines
ctrl-shift-end ScrollRight Terminal && long_lines
ctrl-shift-j SuggestCommand Terminal && command_suggestions
ctrl-shift-r ToggleWatchOnly Terminal
ctrl-shift-space CopyMode Terminal
ctrl-shift-f9 SendBreak Terminal
ctrl-shift-f8 SendSavedPassword Terminal
ctrl-shift-f7 SendRootPassword Terminal
ctrl-pagedown NoAction Terminal && ctrl_page_to_program
ctrl-pageup NoAction Terminal && ctrl_page_to_program
shift-insert Paste
ctrl-insert Copy
ctrl-c Copy FilesPanel
ctrl-c Copy Compare
ctrl-shift-n NewFolder FilesPanel
ctrl-< OpenSettings
alt-1 SelectTab1
alt-2 SelectTab2
alt-3 SelectTab3
alt-4 SelectTab4
alt-5 SelectTab5
alt-6 SelectTab6
alt-7 SelectTab7
alt-8 SelectTab8
alt-9 SelectTab9
alt-1 NoAction Terminal && alt_digits_to_program
alt-2 NoAction Terminal && alt_digits_to_program
alt-3 NoAction Terminal && alt_digits_to_program
alt-4 NoAction Terminal && alt_digits_to_program
alt-5 NoAction Terminal && alt_digits_to_program
alt-6 NoAction Terminal && alt_digits_to_program
alt-7 NoAction Terminal && alt_digits_to_program
alt-8 NoAction Terminal && alt_digits_to_program
alt-9 NoAction Terminal && alt_digits_to_program";

fn context(b: &KeyBinding) -> String {
    b.predicate().map(|p| p.to_string()).unwrap_or_default()
}

fn action(b: &KeyBinding) -> &'static str {
    b.action().name().rsplit("::").next().unwrap_or_default()
}

/// (key, action, context), in the order they are added.
fn list(b: &[KeyBinding]) -> Vec<(Keystroke, &'static str, String)> {
    b.iter()
        .map(|b| {
            let [k] = b.keystrokes() else {
                panic!("one key each")
            };
            (k.inner().clone(), action(b), context(b))
        })
        .collect()
}

/// Nothing changed by the user: the bindings are the old ones, and where two share a key, or one action has several, in
/// the old order (the later one wins at the same depth; menus show an action's first).
#[test]
fn without_changes_the_bindings_are_the_ones_from_before() {
    for (mac, text) in [(true, MAC), (false, OTHER)] {
        let old: Vec<_> = text
            .lines()
            .map(|l| {
                let mut w = l.splitn(3, ' ');
                let key = Keystroke::parse(w.next().unwrap()).unwrap();
                let action = w.next().unwrap();
                // Through GPUI's own parser: it writes a context its own way.
                let at = w.next().unwrap_or_default();
                let at = context(&KeyBinding::new(
                    "a",
                    NoAction,
                    Some(at).filter(|a| !a.is_empty()),
                ));
                (key, action, at)
            })
            .collect();
        let new = list(&bindings_of(&Keymap::default(), mac));
        // The App Store edition has no local terminal: that chord asks where to connect.
        let here = |a| match a {
            "NewTab" if crate::edition::STORE => "QuickConnect",
            a => a,
        };
        let old: Vec<_> = (old.into_iter()).map(|o| (o.0, here(o.1), o.2)).collect();
        assert_eq!(new.len(), old.len(), "mac: {mac}");
        for o in &old {
            assert!(
                new.iter().any(|n| (&n.0, n.1, &n.2) == (&o.0, o.1, &o.2)),
                "{o:?} is gone (mac: {mac})"
            );
            let same = |l: &[(Keystroke, &'static str, String)]| -> Vec<(String, String)> {
                (l.iter().filter(|x| x.0 == o.0))
                    .map(|x| (x.1.to_string(), x.2.clone()))
                    .collect()
            };
            let of_action = |l: &[(Keystroke, &'static str, String)]| -> Vec<Keystroke> {
                (l.iter()
                    .filter(|x| x.1 == o.1 && x.1 != "NoAction" && x.2 == o.2))
                .map(|x| x.0.clone())
                .collect()
            };
            let old: Vec<_> = (old.iter())
                .map(|x| (x.0.clone(), leak(x.1), x.2.clone()))
                .collect();
            assert_eq!(same(&new), same(&old), "{o:?}");
            // `ctrl-<` was the last of the list; it is Ctrl+Shift+, in the form Windows and Linux report.
            assert_eq!(of_action(&new), of_action(&old), "{o:?}");
        }
    }
}

fn leak(s: &str) -> &'static str {
    s.to_string().leak()
}

/// The table names every command of the palette once, with that command's own action, and every id once.
#[test]
fn every_command_of_the_palette_is_in_the_table() {
    let cmds = palette::commands();
    for mac in [true, false] {
        let mut ids = std::collections::HashSet::new();
        for d in defs(mac) {
            assert!(ids.insert(d.id), "{} twice", d.id);
            assert!(
                d.id.chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'),
                "{}",
                d.id
            );
            assert_eq!(d.cmd.is_empty(), extra(d.id).is_some(), "{}", d.id);
            for k in if mac { d.mac } else { d.other } {
                let c = Chord::parse(k).unwrap_or_else(|| panic!("{k}"));
                assert_eq!(c.clone().canonical(mac), c, "{k} is written as it is kept");
            }
        }
    }
    let here = defs(platform::IS_MAC);
    for c in &cmds {
        let of: Vec<&Def> = here.iter().filter(|d| d.cmd == row_of(c.id)).collect();
        assert_eq!(of.len(), 1, "{} in keybinds::defs", c.id);
        let bound = (of[0].bind)("f1", None);
        assert_eq!(bound.action().name(), (c.action)().name(), "{}", c.id);
    }
    for d in here.iter().filter(|d| !d.cmd.is_empty()) {
        assert!(cmds.iter().any(|c| c.id == d.cmd), "{} has no row", d.id);
    }
}

/// Reads a label as a person does: "⌘⇧K", "Ctrl+Shift+K".
fn typed(label: &'static str) -> Keystroke {
    let mut keys = palette::shortcut_keys(label);
    let key = keys.pop().expect("a key");
    let mut k = Keystroke {
        key: match key {
            "↑" => "up".into(),
            "↓" => "down".into(),
            "←" => "left".into(),
            "→" => "right".into(),
            "PgUp" => "pageup".into(),
            "PgDn" => "pagedown".into(),
            "↩" => "enter".into(),
            "⌫" => "backspace".into(),
            "Del" => "delete".into(),
            "Esc" => "escape".into(),
            k => k.to_lowercase(),
        },
        ..Keystroke::default()
    };
    for m in keys {
        match m {
            "⌃" | "Ctrl" => k.modifiers.control = true,
            "⌘" => k.modifiers.platform = true,
            "⌥" | "Alt" => k.modifiers.alt = true,
            "⇧" | "Shift" => k.modifiers.shift = true,
            other => panic!("{other} in {label}"),
        }
    }
    k
}

/// What a menu, a tooltip or the palette shows for a command is a key that runs it.
fn shown_is_bound(map: &Keymap, mac: bool) {
    let b = bindings_of(map, mac);
    for (d, c) in defs(mac).iter().zip(commands(mac)) {
        let name = (d.bind)("f1", None).action().name();
        for chord in map.keys(c) {
            let label = shown(&chord, mac).label;
            let k = typed(label);
            assert!(
                b.iter().any(|b| b.action().name() == name
                    && b.match_keystrokes(std::slice::from_ref(&k)) == Some(false)),
                "{}: \"{label}\" ({k:?}) runs something else (mac: {mac})",
                d.id
            );
        }
    }
}

#[test]
fn no_shown_shortcut_differs_from_its_binding() {
    for mac in [true, false] {
        shown_is_bound(&Keymap::default(), mac);
        let mut map = Keymap::default();
        for (id, key) in if mac {
            [
                ("settings", "ctrl-alt-shift-cmd-."),
                ("connect", "cmd-pageup"),
                ("tunnels", "cmd-+"),
            ]
        } else {
            [
                ("settings", "ctrl-shift-;"),
                ("connect", "ctrl-shift-f5"),
                ("tunnels", "ctrl-shift-+"),
            ]
        } {
            // Taken where a default has it ("cmd-+").
            map.add(commands(mac), id, Chord::parse(key).unwrap(), true, mac)
                .unwrap_or_else(|e| panic!("{id} {key}: {e:?}"));
        }
        shown_is_bound(&map, mac);
    }
    // The labels other places show, by the ids they use.
    let mac = platform::IS_MAC;
    for (id, other, on_mac) in [
        ("a-palette", "Ctrl+Shift+K", "⌘K"),
        ("a-clear", "Ctrl+Alt+K", "⌘⇧K"),
        ("a-multi", "Ctrl+Shift+I", "⌘⌥I"),
        ("a-fullscreen", "F11", "⌃⌘F"),
        ("a-next-prompt", "Ctrl+Shift+PgDn", "⌘↓"),
        ("a-settings", "Ctrl+Shift+,", "⌘,"),
        ("tree-new-folder", "Ctrl+Shift+N", "⌘⇧N"),
        ("send-break", "Ctrl+Shift+F9", "⌘⌥B"),
    ] {
        assert_eq!(label(id), if mac { on_mac } else { other }, "{id}");
    }
    assert_eq!(label("a-tunnels"), "");
    assert_eq!(
        short_caps("a-files"),
        if mac {
            ["⌘", "⇧", "L"]
        } else {
            ["Ctrl", "⇧", "L"]
        }
    );
    assert_eq!(
        labels("web-tab-controls"),
        if mac { "F6 / ⌘L" } else { "F6 / Ctrl+L" }
    );
    assert!(how("tunnels").contains("Tunnels"), "{}", how("tunnels"));
}

/// Nothing else in the app spells a changeable shortcut out: every place asks this module.
#[test]
fn no_other_source_file_spells_a_shortcut_out() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/src");
    let mut bad = Vec::new();
    let shown: Vec<(&'static str, &'static str)> = [true, false]
        .into_iter()
        .flat_map(|mac| {
            (commands(mac).iter().filter(|c| c.place != "WebTab")).flat_map(move |c| {
                (c.default.iter())
                    .filter_map(move |k| Some((c.id, shown(&Chord::parse(k)?, mac).label)))
            })
        })
        // Settings that decide about just these usual keys name them.
        .filter(|(id, l)| {
            !l.starts_with("Ctrl+Pg")
                && !(l.starts_with("Alt+") && (id.starts_with("tab-") || *id == "last-tab"))
        })
        // The clipboard's keys in text fields and file lists are those fields' own.
        .filter(|(id, l)| {
            !id.starts_with("tree-") && !(l.starts_with('⌘') && ["copy", "paste"].contains(id))
        })
        .filter(|(_, l)| !["⌃⇥", "Ctrl+Tab", "Ctrl+Shift+Tab", "⇧F10", "Shift+F10"].contains(l))
        .collect();
    for f in std::fs::read_dir(dir).unwrap().flatten() {
        let name = f.file_name().to_string_lossy().into_owned();
        if !name.ends_with(".rs") || name.contains("test") || name == "keybinds.rs" {
            continue;
        }
        let text = std::fs::read_to_string(f.path()).unwrap();
        // Code only: no tests at the end of the file, no comments.
        let code = (text.match_indices("\n#[cfg(test)]\n"))
            .find(|(i, t)| {
                let mut after = text[i + t.len()..].lines();
                after
                    .find(|l| !l.starts_with("#["))
                    .is_some_and(|l| l.starts_with("mod ") || l.starts_with("pub(crate) mod "))
            })
            .map_or(text.as_str(), |(i, _)| &text[..i]);
        for (n, line) in code.lines().enumerate() {
            let line = line.trim_start();
            if line.starts_with("//") || line.contains("// l10n: not-ui key caps") {
                continue;
            }
            for (id, l) in &shown {
                let whole = |i: usize| {
                    let next = line[i + l.len()..].chars().next();
                    let before = line[..i].chars().next_back();
                    !next.is_some_and(|c| c.is_alphanumeric())
                        && !before.is_some_and(|c| c.is_alphanumeric() || "⌘⇧⌥⌃+".contains(c))
                };
                if l.chars().count() > 1
                    && line.contains('"')
                    && line.match_indices(l).any(|(i, _)| whole(i))
                {
                    bad.push(format!("{name}:{}: {l} ({id})", n + 1));
                }
            }
        }
    }
    assert!(bad.is_empty(), "ask keybinds::label:\n{}", bad.join("\n"));
}

/// Every id a place asks a label for exists (in a release build an unknown one would show nothing).
#[test]
fn every_label_asked_for_has_a_command() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/src");
    let mut asked = 0;
    for f in std::fs::read_dir(dir).unwrap().flatten() {
        let text = std::fs::read_to_string(f.path()).unwrap_or_default();
        for call in ["label", "caps", "short_caps", "labels", "how", "label_on"] {
            for part in text.split(&format!("keybinds::{call}(\"")).skip(1) {
                let id = part.split('"').next().unwrap();
                asked += 1;
                assert!(known(id), "{id} in {:?}", f.file_name());
            }
        }
    }
    assert!(asked > 25, "{asked}");
}

/// A shortcut of the user's works where the command works, in a split or not, in a terminal or not; only the usual ones
/// are held back for the program.
#[test]
fn a_chosen_key_has_no_guard_a_default_needs() {
    let at = |names: &[&str]| -> Vec<KeyContext> {
        names
            .iter()
            .map(|n| KeyContext::parse(n).unwrap())
            .collect()
    };
    let mac = false;
    let mut map = Keymap::default();
    for (id, key) in [
        ("next-pane", "ctrl-shift-y"),
        ("session-actions", "ctrl-shift-f10"),
        ("send-break", "ctrl-shift-f11"),
        ("move-tab-left", "ctrl-shift-f3"),
    ] {
        map.add(commands(mac), id, Chord::parse(key).unwrap(), false, mac)
            .unwrap();
    }
    let mut keymap = gpui::Keymap::new(bindings_of(&map, mac));
    keymap.add_bindings(text_input::key_bindings());
    let runs = |key: &str, names: &[&str]| -> Option<String> {
        let k = Keystroke::parse(kept(key)).unwrap();
        let (b, _) = keymap.bindings_for_input(&[k], &at(names));
        Some(action(b.first()?).to_string())
    };
    let terminal = ["Workspace", "Terminal"];
    assert_eq!(runs("alt-]", &terminal), None, "nano's, unsplit");
    assert_eq!(runs("ctrl-shift-y", &terminal).as_deref(), Some("NextPane"));
    assert_eq!(runs("shift-f10", &terminal), None);
    assert_eq!(
        runs("ctrl-shift-f10", &terminal).as_deref(),
        Some("SessionActions")
    );
    assert_eq!(
        runs("ctrl-shift-f11", &terminal).as_deref(),
        Some("SendBreak")
    );
    assert_eq!(runs("ctrl-shift-f11", &["Workspace"]), None);
    assert_eq!(
        runs("ctrl-shift-f3", &["Workspace"]).as_deref(),
        Some("MoveTabLeft")
    );
    assert_eq!(runs("ctrl-shift-f3", &["Workspace", "SecureInput"]), None);
}

/// Copy and Paste with other keys: ⌘C and ⌘V still do what the file lists and their name fields say.
#[test]
fn file_lists_keep_their_clipboard_keys() {
    let mut map = Keymap::default();
    let k = |s| Chord::parse(s).unwrap();
    for (id, old, new) in [
        ("copy", "cmd-c", "ctrl-cmd-c"),
        ("paste", "cmd-v", "ctrl-cmd-v"),
    ] {
        map.remove(commands(true), id, &k(old));
        map.add(commands(true), id, k(new), false, true).unwrap();
    }
    // The freed keys now run something else.
    map.add(commands(true), "tunnels", k("cmd-c"), false, true)
        .unwrap();
    let mut keymap = gpui::Keymap::new(bindings_of(&map, true));
    keymap.add_bindings(text_input::key_bindings());
    let runs = |key: &str, at: &str| -> Vec<String> {
        let at = [
            KeyContext::parse("Workspace").unwrap(),
            KeyContext::parse(at).unwrap(),
        ];
        let (b, _) = keymap.bindings_for_input(&[Keystroke::parse(kept(key)).unwrap()], &at);
        b.iter().map(|b| b.action().name().to_string()).collect()
    };
    assert_eq!(runs("cmd-c", "FilesList FilesPanel")[0], "myxterm::Copy");
    assert_eq!(runs("cmd-c", "Terminal")[0], "myxterm::OpenTunnels");
    assert!(runs("cmd-v", "TextInput").contains(&"myxterm::Paste".to_string()));
}

fn file(name: &str) -> (PathBuf, PathBuf) {
    let dir = std::env::temp_dir().join(format!("myxterm-keys-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(FILE);
    (dir, path)
}

/// Two chords no default has, for this system.
fn free() -> (Chord, Chord) {
    let k = |mac, other| Chord::parse(platform::key(mac, other)).unwrap();
    (
        k("ctrl-cmd-y", "ctrl-shift-y"),
        k("ctrl-cmd-j", "ctrl-shift-x"),
    )
}

/// On every system, whichever runs this: a new default that takes one of them shows here first.
#[test]
fn the_free_chords_are_free_everywhere() {
    for (mac, chords) in [
        (true, ["ctrl-cmd-y", "ctrl-cmd-j"]),
        (false, ["ctrl-shift-y", "ctrl-shift-x"]),
    ] {
        for chord in chords {
            let c = Chord::parse(chord).unwrap();
            assert_eq!(myxterm_keymap::refused(&c, mac), None, "{chord}");
            let taken = commands(mac)
                .iter()
                .find(|d| (d.default.iter()).any(|k| Chord::parse(k).is_some_and(|k| k == c)));
            assert!(taken.is_none(), "{chord} is {}'s", taken.unwrap().id);
        }
    }
}

/// The one state of the process: these tests take turns (cargo test runs them in threads).
fn alone() -> std::sync::MutexGuard<'static, ()> {
    static TURN: Mutex<()> = Mutex::new(());
    TURN.lock().unwrap_or_else(|e| e.into_inner())
}

struct Clean(PathBuf);

impl Drop for Clean {
    fn drop(&mut self) {
        let mut s = STATE.write().unwrap_or_else(|e| e.into_inner());
        s.map = Keymap::default();
        s.first = first_chords(&s.map);
        s.source = Source::Memory;
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn a_change_is_saved_read_back_and_shown() {
    let _turn = alone();
    let (dir, path) = file("round");
    let _clean = Clean(dir);
    assert_eq!(load_from(path.clone()), None);
    assert!(!path.exists(), "looking writes nothing");
    let (y, j) = free();
    let add = |id, chord: &Chord, take| {
        edit(&Edit::Add {
            id,
            chord: chord.clone(),
            take,
        })
    };
    add("tunnels", &y, false).unwrap();
    assert_eq!(label("a-tunnels"), shown(&y, platform::IS_MAC).label);
    let cmds = palette::commands();
    let row = cmds.iter().find(|c| c.id == "a-tunnels").unwrap();
    assert_eq!(row.shortcut, label("tunnels"));
    // Taken: nothing changes until it is confirmed.
    assert!(matches!(
        add("credentials", &y, false),
        Err(Fail::Keys(Error::Taken("tunnels")))
    ));
    add("credentials", &j, false).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    // The next start.
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.starts_with("# "), "{text}");
    assert_eq!(load_from(path.clone()), None);
    assert_eq!(label("tunnels"), shown(&y, platform::IS_MAC).label);
    assert_eq!(label("credentials"), shown(&j, platform::IS_MAC).label);
    // Another MyXterm changed the file: both changes stay.
    std::fs::write(&path, text.replace("tunnels", "about")).unwrap();
    edit(&Edit::Remove {
        id: "credentials",
        chord: j,
    })
    .unwrap();
    assert_eq!((label("tunnels"), label("credentials")), ("", ""));
    assert_eq!(label("about"), shown(&y, platform::IS_MAC).label);
    edit(&Edit::ResetAll).unwrap();
    assert_eq!(current(), Keymap::default());
}

#[test]
fn a_damaged_line_is_told_once_and_a_foreign_one_stays() {
    let _turn = alone();
    let (dir, path) = file("damaged");
    let _clean = Clean(dir);
    let (y, _) = free();
    std::fs::write(
        &path,
        format!("[keys]\ntunnels = \"{y}\"\ncopy = 7\nfind = [\"nonsense\"]\nfrom-next-year = [\"what-ever\"]\n"),
    )
    .unwrap();
    let said = load_from(path.clone()).expect("a notice");
    assert!(said.contains("copy") && said.contains("find"), "{said}");
    assert!(!said.contains("from-next-year"), "{said}");
    assert_eq!(label("tunnels"), shown(&y, platform::IS_MAC).label);
    assert_eq!(label("copy"), platform::key("⌘C", "Ctrl+Shift+C"));
    edit(&Edit::Reset("tunnels")).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("from-next-year = [\"what-ever\"]"), "{text}");
    assert_eq!(load_from(path), None, "and not again");
}

/// A file that can't be read is left as it is, and no change writes over it. Repaired, it works again.
#[test]
fn an_unreadable_file_is_never_overwritten() {
    let _turn = alone();
    let (dir, path) = file("broken");
    let _clean = Clean(dir);
    let (y, j) = free();
    let broken: &[u8] = b"[keys\ntunnels = \xff";
    std::fs::write(&path, broken).unwrap();
    assert!(load_from(path.clone()).is_some());
    assert!(trouble().is_some());
    assert_eq!(label("copy"), platform::key("⌘C", "Ctrl+Shift+C"));
    let add = Edit::Add {
        id: "tunnels",
        chord: y.clone(),
        take: false,
    };
    for e in [add.clone(), Edit::ResetAll] {
        assert!(matches!(edit(&e), Err(Fail::File(_))));
    }
    assert!(!retry());
    assert_eq!(std::fs::read(&path).unwrap(), broken);
    assert_eq!(label("tunnels"), "", "and nothing pretends to be changed");
    std::fs::write(&path, format!("[keys]\ncredentials = [\"{j}\"]\n")).unwrap();
    assert!(retry() && trouble().is_none());
    edit(&add).unwrap();
    // Broken while MyXterm runs: the same.
    std::fs::write(&path, broken).unwrap();
    assert!(matches!(edit(&Edit::Reset("tunnels")), Err(Fail::File(_))));
    assert_eq!(std::fs::read(&path).unwrap(), broken);
    assert_eq!(label("tunnels"), shown(&y, platform::IS_MAC).label);
}

/// A change is used at once: the old key is free, the new one runs the command, and a text field still has its own keys
/// after it.
#[gpui::test]
fn a_change_works_without_a_restart(cx: &mut TestAppContext) {
    let _turn = alone();
    let (dir, path) = file("live");
    let _clean = Clean(dir);
    let _ = load_from(path);
    let runs = |cx: &mut TestAppContext, key: &str, at: &str| -> Option<String> {
        let at = [
            KeyContext::parse("Workspace").unwrap(),
            KeyContext::parse(at).unwrap(),
        ];
        cx.update(|cx| {
            let keymap = cx.key_bindings();
            let keymap = keymap.borrow();
            let (b, _) = keymap.bindings_for_input(&[Keystroke::parse(kept(key)).unwrap()], &at);
            Some(b.first()?.action().name().to_string())
        })
    };
    cx.update(bind);
    let old = platform::key("cmd-n", "ctrl-shift-n");
    let (y, _) = free();
    let y = y.to_string();
    assert_eq!(
        runs(cx, old, "Terminal").as_deref(),
        Some("myxterm::NewSession")
    );
    assert_eq!(runs(cx, &y, "Terminal"), None);
    let id = "new-session";
    edit(&Edit::Remove {
        id,
        chord: Chord::parse(old).unwrap(),
    })
    .unwrap();
    edit(&Edit::Add {
        id,
        chord: Chord::parse(&y).unwrap(),
        take: false,
    })
    .unwrap();
    assert!(cx.update(|cx| cx.get_menus()).is_none_or(|m| m.is_empty()));
    cx.update(apply);
    // The system menu reads its keys from the bindings when it is set: it is set again.
    assert!(
        cx.update(|cx| cx.get_menus())
            .is_some_and(|m| !m.is_empty())
    );
    assert_eq!(runs(cx, old, "Terminal"), None);
    assert_eq!(
        runs(cx, &y, "Terminal").as_deref(),
        Some("myxterm::NewSession")
    );
    let paste = platform::key("cmd-v", "ctrl-v");
    assert_eq!(
        runs(cx, paste, "TextInput").as_deref(),
        Some("text_input::Paste")
    );
}
