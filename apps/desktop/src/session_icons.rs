//! Session and folder icons (issue #343; review FABLE_TINT_ICONS_2026-12-19 part B): the glyph each id draws, its
//! localised name, the words it is found by, and the protocol mark a session row keeps when its icon replaces the
//! connection-type glyph (B-M1).
//!
//! Every glyph was drawn for MyXterm (Apache-2.0, like the rest of assets/icons): nothing is traced from a vendor's
//! stencil or logo set (B-M7). Session glyphs are stroked 16 x 16 at 1.5, like the kind glyphs; folder glyphs are
//! filled, like the folder (ENV_COLOUR_R1 §7.2). Only an id parsed into [`SessionIcon`] / [`FolderIcon`] reaches an
//! asset name: the stored text never does (B-M3).

use crate::list_picker::PickItem;
use myxterm_l10n::tr;
use myxterm_sessions::icon::{FolderIcon, OwnIcon, SessionIcon};
use myxterm_sessions::{Entry, Kind};

/// What a row draws: a built-in glyph in a theme colour, or the user's own picture in its colours.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Glyph {
    Asset(&'static str),
    Own(OwnIcon),
}

impl From<&'static str> for Glyph {
    fn from(name: &'static str) -> Glyph {
        Glyph::Asset(name)
    }
}

impl From<OwnIcon> for Glyph {
    fn from(icon: OwnIcon) -> Glyph {
        Glyph::Own(icon)
    }
}

impl Glyph {
    /// `side` logical pixels wide and high; `color` is for built-in glyphs only.
    pub fn draw(self, side: f32, color: u32) -> gpui::AnyElement {
        use gpui::{IntoElement, Styled, px};
        match self {
            Glyph::Asset(name) => crate::assets::icon(name, side, color).into_any_element(),
            Glyph::Own(icon) => gpui::img(move |window: &mut gpui::Window, _: &mut gpui::App| {
                let pixels = (side * window.scale_factor()).round() as u32;
                crate::own_icons::drawn(icon, pixels).map(Ok)
            })
            .size(px(side))
            .flex_none()
            .into_any_element(),
        }
    }
}

/// The user's own picture in `look`, if there is a copy of it on this computer.
pub fn own_glyph(look: &myxterm_sessions::look::Look) -> Option<Glyph> {
    look.own_icon()
        .filter(|&i| crate::own_icons::known(i))
        .map(Glyph::Own)
}

/// The asset of a session icon (assets/icons/dev-*.svg).
pub fn session_asset(i: SessionIcon) -> &'static str {
    match i {
        SessionIcon::Router => "dev-router",
        SessionIcon::Switch => "dev-switch",
        SessionIcon::Firewall => "dev-firewall",
        SessionIcon::LoadBalancer => "dev-load-balancer",
        SessionIcon::Server => "dev-server",
        SessionIcon::Hypervisor => "dev-hypervisor",
        SessionIcon::Container => "dev-container",
        SessionIcon::Database => "dev-database",
        SessionIcon::Storage => "dev-storage",
        SessionIcon::Cloud => "dev-cloud",
        SessionIcon::AccessPoint => "dev-access-point",
        SessionIcon::ConsoleServer => "dev-console-server",
        SessionIcon::OutOfBand => "dev-out-of-band",
        SessionIcon::Power => "dev-power",
    }
}

/// The asset of a folder icon (assets/icons/fold-*.svg).
pub fn folder_asset(i: FolderIcon) -> &'static str {
    match i {
        FolderIcon::Site => "fold-site",
        FolderIcon::Rack => "fold-rack",
        FolderIcon::Cloud => "fold-cloud",
        FolderIcon::Globe => "fold-globe",
        FolderIcon::Home => "fold-home",
        FolderIcon::Shield => "fold-shield",
        FolderIcon::Pin => "fold-pin",
    }
}

