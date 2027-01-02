//! The Mac App Store edition (MAS-001): what it doesn't offer, and the few sentences that say so.
//!
//! An app from the App Store runs in macOS's sandbox: it starts no other programs and sees only the folders the user
//! gives it. Everything that needs more is left out of the menus, never shown dead. The reason is said in Help, About and
//! Settings and when a session needs something that isn't here; nowhere else, never unasked, and never as an
//! advertisement.
//!
//! The decisions take the edition as an argument (`store`), so the ordinary build tests both.

use myxterm_l10n::{tr, trn};
use myxterm_sessions::{Entry, Kind};

/// Whether this build is the App Store edition.
pub(crate) const STORE: bool = myxterm_paths::MAC_APP_STORE;

/// The page that compares the two editions. A build with `MYXTERM_STORE_NO_LINK` set keeps the text and has no link and no
/// button (the workflow's `no_link`), in case App Review objects to it.
pub(crate) const COMPARE: Option<&str> = if option_env!("MYXTERM_STORE_NO_LINK").is_some() {
    None
} else {
    Some("https://myxterm.org/mac-app-store-edition")
};

/// Our privacy policy: a link in the app is asked for by App Review (5.1.1), so every build of the edition has it.
pub(crate) const PRIVACY: &str = "https://myxterm.org/privacy";

pub(crate) fn privacy() -> &'static str {
    tr!(button, ctx = "app store edition", "Privacy policy")
}

/// Commands that need another program, or that the App Store does itself.
const NOT_IN_STORE: [&str; 11] = [
    "a-local",
    "a-external-tools",
    "a-desktop-shortcut",
    "a-folder-menu",
    // The sandbox changes no choice of the system.
    "a-link-programs",
    "a-drop-terminal",
    "a-xquartz",
    "a-updates",
    "a-check-updates",
    "a-tailnet",
    // Its setting isn't there either.
    "a-ssh-config",
];

/// Settings about them.
const NO_SETTING_IN_STORE: [&str; 8] = [
    "updates",
    "files_edit_with",
    "rdp_client",
    "vnc_client",
    "vnc_viewer",
    "show_ssh_config",
    crate::workspace::DROP_SETTING,
    // Local tabs only.
    crate::workspace::HISTORY_SETTING,
];

/// Whether command `id` (`palette::commands`) exists in this edition.
pub(crate) fn has_command(store: bool, id: &str) -> bool {
    !(store && NOT_IN_STORE.contains(&id))
}

/// Whether setting `id` exists in this edition.
pub(crate) fn has_setting(store: bool, id: &str) -> bool {
    !(store && NO_SETTING_IN_STORE.contains(&id))
}

/// Whether a session of `kind` can be opened in this edition. A saved one of another kind stays in the list and says
/// why when it is opened ([`refusal`]).
pub(crate) fn has_kind(store: bool, kind: Kind) -> bool {
    !(store && matches!(kind, Kind::Local | Kind::Mosh))
}

/// The button and the link that open [`COMPARE`].
pub(crate) fn compare() -> &'static str {
    tr!(button, ctx = "app store edition", "Compare editions")
}

pub(crate) fn title() -> &'static str {
    tr!("MyXterm from the Mac App Store")
}

/// What the edition has and hasn't. Every name in it is checked against the build (docs/release/MAC_APP_STORE.md,
/// "Edition comparison").
pub(crate) fn about() -> &'static str {
    tr!(
        "SSH, files, RDP, VNC and tunnels are all here. App Store apps run in Apple's sandbox, so a few functions that need the whole Mac are not in this edition: the local terminal, Mosh, X11 windows and your own external programs. MyXterm from our website has them too. Both are free."
    )
}

/// After a refusal that is shown as plain text in a pane.
pub(crate) fn see_more(why: String) -> String {
    tr!("{why} Help > About this edition says more.", why = why)
}

