use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_app_kit::{NSPasteboard, NSPasteboardWriting, NSWorkspace, NSWorkspaceOpenConfiguration};
use objc2_foundation::{
    NSArray, NSData, NSError, NSFileManager, NSSearchPathDirectory, NSSearchPathDomainMask,
    NSString, NSURL, NSURLBookmarkCreationOptions, NSURLBookmarkResolutionOptions,
};
use std::path::Path;
use std::time::Duration;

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

/// `None`: no answer in time.
fn open_with(ws: &NSWorkspace, file: &Retained<NSURL>, app: &NSURL) -> Option<Result<(), String>> {
    answered(ANSWER, &|| false, |done| {
        ws.openURLs_withApplicationAtURL_configuration_completionHandler(
            &NSArray::from_retained_slice(std::slice::from_ref(file)),
            app,
            &NSWorkspaceOpenConfiguration::configuration(),
            Some(done),
        );
    })
}

type Done = block2::DynBlock<dyn Fn(*mut objc2_app_kit::NSRunningApplication, *mut NSError)>;

const ANSWER: Duration = Duration::from_secs(10);
/// A copy that comes up after this is an ordinary second MyXterm, so not too short: the first start after the App Store has
/// replaced the app is a slow one (review MAS code R2, S4). A refusal is an answer and comes at once.
const COPY: Duration = Duration::from_secs(60);

/// Asks macOS to open something and waits for what it says, at most `most`, or for `there` to be true. It answers on a
/// thread of its own.
fn answered(
    most: Duration,
    there: &dyn Fn() -> bool,
    ask: impl FnOnce(&Done),
) -> Option<Result<(), String>> {
    let (tell, told) = std::sync::mpsc::channel();
    let done = block2::RcBlock::new(
        move |_: *mut objc2_app_kit::NSRunningApplication, e: *mut NSError| {
            // SAFETY: null or a valid error for the length of this call.
            let e = unsafe { e.as_ref() }.map(why);
            let _ = tell.send(e);
        },
    );
    ask(&done);
    let from = std::time::Instant::now();
    while from.elapsed() < most {
        if let Ok(told) = told.recv_timeout(Duration::from_millis(50)) {
            return Some(told.map_or(Ok(()), Err));
        }
        if there() {
            return Some(Ok(()));
        }
    }
    None
}

/// Starts another copy of this app, for a restart, and waits until it is `there` (`restart::Gate`). The caller ends only
/// then. `open -n` does it elsewhere.
pub fn start_another(bundle: &Path, there: &dyn Fn() -> bool) -> Result<(), String> {
    let bundle = url(bundle, true)?;
    let how = NSWorkspaceOpenConfiguration::configuration();
    how.setCreatesNewApplicationInstance(true);
    how.setAddsToRecentItems(false);
    how.setPromptsUserIfNeeded(false);
    answered(COPY, there, |done| {
        NSWorkspace::sharedWorkspace().openApplicationAtURL_configuration_completionHandler(
            &bundle,
            &how,
            Some(done),
        );
    })
    .unwrap_or(Err("macOS didn't answer".into()))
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

/// A security-scoped bookmark of a file or folder the user has just given the app. `read_only`: later, too, macOS lets the
/// app only read it.
pub(crate) fn bookmark(path: &Path, read_only: bool) -> Result<Vec<u8>, String> {
    let mut how = NSURLBookmarkCreationOptions::WithSecurityScope;
    if read_only {
        how |= NSURLBookmarkCreationOptions::SecurityScopeAllowOnlyReadAccess;
    }
    let folder = std::fs::metadata(path).map_err(|e| e.to_string())?.is_dir();
    let data = url(path, folder)?
        .bookmarkDataWithOptions_includingResourceValuesForKeys_relativeToURL_error(how, None, None)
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

/// A new folder for the next version of `file`, on the same disk: a rename from there onto `file` is allowed in the sandbox
/// when the user chose `file` in a panel, though nothing else in its folder is open (measured on macOS 26.6, MAC_APP_STORE.md).
/// The caller deletes it.
pub fn replacement_folder(file: &Path) -> Result<std::path::PathBuf, String> {
    let made = NSFileManager::defaultManager()
        .URLForDirectory_inDomain_appropriateForURL_create_error(
            NSSearchPathDirectory::ItemReplacementDirectory,
            NSSearchPathDomainMask::UserDomainMask,
            Some(&*url(file, false)?),
            true,
        )
        .map_err(|e| why(&e))?;
    let path = made.path().ok_or("the folder has no path")?.to_string();
    Ok(path.into())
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

    /// What isn't there is said, and in time; that a copy really starts is measured in the sandbox (MAC_APP_STORE.md).
    #[test]
    fn an_app_that_is_not_there_is_an_error() {
        let gone = Path::new("/private/tmp/myxterm-no-such-app.app");
        assert!(start_another(gone, &|| false).is_err_and(|e| e != "macOS didn't answer"));
        assert!(start_another(Path::new("relative.app"), &|| true).is_err());
    }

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

    /// On the file's own disk, so that the rename is one step.
    #[test]
    fn the_replacement_folder_is_a_new_one_on_the_same_disk() {
        use std::os::unix::fs::MetadataExt as _;
        let file = std::env::temp_dir().join("myxterm-replace-me");
        let (a, b) = (
            replacement_folder(&file).unwrap(),
            replacement_folder(&file).unwrap(),
        );
        let dev = |p: &Path| std::fs::metadata(p).unwrap().dev();
        assert_eq!(dev(&a), dev(&std::env::temp_dir()));
        assert_ne!(a, b);
        std::fs::remove_dir(a).unwrap();
        std::fs::remove_dir(b).unwrap();
        assert!(replacement_folder(Path::new("relative")).is_err());
    }

    #[test]
    fn a_missing_file_is_not_trashed() {
        assert!(trash(Path::new("/private/tmp/myxterm-not-there-a7c1")).is_err());
    }
}