/// The name shown in the picker.
pub fn session_name(i: SessionIcon) -> &'static str {
    match i {
        SessionIcon::Router => tr!(ctx = "session icon", "Router"),
        SessionIcon::Switch => tr!(ctx = "session icon", "Switch"),
        SessionIcon::Firewall => tr!(ctx = "session icon", "Firewall"),
        SessionIcon::LoadBalancer => tr!(ctx = "session icon", "Load balancer"),
        SessionIcon::Server => tr!(ctx = "session icon", "Server"),
        SessionIcon::Hypervisor => tr!(ctx = "session icon", "Hypervisor or VM host"),
        SessionIcon::Container => tr!(ctx = "session icon", "Container or cluster"),
        SessionIcon::Database => tr!(ctx = "session icon", "Database"),
        SessionIcon::Storage => tr!(ctx = "session icon", "Storage"),
        SessionIcon::Cloud => tr!(ctx = "session icon", "Cloud"),
        SessionIcon::AccessPoint => tr!(ctx = "session icon", "Wireless access point"),
        SessionIcon::ConsoleServer => tr!(ctx = "session icon", "Console server"),
        SessionIcon::OutOfBand => tr!(ctx = "session icon", "Out-of-band management"),
        SessionIcon::Power => tr!(ctx = "session icon", "Power (UPS, PDU)"),
    }
}

/// The name shown in the picker.
pub fn folder_name(i: FolderIcon) -> &'static str {
    match i {
        FolderIcon::Site => tr!(ctx = "folder icon", "Site or building"),
        FolderIcon::Rack => tr!(ctx = "folder icon", "Rack"),
        FolderIcon::Cloud => tr!(ctx = "folder icon", "Cloud"),
        FolderIcon::Globe => tr!(ctx = "folder icon", "Region or internet"),
        FolderIcon::Home => tr!(ctx = "folder icon", "Home"),
        FolderIcon::Shield => tr!(ctx = "folder icon", "Security"),
        FolderIcon::Pin => tr!(ctx = "folder icon", "Location"),
    }
}

/// Search words besides the localised name: the English name and the short forms people type (B-M8). Never shown.
fn session_words(i: SessionIcon) -> &'static str {
    match i {
        SessionIcon::Router => "router l3 gateway bgp ospf", // l10n: not-ui search words
        SessionIcon::Switch => "switch l2 vlan access core", // l10n: not-ui search words
        SessionIcon::Firewall => "firewall fw ngfw utm acl", // l10n: not-ui search words
        SessionIcon::LoadBalancer => "load balancer lb adc proxy vip", // l10n: not-ui search words
        SessionIcon::Server => "server host linux unix bare metal", // l10n: not-ui search words
        SessionIcon::Hypervisor => "hypervisor vm virtual machine host compute", // l10n: not-ui search words
        SessionIcon::Container => "container cluster kubernetes k8s node pod", // l10n: not-ui search words
        SessionIcon::Database => "database db sql", // l10n: not-ui search words
        SessionIcon::Storage => "storage nas san disk backup", // l10n: not-ui search words
        SessionIcon::Cloud => "cloud instance vps", // l10n: not-ui search words
        SessionIcon::AccessPoint => "wireless access point ap wifi wlan controller", // l10n: not-ui search words
        SessionIcon::ConsoleServer => "console server terminal serial oob", // l10n: not-ui search words
        SessionIcon::OutOfBand => "out of band oob bmc ipmi lom management", // l10n: not-ui search words
        SessionIcon::Power => "power ups pdu", // l10n: not-ui search words
    }
}

/// Search words besides the localised name. Never shown.
fn folder_words(i: FolderIcon) -> &'static str {
    match i {
        FolderIcon::Site => "site building datacenter dc office branch", // l10n: not-ui search words
        FolderIcon::Rack => "rack cabinet", // l10n: not-ui search words
        FolderIcon::Cloud => "cloud",       // l10n: not-ui search words
        FolderIcon::Globe => "globe region internet world wan", // l10n: not-ui search words
        FolderIcon::Home => "home lab",     // l10n: not-ui search words
        FolderIcon::Shield => "shield security soc dmz", // l10n: not-ui search words
        FolderIcon::Pin => "pin location place", // l10n: not-ui search words
    }
}