/// Why `e` can't be opened here, or `None` when it can.
pub(crate) fn refusal(store: bool, e: &Entry) -> Option<String> {
    if has_kind(store, e.kind) {
        return (store && e.kind == Kind::Ssh && !e.ssh.proxy_command.is_empty())
            .then(|| proxy_command().to_owned());
    }
    Some(match e.kind {
        Kind::Mosh => tr!(
            "\u{201c}{name}\u{201d} uses Mosh, a separate program that the App Store edition can't start. An SSH session to the same host works.",
            name = e.name.as_str()
        ),
        Kind::Local
        | Kind::Ssh
        | Kind::Serial
        | Kind::Telnet
        | Kind::Rlogin
        | Kind::Rdp
        | Kind::Vnc
        | Kind::Web
        | Kind::Ftp
        | Kind::S3 => tr!(
            "\u{201c}{name}\u{201d} is a terminal on this Mac, and the App Store edition doesn't have that.",
            name = e.name.as_str()
        ),
    })
}

pub(crate) fn proxy_command() -> &'static str {
    tr!(
        "This session connects through another program (ProxyCommand), and the App Store edition can't start programs. A jump host, or a SOCKS or HTTP proxy, works instead."
    )
}

pub(crate) fn agent_forwarding() -> &'static str {
    tr!(
        "This session forwards your SSH agent, and the App Store edition can't do that. Turn agent forwarding off in the session; to reach a host behind this one, use a jump host."
    )
}

pub(crate) fn no_other_app() -> &'static str {
    tr!(
        "The App Store edition doesn't hand sessions to another app. To reach this desktop through an SSH server, start a tunnel and connect to its local port."
    )
}

/// "Kubernetes pods…" without an SSH tab in front.
pub(crate) fn pods_on_a_host() -> &'static str {
    tr!(
        "The App Store edition uses kubectl on a host, not the one on this Mac: open an SSH tab to a host with kubectl first."
    )
}

/// The home folder, the Library folder or the whole disk was picked.
#[cfg_attr(not(feature = "mac-app-store"), allow(dead_code))]
pub(crate) fn too_wide() -> &'static str {
    tr!(
        "This folder isn't remembered: it holds the data of all your other apps. macOS leaves it open to MyXterm until you quit. Choose a folder inside it, for example Documents or a project folder."
    )
}

/// A folder was picked whose files the Mac runs or obeys (review MAS code R1, M3).
#[cfg_attr(not(feature = "mac-app-store"), allow(dead_code))]
pub(crate) fn runs_code() -> &'static str {
    tr!(
        "This folder isn't remembered: your Mac runs programs from it or takes commands from it. macOS leaves it open to MyXterm until you quit. For an SSH key, choose the key file itself."
    )
}

/// A pick too many (review MAS code R1, H6).
#[cfg_attr(not(feature = "mac-app-store"), allow(dead_code))]
pub(crate) fn forgotten(path: &std::path::Path) -> String {
    tr!(
        "MyXterm remembers up to 2,000 files and folders you chose. For the new one it forgot the one used longest ago: {path}. Choose it again when you need it.",
        path = path.display()
    )
}

/// Settings, for somebody who comes from the edition of our website.
pub(crate) fn moving() -> &'static str {
    tr!(
        "Coming from the MyXterm of our website? Save a backup there and restore it here, under Backups. The keys of SSH servers you agreed to are a file of their own, usually ~/.ssh/known_hosts. To reach that folder in the file window, press Cmd+Shift+G and type the path."
    )
}

/// What came over from a known hosts file.
pub(crate) fn brought_over(done: Result<myxterm_ssh::BroughtOver, String>) -> String {
    let d = match done {
        Ok(d) => d,
        Err(e) => return tr!("The file wasn't read: {e}", e = e),
    };
    let mut s = trn!(
        n = d.added,
        one = "{n} SSH server key added.",
        other = "{n} SSH server keys added."
    );
    if d.authorities > 0 {
        s += " ";
        s += &trn!(
            n = d.authorities,
            one = "{n} certificate authority added: MyXterm trusts the servers it has signed without asking.",
            other = "{n} certificate authorities added: MyXterm trusts the servers they have signed without asking."
        );
    }
    if d.already > 0 {
        s += " ";
        s += &trn!(
            n = d.already,
            one = "{n} was here already.",
            other = "{n} were here already."
        );
    }
    if d.left_out > 0 {
        s += " ";
        s += &trn!(
            n = d.left_out,
            one = "{n} was left out, because another key may be recorded here for the same server.",
            other =
                "{n} were left out, because another key may be recorded here for the same server."
        );
    }
    if d.unusable > 0 {
        s += " ";
        s += &trn!(
            n = d.unusable,
            one = "{n} line can't be used.",
            other = "{n} lines can't be used."
        );
    }
    s
}

