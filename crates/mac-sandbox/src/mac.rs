use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_app_kit::{NSPasteboard, NSPasteboardWriting, NSWorkspace, NSWorkspaceOpenConfiguration};
use objc2_foundation::{
    NSArray, NSData, NSError, NSFileManager, NSString, NSURL, NSURLBookmarkCreationOptions,
    NSURLBookmarkResolutionOptions,
};
use std::path::Path;

fn url(path: &Path, folder: bool) -> Result<Retained<NSURL>, String> {
    let text = path.to_str().ok_or("the path isn't valid Unicode")?;
    if !path.is_absolute() {
        return Err("not an absolute path".into());
    }
    Ok(NSURL::fileURLWithPath_isDirectory(
        &NSString::from_str(text),
        folder,
    ))
}

fn why(e: &NSError) -> String {
    e.localizedDescription().to_string()
}

/// Opens `file` in the user's text editor, whatever its type: a script opens as text, it never runs. Waits until the
/// editor has it (at most ten seconds), so call it off the main thread. The system lets the editor read and write this
/// one file, also when it lies in our container.
pub fn open_as_text(file: &Path) -> Result<(), String> {
    let file = url(file, false)?;
    let ws = NSWorkspace::sharedWorkspace();
    // SAFETY: a constant of the system's framework, there since macOS 11.
    let text = unsafe { objc2_uniform_type_identifiers::UTTypePlainText };
    // macOS lets a sandboxed app open a file only in an app that claims the file's type (kLSAppDoesNotClaimTypeErr),
    // and `sshd_config` has no text type. TextEdit claims every file.
    let apps = [
        ws.URLForApplicationToOpenContentType(text),
        ws.URLForApplicationWithBundleIdentifier(&NSString::from_str("com.apple.TextEdit")),
    ];
    let mut result: Result<(), String> = Err("no application for text files is installed".into());
    for app in apps.into_iter().flatten() {
        match open_with(&ws, &file, &app) {
            Some(Err(e)) => result = Err(e),
            Some(Ok(())) => return Ok(()),
            // It may still open the file: not in a second app as well.
            None => return Err("the text editor didn't answer".into()),
        }
    }
    result
}

/// `None`: no answer in ten seconds.
fn open_with(ws: &NSWorkspace, file: &Retained<NSURL>, app: &NSURL) -> Option<Result<(), String>> {
    let (tell, told) = std::sync::mpsc::channel();
    let done = block2::RcBlock::new(
        move |_: *mut objc2_app_kit::NSRunningApplication, e: *mut NSError| {
            // SAFETY: null or a valid error for the length of this call.
            let e = unsafe { e.as_ref() }.map(why);
            let _ = tell.send(e);
        },
    );
    ws.openURLs_withApplicationAtURL_configuration_completionHandler(
        &NSArray::from_retained_slice(std::slice::from_ref(file)),
        app,
        &NSWorkspaceOpenConfiguration::configuration(),
        Some(&done),
    );
    let told = told.recv_timeout(std::time::Duration::from_secs(10)).ok()?;
    Some(told.map_or(Ok(()), Err))
}

/// Puts files on the clipboard as files, for Finder and others to paste.
pub fn files_to_clipboard<P: AsRef<Path>>(paths: &[P]) -> Result<(), String> {
    write_files(&NSPasteboard::generalPasteboard(), paths)
}

fn write_files<P: AsRef<Path>>(board: &NSPasteboard, paths: &[P]) -> Result<(), String> {
    let urls = (paths.iter())
        .map(|p| Ok(ProtocolObject::from_retained(url(p.as_ref(), false)?)))
        .collect::<Result<Vec<Retained<ProtocolObject<dyn NSPasteboardWriting>>>, String>>()?;
    if urls.is_empty() {
        return Err("no files".into());
    }
    board.clearContents();
    if board.writeObjects(&NSArray::from_retained_slice(&urls)) {
        Ok(())
    } else {
        Err("macOS refused the clipboard update".into())
    }
}

/// A security-scoped bookmark of a file or folder the user has just given the app.
pub(crate) fn bookmark(path: &Path) -> Result<Vec<u8>, String> {
    let folder = std::fs::metadata(path).map_err(|e| e.to_string())?.is_dir();
    let data = url(path, folder)?
        .bookmarkDataWithOptions_includingResourceValuesForKeys_relativeToURL_error(
            NSURLBookmarkCreationOptions::WithSecurityScope,
            None,
            None,
        )
        .map_err(|e| why(&e))?;
    Ok(data.to_vec())
}

/// What a bookmark leads to now.
pub(crate) struct Opened {
    pub path: std::path::PathBuf,
    /// macOS asks for a new bookmark (the folder was moved or renamed).
    pub stale: bool,
    url: Retained<NSURL>,
}

impl Opened {
    /// Gives the app access until it quits. Never stopped on purpose: any tab may use the folder, and there are few.
    pub fn start(&self) -> bool {
        // SAFETY: NSURL's own method; the matching stop is left to the end of the process.
        unsafe { self.url.startAccessingSecurityScopedResource() }
    }
}

/// Resolves a bookmark without asking the user anything and without connecting a network disk.
pub(crate) fn open_bookmark(bytes: &[u8]) -> Result<Opened, String> {
    let mut stale = objc2::runtime::Bool::NO;
    // SAFETY: `stale` lives through the call.
    let url = unsafe {
        NSURL::URLByResolvingBookmarkData_options_relativeToURL_bookmarkDataIsStale_error(
            &NSData::with_bytes(bytes),
            NSURLBookmarkResolutionOptions::WithSecurityScope
                | NSURLBookmarkResolutionOptions::WithoutUI
                | NSURLBookmarkResolutionOptions::WithoutMounting,
            None,
            &mut stale,
        )
    }
    .map_err(|e| why(&e))?;
    let path = url.path().ok_or("the bookmark has no path")?.to_string();
    Ok(Opened {
        path: path.into(),
        stale: stale.as_bool(),
        url,
    })
}

/// Moves `path` to the Trash.
pub fn trash(path: &Path) -> Result<(), String> {
    let folder = std::fs::symlink_metadata(path)
        .map_err(|e| e.to_string())?
        .is_dir();
    let item = url(path, folder)?;
    NSFileManager::defaultManager()
        .trashItemAtURL_resultingItemURL_error(&item, None)
        .map_err(|e| why(&e))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// On a clipboard of the test's own: the user's stays as it is.
    #[test]
    fn files_go_on_the_clipboard_as_files() {
        let board = NSPasteboard::pasteboardWithUniqueName();
        write_files(&board, &["/private/tmp/a b.txt", "/private/tmp/c.txt"]).unwrap();
        assert_eq!(board.pasteboardItems().unwrap().len(), 2);
        assert!(write_files(&board, &["relative"]).is_err());
        assert!(write_files::<&str>(&board, &[]).is_err());
        assert_eq!(board.pasteboardItems().unwrap().len(), 2);
    }

    #[test]
    fn a_missing_file_is_not_trashed() {
        assert!(trash(Path::new("/private/tmp/myxterm-not-there-a7c1")).is_err());
    }
}