/// The protocol mark a session row keeps when its own icon replaces the connection-type glyph (B-M1): every type
/// but SSH, so Telnet, serial, RDP and VNC never hide behind a device picture.
pub fn protocol_mark(kind: Kind) -> Option<&'static str> {
    match kind {
        Kind::Ssh => None,
        Kind::Mosh => Some("MOSH"),     // l10n: not-ui protocol name
        Kind::Telnet => Some("TELNET"), // l10n: not-ui protocol name
        Kind::Rlogin => Some("RLOGIN"), // l10n: not-ui protocol name
        Kind::Serial => Some("SERIAL"), // l10n: not-ui protocol name
        Kind::Rdp => Some("RDP"),       // l10n: not-ui protocol name
        Kind::Vnc => Some("VNC"),       // l10n: not-ui protocol name
        Kind::Local => Some("LOCAL"),   // l10n: not-ui protocol name
        Kind::Web => Some("WEB"),       // l10n: not-ui protocol name
        Kind::Ftp => Some("FTP"),       // l10n: not-ui protocol name
        Kind::S3 => Some("S3"),         // l10n: not-ui protocol name
    }
}

/// The protocol mark as drawn: a short mono word after the name, in the row's quiet text colour (TEXT_TERTIARY holds
/// 4.4:1 or more on every row plane in every theme: theme.rs `every_theme_meets_contrast_on_every_plane`).
pub fn protocol_tag(mark: &'static str) -> gpui::Div {
    use crate::theme::{self, c, color, size};
    use gpui::{ParentElement, Styled, div, px};
    div()
        .flex_none()
        .font_family(theme::MONO_FONT)
        .text_size(px(size::CAPTION))
        .text_color(c(color::TEXT_TERTIARY))
        .child(mark)
}

/// A session row's glyph and, when its icon replaced the connection-type glyph, the protocol mark it keeps.
pub fn row_glyph(e: &Entry) -> (Glyph, Option<&'static str>) {
    match chosen_glyph(e) {
        Some(glyph) => (glyph, protocol_mark(e.kind)),
        None => (crate::workspace::kind_icon(e.kind).into(), None),
    }
}

/// The glyph of the icon chosen for a session, built in or own; `None` when its type's glyph is drawn.
pub fn chosen_glyph(e: &Entry) -> Option<Glyph> {
    match e.look.session_icon() {
        Some(i) => Some(session_asset(i).into()),
        None => own_glyph(&e.look),
    }
}

/// The id the picker reports for "no icon of its own".
pub const DEFAULT_ID: &str = "";

/// The picker's rows for a session of type `kind`: the default (the connection type's glyph) first, then every icon.
pub fn session_items(kind: Kind) -> Vec<PickItem> {
    let mut v = vec![PickItem {
        id: DEFAULT_ID.into(),
        label: tr!(ctx = "session icon", "Connection type (default)").into(),
        detail: None,
        swatch: None,
        font: None,
        icon: Some(crate::workspace::kind_icon(kind).into()),
        words: Some("default none protocol".into()), // l10n: not-ui search words
    }];
    v.extend(SessionIcon::ALL.iter().map(|&i| PickItem {
        id: i.id().into(),
        label: session_name(i).into(),
        detail: None,
        swatch: None,
        font: None,
        icon: Some(session_asset(i).into()),
        words: Some(session_words(i).into()),
    }));
    v
}

