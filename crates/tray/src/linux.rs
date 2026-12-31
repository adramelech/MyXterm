//! Linux: a StatusNotifierItem. Not verified by hand on every desktop.

use crate::{Look, OnTold, Told};
use ksni::blocking::{Handle, TrayMethods as _};
use ksni::menu::{MenuItem, StandardItem};
use std::sync::{Arc, Mutex, PoisonError};

/// The name of the desktop entry and of its icon.
const ID: &str = "org.myxterm.MyXterm";

struct Item {
    look: Look,
    on: OnTold,
}

impl ksni::Tray for Item {
    fn id(&self) -> String {
        ID.into()
    }

    fn title(&self) -> String {
        "MyXterm".into()
    }

    fn icon_name(&self) -> String {
        ID.into()
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        let picture = self.look.picture.clone().into_iter();
        picture
            .map(|(width, height, data)| ksni::Icon {
                width,
                height,
                data,
            })
            .collect()
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip {
            title: self.look.tip.clone(),
            ..Default::default()
        }
    }

    fn activate(&mut self, _: i32, _: i32) {
        (self.on)(Told::Pressed);
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let mut rows = Vec::new();
        for (row, text) in self.look.rows() {
            if row.starts_group() {
                rows.push(MenuItem::Separator);
            }
            rows.push(
                StandardItem {
                    // An underscore marks an access key there; two are one.
                    label: text.replace('_', "__"),
                    activate: Box::new(move |t: &mut Self| (t.on)(Told::Chosen(row))),
                    ..Default::default()
                }
                .into(),
            );
        }
        rows
    }

    fn watcher_online(&self) {
        (self.on)(Told::Here(true));
    }

    fn watcher_offline(&self, _: ksni::OfflineReason) -> bool {
        (self.on)(Told::Here(false));
        // The panel may start again.
        true
    }
}

#[derive(Default)]
struct State {
    item: Option<Handle<Item>>,
    /// Dropped, maybe before the item was there.
    gone: bool,
}

pub(crate) struct Icon(Arc<Mutex<State>>);

impl Icon {
    /// The desktop is asked on a thread of its own: the UI thread doesn't wait for D-Bus.
    pub(crate) fn put(look: Look, on: OnTold) -> Result<Icon, String> {
        let state = Arc::new(Mutex::new(State::default()));
        let shared = state.clone();
        std::thread::Builder::new()
            .name("tray".into())
            .spawn(move || {
                let told = on.clone();
                let item = Item { look, on };
                let item = item.spawn();
                let mut s = shared.lock().unwrap_or_else(PoisonError::into_inner);
                match item {
                    Ok(item) if s.gone => item.shutdown().wait(),
                    Ok(item) => {
                        s.item = Some(item);
                        drop(s);
                        told(Told::Here(true));
                    }
                    Err(_) => {
                        drop(s);
                        told(Told::Here(false));
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Icon(state))
    }
}

impl Drop for Icon {
    fn drop(&mut self) {
        let shared = self.0.clone();
        let _ = std::thread::Builder::new().spawn(move || {
            let mut s = shared.lock().unwrap_or_else(PoisonError::into_inner);
            s.gone = true;
            if let Some(item) = s.item.take() {
                item.shutdown().wait();
            }
        });
    }
}

pub(crate) fn show_program() {}

pub(crate) fn hide(_: isize) {}

pub(crate) fn show(_: isize, _: bool) {}
