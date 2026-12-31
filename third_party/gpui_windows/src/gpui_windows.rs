// Modified by the MyXterm project: adds `myxterm_caption` (BUG-136), see MYXTERM_PATCH.md.
#![cfg(target_os = "windows")]

mod clipboard;
mod destination_list;
mod dialog;
mod direct_manipulation;
mod direct_write;
mod directx_atlas;
mod directx_devices;
mod directx_renderer;
mod dispatcher;
mod display;
mod events;
mod keyboard;
// Modified by the MyXterm project: title-bar presses and activation diagnostics (BUG-136), see MYXTERM_PATCH.md.
mod myxterm_caption;
mod myxterm_native_views;
mod platform;
mod system_notifications;
mod system_settings;
mod util;
mod vsync;
mod window;
mod wrapper;

pub(crate) use clipboard::*;
pub(crate) use destination_list::*;
pub(crate) use direct_write::*;
pub(crate) use directx_atlas::*;
pub(crate) use directx_devices::*;
pub(crate) use directx_renderer::*;
pub(crate) use dispatcher::*;
pub(crate) use display::*;
pub(crate) use events::*;
pub(crate) use keyboard::*;
pub(crate) use platform::*;
pub(crate) use system_notifications::*;
pub(crate) use system_settings::*;
pub(crate) use util::*;
pub(crate) use vsync::*;
pub(crate) use window::*;
pub(crate) use wrapper::*;

pub use myxterm_native_views::{CompositedView, Host, keyboard_taken_back, lose_device};
pub use platform::WindowsPlatform;

pub(crate) use windows::Win32::Foundation::HWND;