/// The picker's rows for a folder: the plain folder first, then every icon.
pub fn folder_items() -> Vec<PickItem> {
    let mut v = vec![PickItem {
        id: DEFAULT_ID.into(),
        label: tr!(ctx = "folder icon", "Folder (default)").into(),
        detail: None,
        swatch: None,
        font: None,
        icon: Some("tree-folder".into()),
        words: Some("default none folder".into()), // l10n: not-ui search words
    }];
    v.extend(FolderIcon::ALL.iter().map(|&i| PickItem {
        id: i.id().into(),
        label: folder_name(i).into(),
        detail: None,
        swatch: None,
        font: None,
        icon: Some(folder_asset(i).into()),
        words: Some(folder_words(i).into()),
    }));
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_glyph_is_embedded() {
        use gpui::AssetSource;
        let assets = crate::assets::Assets;
        let names = SessionIcon::ALL
            .iter()
            .map(|&i| session_asset(i))
            .chain(FolderIcon::ALL.iter().map(|&i| folder_asset(i)));
        for n in names {
            let path = format!("icons/{n}.svg");
            assert!(assets.load(&path).expect("load").is_some(), "{path}");
        }
    }

    /// B-M2: folder glyphs are filled, session glyphs stroked (the filled / stroked split tells folder from session).
    #[test]
    fn folders_are_filled_and_sessions_stroked() {
        use gpui::AssetSource;
        let assets = crate::assets::Assets;
        let text = |n: &str| {
            String::from_utf8(
                assets
                    .load(&format!("icons/{n}.svg"))
                    .expect("load")
                    .expect("embedded")
                    .into_owned(),
            )
            .expect("utf8")
        };
        for &i in SessionIcon::ALL {
            let t = text(session_asset(i));
            assert!(
                t.contains("fill=\"none\"") && t.contains("stroke-width=\"1.5\""),
                "{i:?}"
            );
            assert!(t.contains("viewBox=\"0 0 16 16\""), "{i:?}");
        }
        for &i in FolderIcon::ALL {
            let t = text(folder_asset(i));
            assert!(
                t.contains("fill=\"#000\"") && t.contains("viewBox=\"0 0 16 16\""),
                "{i:?}"
            );
        }
    }

    /// B-M1, acceptance check 9: a Telnet, serial, RDP or VNC session with its own icon still shows its protocol.
    #[test]
    fn a_custom_icon_keeps_the_protocol_mark() {
        for kind in [
            Kind::Telnet,
            Kind::Serial,
            Kind::Rdp,
            Kind::Vnc,
            Kind::Mosh,
            Kind::Local,
        ] {
            let mut e = myxterm_sessions::entry("r1", "192.0.2.1", None, None);
            e.kind = kind;
            assert_eq!(
                row_glyph(&e),
                (crate::workspace::kind_icon(kind).into(), None)
            );
            e.look.set_icon(Some("router"));
            let (glyph, mark) = row_glyph(&e);
            assert_eq!(glyph, "dev-router".into());
            assert!(mark.is_some(), "{kind:?}");
        }
        let mut ssh = myxterm_sessions::entry("r1", "192.0.2.1", None, None);
        ssh.look.set_icon(Some("router"));
        assert_eq!(row_glyph(&ssh), ("dev-router".into(), None));
        // A value this build doesn't know draws the default glyph and no mark.
        ssh.look.set_icon(Some("../../x"));
        assert_eq!(
            row_glyph(&ssh),
            (crate::workspace::kind_icon(Kind::Ssh).into(), None)
        );
    }

    /// B-M8: now that a glyph carries meaning, it holds 3:1 against every plane it is drawn on, in every theme: the
    /// tree rows (rest, hover, selected), Hosts cards and the picker (raised).
    #[test]
    fn glyphs_hold_3_to_1_on_every_plane() {
        use crate::theme::{Theme, color, resolve};
        for t in [
            Theme::Dark,
            Theme::Light,
            Theme::HighContrast,
            Theme::Graphite,
        ] {
            for (glyph, planes) in [
                (
                    color::TEXT_TERTIARY,
                    &[color::SURFACE, color::HOVER, color::SELECTED, color::RAISED][..],
                ),
                (
                    color::FOLDER,
                    &[color::SURFACE, color::HOVER, color::SELECTED][..],
                ),
                (
                    color::TEXT_SECONDARY,
                    &[color::RAISED, color::HOVER, color::SELECTED][..],
                ),
            ] {
                for &plane in planes {
                    let v = myxterm_terminal::contrast_ratio(resolve(t, glyph), resolve(t, plane));
                    assert!(v >= 3.0, "{t:?}: {glyph:06X} on {plane:06X} = {v:.2}");
                }
            }
        }
    }

    /// B-M8: every icon is found by its English name and by the short forms people type.
    #[test]
    fn icons_are_found_by_name_and_short_forms() {
        let items = session_items(Kind::Ssh);
        let found = |q: &str| -> Vec<String> {
            crate::list_picker::filter(&items, q)
                .into_iter()
                .map(|i| items[i].id.to_string())
                .collect()
        };
        assert_eq!(found("fw"), ["firewall"]);
        assert_eq!(found("lb"), ["load-balancer"]);
        assert_eq!(found("ap"), ["access-point"]);
        assert_eq!(found("l3"), ["router"]);
        assert!(found("bmc").contains(&"out-of-band".to_string()));
        assert_eq!(items.len(), SessionIcon::ALL.len() + 1);
        let folders = folder_items();
        assert_eq!(folders.len(), FolderIcon::ALL.len() + 1);
        assert_eq!(
            crate::list_picker::filter(&folders, "datacenter")
                .into_iter()
                .map(|i| folders[i].id.to_string())
                .collect::<Vec<_>>(),
            ["site"]
        );
    }
}
