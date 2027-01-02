//! macOS: which app opens the links. MyXterm's `Info.plist` says that it can; the user's choice is kept by the system.

use crate::Scheme;
use objc2::rc::autoreleasepool;
use objc2_app_kit::NSWorkspace;
use objc2_foundation::{NSString, NSURL};
use std::path::{Path, PathBuf};

/// The app that opens links of kind `s` now.
pub fn app_for(s: Scheme) -> Option<PathBuf> {
    autoreleasepool(|_| {
        let link = NSURL::URLWithString(&NSString::from_str(&format!("{}://x", s.name())))?;
        let app = NSWorkspace::sharedWorkspace().URLForApplicationToOpenURL(&link)?;
        app.path().map(|p| PathBuf::from(p.to_string()))
    })
}

/// Asks the system to open both kinds with `app`. It may ask the user first, so [`app_for`] tells later what became of it.
pub fn choose(app: &Path) {
    autoreleasepool(|_| {
        let app = NSURL::fileURLWithPath(&NSString::from_str(&app.to_string_lossy()));
        for s in Scheme::ALL {
            NSWorkspace::sharedWorkspace()
                .setDefaultApplicationAtURL_toOpenURLsWithScheme_completionHandler(
                    &app,
                    &NSString::from_str(s.name()),
                    None,
                );
        }
    });
}