/// The local side of two panels stands in a folder the user hasn't given the app.
pub(crate) fn no_folder_yet() -> &'static str {
    tr!("An app from the App Store sees only the folders you choose. MyXterm remembers them.")
}

pub(crate) fn closed_folder() -> &'static str {
    tr!(
        "An app from the App Store sees only the folders you choose. Choose this one or another; MyXterm remembers it."
    )
}

/// What a saved SSH session has set that this edition leaves out while the session itself works: said once, in the
/// session's own pane.
pub(crate) fn left_out(store: bool, x11: bool) -> Option<&'static str> {
    (store && x11).then(|| {
        tr!("X11 forwarding is not in the App Store edition, so this connection has no X11.")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// REG-300: nothing changes in the other editions.
    #[test]
    fn the_website_edition_has_everything() {
        for id in NOT_IN_STORE {
            assert!(has_command(false, id), "{id}");
            assert!(!has_command(true, id), "{id}");
        }
        for id in NO_SETTING_IN_STORE {
            assert!(has_setting(false, id), "{id}");
            assert!(!has_setting(true, id), "{id}");
        }
        for k in [Kind::Local, Kind::Mosh, Kind::Ssh] {
            assert!(has_kind(false, k));
        }
        assert_eq!(STORE, cfg!(feature = "mac-app-store"), "never by accident");
    }

    /// The names in the two lists exist: a renamed command or setting would silently come back.
    #[test]
    fn the_lists_name_real_commands_and_settings() {
        let commands = crate::palette::commands_of(false);
        for id in NOT_IN_STORE {
            // Not in the table of the other systems.
            let here = id != "a-xquartz" || crate::platform::IS_MAC;
            assert_eq!(commands.iter().any(|c| c.id == id), here, "{id}");
        }
        for id in NO_SETTING_IN_STORE {
            assert!(
                (crate::workspace::settings_page::SETTINGS.iter()).any(|d| d.id == id),
                "{id}"
            );
        }
    }

    /// BUG-304, REG-309: nothing that can be picked in the App Store edition leads to a function it doesn't have: not in the
    /// palette, the menus (the app's own included), the shortcuts, nor what a search in the settings finds.
    #[test]
    fn nothing_in_the_store_edition_leads_to_what_it_has_not() {
        use crate::workspace::settings_page::{SETTINGS, shown_in};
        use crate::{keybinds, palette};
        let all = palette::commands_of(false);
        let gone: Vec<&str> = (all.iter())
            .filter(|c| NOT_IN_STORE.contains(&c.id))
            .map(|c| (c.action)().name())
            .collect();
        assert!(gone.len() >= NOT_IN_STORE.len() - 1, "{gone:?}");
        let ok = |place: &str, action: &str| assert!(!gone.contains(&action), "{place}: {action}");
        assert!(
            gone.contains(&gpui::Action::name(&crate::OpenUpdates)),
            "the names compare"
        );

        let cmds = palette::commands_of(true);
        assert!(cmds.len() > 100);
        for c in &cmds {
            ok(c.id, (c.action)().name());
        }
        // What works over SSH or the network stays: pods of a host, virtual machines, tmux.
        for id in [
            "a-nettools",
            "a-kube",
            "a-virt",
            "a-tmux",
            "a-screen",
            "a-tmux-zoom",
            "a-tmux-end",
        ] {
            assert!(cmds.iter().any(|c| c.id == id), "{id}");
        }
        // The network tools' pages: capture only through a host (its page is tested in nettools_capture.rs).
        assert_eq!(crate::platform::CAPTURE_HERE, !STORE);
        assert_eq!(crate::platform::KUBECTL_HERE, !STORE);
        assert!(!STORE || crate::platform::wireshark().is_none());
        for menu in palette::MENUS {
            for c in palette::menu_rows_of(palette::commands_of(true), menu) {
                ok(menu, (c.action)().name());
            }
        }
        let mut items = 0;
        for item in crate::app_menu(true) {
            if let gpui::MenuItem::Action { action, .. } = item {
                ok("app menu", action.name());
                items += 1;
            }
        }
        assert!(items > 4);
        for mac in [true, false] {
            for d in keybinds::table_of(true, mac) {
                ok(d.id, d.action());
            }
        }

        // Every setting by its name and by each of its search words.
        let mut found = std::collections::HashSet::new();
        for d in &SETTINGS {
            let words = d.synonyms.into_iter().map(str::to_string);
            for q in words.chain([d.label.en().to_string()]) {
                for (_, item) in palette::setting_rows(true, &q.to_lowercase(), &SETTINGS) {
                    let palette::Item::Setting(i) = item else {
                        panic!("not a setting");
                    };
                    found.insert(SETTINGS[i].id);
                }
            }
        }
        for id in NO_SETTING_IN_STORE {
            assert!(!found.contains(id), "{id} is found");
        }
        assert!(found.iter().all(|id| has_setting(true, id)));
        let shown = SETTINGS.iter().filter(|d| shown_in(true, d)).count();
        assert!(found.len() * 10 > shown * 9, "{} of {shown}", found.len());
        // The words of the hand test.
        assert!(palette::setting_rows(true, "check for updates", &SETTINGS).is_empty());
    }

    #[test]
    fn a_session_that_needs_a_program_says_so() {
        let mut e = myxterm_sessions::entry("box", "192.0.2.1", None, None);
        assert_eq!(refusal(true, &e), None);
        e.ssh.proxy_command = vec!["nc".into(), "%h".into(), "%p".into()];
        assert!(refusal(true, &e).unwrap().contains("ProxyCommand"));
        assert_eq!(refusal(false, &e), None);
        e.ssh.proxy_command.clear();
        for (k, word) in [(Kind::Mosh, "Mosh"), (Kind::Local, "terminal on this Mac")] {
            e.kind = k;
            assert_eq!(refusal(false, &e), None);
            let said = refusal(true, &e).unwrap();
            assert!(said.contains(word) && said.contains("box"), "{said}");
        }
        assert!(left_out(true, true).is_some());
        assert!(left_out(true, false).is_none() && left_out(false, true).is_none());
    }

    #[test]
    fn what_came_over_is_counted_in_words() {
        let d = myxterm_ssh::BroughtOver {
            added: 12,
            authorities: 1,
            already: 1,
            left_out: 2,
            unusable: 0,
        };
        assert_eq!(
            brought_over(Ok(d)),
            "12 SSH server keys added. 1 certificate authority added: MyXterm trusts the servers it has signed without asking. 1 was here already. 2 were left out, because another key may be recorded here for the same server."
        );
        assert!(brought_over(Err("no".into())).contains("no"));
    }

    /// App Review 2.3.10 and 3.1.1, review M1: no word about a price tag, a package, a trial or a lesser version.
    #[test]
    fn the_texts_promise_and_blame_nothing() {
        let mut e = myxterm_sessions::entry("n", "192.0.2.1", None, None);
        e.kind = Kind::Local;
        let local = refusal(true, &e).unwrap();
        e.kind = Kind::Mosh;
        let mosh = refusal(true, &e).unwrap();
        for text in [
            about(),
            proxy_command(),
            agent_forwarding(),
            no_other_app(),
            left_out(true, true).unwrap(),
            title(),
            too_wide(),
            closed_folder(),
            moving(),
            &see_more(String::new()),
            &local,
            &mosh,
        ] {
            let t = text.to_lowercase();
            for w in [
                "lite",
                "limited",
                "full version",
                "beta",
                "trial",
                "download",
                "install",
                "script",
                "homebrew",
                "upgrade",
                "better",
            ] {
                assert!(!t.contains(w), "{w}: {text}");
            }
        }
    }
}
