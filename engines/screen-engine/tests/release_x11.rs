//! The helper that only lets go, against a real X server. On a desktop it would press keys, so it is ignored.
#![cfg(target_os = "linux")]

use myxterm_screen::input::Held;
use myxterm_screen_engine::system::System as _;
use myxterm_screen_engine::x11::X11;
use x11rb::CURRENT_TIME;
use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::ConnectionExt as _;
use x11rb::protocol::xtest::ConnectionExt as _;
use x11rb::wrapper::ConnectionExt as _;

/// Release review S4: a helper that died left keys and buttons down that the app never heard of.
#[test]
#[ignore = "needs an X server of its own (Xvfb)"]
fn xvfb_what_is_down_at_the_server_goes_up() {
    let (conn, screen) = x11rb::connect(None).expect("an X server");
    let root = conn.setup().roots[screen].root;
    // A, Shift, the left and the right button.
    for (kind, detail) in [(2, 38), (2, 62), (4, 1), (4, 3)] {
        (conn.xtest_fake_input(kind, detail, CURRENT_TIME, root, 0, 0, 0)).unwrap();
    }
    conn.sync().unwrap();
    let down = || {
        let keys = conn.query_keymap().unwrap().reply().unwrap().keys;
        let state = conn.query_pointer(root).unwrap().reply().unwrap().mask;
        let keys: u32 = keys.iter().map(|k| k.count_ones()).sum();
        (keys, (u16::from(state) & 0x1f00).count_ones())
    };
    assert_eq!(down(), (2, 2));
    X11::new(1).release(&Held::default());
    assert_eq!(down(), (0, 0));
}
