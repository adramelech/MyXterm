//! macOS: an `NSStatusItem` with a menu. Everything here is for the main thread, which `put` checks and the objects
//! themselves keep to.

use crate::{Look, OnTold, Row, Told};
use objc2::rc::Retained;
use objc2::runtime::NSObject;
use objc2::{DefinedClass as _, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{NSApplication, NSImage, NSMenu, NSMenuItem, NSStatusBar, NSStatusItem};
use objc2_foundation::NSString;
use std::panic::{AssertUnwindSafe, catch_unwind};

/// `NSVariableStatusItemLength`: as wide as its picture.
const AS_WIDE_AS_NEEDED: f64 = -1.0;

define_class!(
    // SAFETY: NSObject has no rules for its subclasses, and this one has no Drop of its own.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "MyXtermTrayTarget"]
    #[ivars = OnTold]
    struct Target;

    impl Target {
        #[unsafe(method(chosen:))]
        fn chosen(&self, item: &NSMenuItem) {
            if let Some(row) = Row::of(item.tag()) {
                // A panic must not cross into the system.
                let _ = catch_unwind(AssertUnwindSafe(|| (self.ivars())(Told::Chosen(row))));
            }
        }
    }
);

impl Target {
    fn new(on: OnTold, mtm: MainThreadMarker) -> Retained<Target> {
        let this = Target::alloc(mtm).set_ivars(on);
        // SAFETY: NSObject's plain `init`.
        unsafe { msg_send![super(this), init] }
    }
}

pub(crate) struct Icon {
    item: Retained<NSStatusItem>,
    /// The menu's items refer to it weakly.
    _target: Retained<Target>,
}

impl Icon {
    pub(crate) fn put(look: Look, on: OnTold) -> Result<Icon, String> {
        let mtm = MainThreadMarker::new().ok_or("not on the main thread")?;
        let item = NSStatusBar::systemStatusBar().statusItemWithLength(AS_WIDE_AS_NEEDED);
        if let Some(button) = item.button(mtm) {
            let name = NSString::from_str("MyXterm");
            // One of the system's own symbols: drawn in the menu bar's colour, light or dark.
            match NSImage::imageWithSystemSymbolName_accessibilityDescription(
                &NSString::from_str("terminal"),
                Some(&name),
            ) {
                Some(image) => {
                    image.setTemplate(true);
                    button.setImage(Some(&image));
                }
                None => button.setTitle(&name),
            }
        }
        let target = Target::new(on.clone(), mtm);
        let menu = NSMenu::new(mtm);
        menu.setAutoenablesItems(false);
        for (row, text) in look.rows() {
            if row.starts_group() {
                menu.addItem(&NSMenuItem::separatorItem(mtm));
            }
            // SAFETY: `chosen:` is a method of the target, takes the item, and the target lives as long as the icon.
            let entry = unsafe {
                let entry = NSMenuItem::initWithTitle_action_keyEquivalent(
                    NSMenuItem::alloc(mtm),
                    &NSString::from_str(text),
                    Some(sel!(chosen:)),
                    &NSString::new(),
                );
                entry.setTarget(Some(&target));
                entry
            };
            entry.setTag(row.id());
            menu.addItem(&entry);
        }
        item.setMenu(Some(&menu));
        if let Some(button) = item.button(mtm) {
            button.setToolTip(Some(&NSString::from_str(&look.tip)));
        }
        on(Told::Here(true));
        Ok(Icon {
            item,
            _target: target,
        })
    }
}

impl Drop for Icon {
    fn drop(&mut self) {
        self.item.setMenu(None);
        NSStatusBar::systemStatusBar().removeStatusItem(&self.item);
    }
}

pub(crate) fn show_program() {
    if let Some(mtm) = MainThreadMarker::new() {
        // Brings the windows back and activates the program.
        NSApplication::sharedApplication(mtm).unhide(None);
    }
}

pub(crate) fn hide(_: isize) {}

pub(crate) fn show(_: isize, _: bool) {}
