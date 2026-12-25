//! Pictures of the program for a person to look at, drawn by the real renderer and fonts into files: no screen, no
//! window, no permission to record the screen. Not a check: nothing is compared.
//!
//! ```sh
//! MYXTERM_PICTURES=/some/folder cargo nextest run -p myxterm-desktop --features agents \
//!     --run-ignored only -E 'test(picture_tests::draw)'
//! ```
//! `MYXTERM_PICTURE_LANG=de`, `MYXTERM_PICTURE_THEME=light`, `MYXTERM_PICTURE_SIZE=800x500`.

use super::*;
use gpui::HeadlessAppContext;
use std::sync::Arc;

type Prepare = fn(&mut Workspace, &mut Window, &mut Context<Workspace>);

/// What is drawn, by file name.
const PICTURES: &[(&str, Prepare)] = &[
    ("hosts", |_, _, _| {}),
    ("about", |ws, w, cx| ws.open_about(w, cx)),
    ("help", |ws, w, cx| ws.open_help(false, w, cx)),
    ("licences", |ws, w, cx| ws.open_help(true, w, cx)),
    ("settings", |ws, w, cx| ws.open_settings(w, cx)),
];

/// Starts itself again with a throw-away profile, so the user's sessions are never drawn.
#[test]
#[ignore = "draws pictures into MYXTERM_PICTURES"]
fn draw() {
    super::hosts_ui_tests::in_profile("workspace::picture_tests::draw_child");
}

#[test]
#[ignore = "started by draw"]
fn draw_child() {
    let to = std::path::PathBuf::from(std::env::var_os("MYXTERM_PICTURES").expect("a folder"));
    super::hosts_ui_tests::profile(12);
    let var = |name: &str| std::env::var(name).ok();
    if let Some(l) = var("MYXTERM_PICTURE_LANG") {
        myxterm_l10n::install(myxterm_l10n::Lang::from_code(&l).expect("a language"));
    }
    let size = var("MYXTERM_PICTURE_SIZE")
        .and_then(|s| {
            let (w, h) = s.split_once('x')?;
            Some((w.parse().ok()?, h.parse().ok()?))
        })
        .unwrap_or((1100.0, 720.0));
    let light = var("MYXTERM_PICTURE_THEME").as_deref() == Some("light");
    let mut cx = HeadlessAppContext::with_platform(
        Arc::new(gpui_apple::AppleTextSystem::new()),
        Arc::new(crate::assets::Assets),
        gpui_platform::current_headless_renderer,
    );
    cx.update(|cx| {
        (cx.text_system().add_fonts(crate::assets::fonts())).expect("fonts");
    });
    let window = cx
        .open_window(gpui::size(px(size.0), px(size.1)), |window, cx| {
            cx.new(|cx| Workspace::new(window, cx))
        })
        .expect("a window");
    if light {
        theme::set_theme(theme::Theme::Light);
    }
    for (name, prepare) in PICTURES {
        window.update(&mut cx, prepare).expect("prepare");
        cx.run_until_parked();
        // The second frame has what the first one measured.
        for _ in 0..2 {
            cx.update_window(window.into(), |_, window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            })
            .expect("draw");
            cx.run_until_parked();
        }
        let picture = cx.capture_screenshot(window.into()).expect("a picture");
        picture.save(to.join(format!("{name}.png"))).expect("save");
    }
}
