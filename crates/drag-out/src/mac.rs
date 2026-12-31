//! macOS file promises: `NSFilePromiseProvider` per entry, our own `NSDraggingSource`, an AppKit drag started with
//! the event [`arm`] kept. Every `unsafe` block says why it holds.

use super::{Item, Message, Outcome, PLACEHOLDER, Reply, destination, promise_name};
use block2::{DynBlock, RcBlock};
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use objc2::Message as _;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol, ProtocolObject};
use objc2::{
    AllocAnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
};
use objc2_app_kit::{
    NSApplication, NSDragOperation, NSDraggingContext, NSDraggingImageComponent,
    NSDraggingImageComponentIconKey, NSDraggingItem, NSDraggingSession, NSDraggingSource, NSEvent,
    NSEventType, NSFilePromiseProvider, NSFilePromiseProviderDelegate, NSView, NSWorkspace,
};
use objc2_foundation::{
    NSArray, NSCocoaErrorDomain, NSDictionary, NSError, NSLocalizedDescriptionKey, NSObject,
    NSOperationQueue, NSPoint, NSRect, NSSize, NSString, NSURL,
};
use objc2_uniform_type_identifiers::{
    UTType, UTTypeApplication, UTTypeData, UTTypeDirectory, UTTypeFolder, UTTypePackage,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr::{self, NonNull};

/// Promises written at once; the rest wait on the queue (the transfer engine has its own limits behind this). Each
/// write blocks its queue thread until the app answers, so at most 16 threads wait (4 sessions x 4); acceptable.
const MAX_WRITERS: isize = 4;
/// `NSUserCancelledError` (Foundation): the OS shows no alert.
const USER_CANCELLED: isize = 3072;
/// `NSFileWriteUnknownError` (Foundation).
const WRITE_FAILED: isize = 512;
/// Dragged items drawn under the pointer; the rest share the last position.
const STACKED: usize = 4;

/// The `LeftMouseDragged` (or `LeftMouseDown`) event a drag started with, checked to belong to our window. Made only
/// by [`arm`], so [`begin`] can't run without one.
pub struct Armed {
    event: Retained<NSEvent>,
}

/// A drag the OS took over.
pub struct Session {
    /// What the OS asks for; ends when [`Session::keep`] is dropped.
    pub messages: UnboundedReceiver<Message>,
    /// The AppKit objects of the drag. Keep this until every [`Message::Write`] was answered and none can come any
    /// more: the promise providers hold their delegates weakly (review M5).
    pub keep: Keep,
}

/// The AppKit objects a drag needs until its last promise is answered.
pub struct Keep {
    _delegates: Vec<Retained<Promise>>,
    _providers: Vec<Retained<NSFilePromiseProvider>>,
    _source: Option<Retained<Source>>,
    _queue: Retained<NSOperationQueue>,
    _session: Option<Retained<NSDraggingSession>>,
}

/// The `NSView` of `window`, borrowed for as long as the window is.
fn view(window: &impl HasWindowHandle) -> Option<&NSView> {
    let handle = window.window_handle().ok()?;
    let RawWindowHandle::AppKit(h) = handle.as_raw() else {
        return None;
    };
    // SAFETY: an AppKit window handle's `ns_view` points to the window's live `NSView`; GPUI keeps it while the
    // window exists, and the returned reference borrows `window`, so it can't outlive it.
    Some(unsafe { h.ns_view.cast::<NSView>().as_ref() })
}

/// Called while AppKit dispatches the mouse event that started an in-app drag (GPUI's `on_drag` constructor): keeps
/// that event if it is a left-button drag or press in our window. `None` otherwise (wrong thread, no event, a key
/// event, another window); the app then falls back to its notice.
pub fn arm(window: &impl HasWindowHandle) -> Option<Armed> {
    let mtm = MainThreadMarker::new()?;
    let ours = view(window)?.window()?;
    let event = NSApplication::sharedApplication(mtm).currentEvent()?;
    let same_window = event.window(mtm).is_some_and(|w| ptr::eq(&*ours, &*w));
    keeps(event.r#type(), same_window).then_some(Armed { event })
}

/// Whether an event may start the OS drag (review M3/C2): only a left press or a left drag, only in our window.
/// Keys, other buttons, plain mouse moves and events of other windows are refused.
fn keeps(kind: NSEventType, same_window: bool) -> bool {
    same_window
        && matches!(
            kind,
            NSEventType::LeftMouseDragged | NSEventType::LeftMouseDown
        )
}

/// Hands the drag of `items` to AppKit, once. `name` gives the local name of a remote one when the OS asks for it
/// (the app passes `myxterm_files::local_name`). An Objective-C exception is returned as an error.
pub fn begin(
    window: &impl HasWindowHandle,
    armed: Armed,
    items: &[Item],
    name: fn(&str) -> Option<String>,
) -> Result<Session, String> {
    let mtm = MainThreadMarker::new().ok_or("not on the main thread")?;
    let view = view(window).ok_or("no AppKit view")?;
    let ours = view.window().ok_or("the view has no window")?;
    if armed
        .event
        .window(mtm)
        .is_none_or(|w| !ptr::eq(&*w, &*ours))
    {
        return Err("the drag started in another window".into());
    }
    if items.is_empty() {
        return Err("nothing to drag".into());
    }
    // A drag session started with the button already up would stick to the pointer (review S5).
    if NSEvent::pressedMouseButtons() & 1 == 0 {
        return Err("the mouse button is up".into());
    }
    let (tx, messages) = unbounded();
    let queue = writers();
    let (delegates, providers) = promises(items, name, &tx, &queue);
    let at = view.convertPoint_fromView(armed.event.locationInWindow(), None);
    let dragging: Vec<Retained<NSDraggingItem>> = providers
        .iter()
        .zip(items)
        .enumerate()
        .map(|(i, (p, item))| dragging_item(p, item, at, i))
        .collect();
    let dragging = NSArray::from_retained_slice(&dragging);
    let source = Source::new(mtm, tx);
    let session = guarded(|| {
        view.beginDraggingSessionWithItems_event_source(
            &dragging,
            &armed.event,
            ProtocolObject::from_ref(&*source),
        )
    })?;
    Ok(Session {
        messages,
        keep: Keep {
            _delegates: delegates,
            _providers: providers,
            _source: Some(source),
            _queue: queue,
            _session: Some(session),
        },
    })
}

/// Runs an AppKit call; an Objective-C exception it throws becomes an error instead of aborting the process.
fn guarded<R>(f: impl FnOnce() -> R) -> Result<R, String> {
    objc2::exception::catch(AssertUnwindSafe(f)).map_err(|e| {
        e.map_or_else(
            || "AppKit refused the drag".to_string(),
            |e| format!("AppKit refused the drag: {e:?}"),
        )
    })
}

/// The queue promises are written on: ours, so a write never waits on the main thread or a shared queue.
fn writers() -> Retained<NSOperationQueue> {
    let queue = NSOperationQueue::new();
    queue.setMaxConcurrentOperationCount(MAX_WRITERS);
    queue.setName(Some(&NSString::from_str("MyXterm drag out")));
    queue
}

/// One delegate and one promise provider per item.
fn promises(
    items: &[Item],
    name: fn(&str) -> Option<String>,
    tx: &UnboundedSender<Message>,
    queue: &Retained<NSOperationQueue>,
) -> (Vec<Retained<Promise>>, Vec<Retained<NSFilePromiseProvider>>) {
    items
        .iter()
        .enumerate()
        .map(|(index, item)| {
            let delegate = Promise::new(PromiseIvars {
                index,
                remote_name: item.remote_name.clone(),
                name,
                tx: tx.clone(),
                queue: queue.clone(),
            });
            let provider = NSFilePromiseProvider::initWithFileType_delegate(
                NSFilePromiseProvider::alloc(),
                &content_type(item).identifier(),
                ProtocolObject::from_ref(&*delegate),
            );
            (delegate, provider)
        })
        .unzip()
}

/// The item's type for the OS (its icon, which apps accept it): a folder, or what its extension says.
fn content_type(item: &Item) -> Retained<UTType> {
    // SAFETY: constants of UniformTypeIdentifiers, valid for the process.
    let (folder, data) = unsafe { (UTTypeFolder, UTTypeData) };
    // SAFETY: as above.
    let not_plain = unsafe { [UTTypeDirectory, UTTypePackage, UTTypeApplication] };
    if item.is_dir {
        return folder.retain();
    }
    // A file named like an application, bundle or package (`x.app`) is still plain data (review S11).
    std::path::Path::new(&item.remote_name)
        .extension()
        .and_then(|e| e.to_str())
        .and_then(|e| UTType::typeWithFilenameExtension(&NSString::from_str(e)))
        .filter(|t| not_plain.iter().all(|n| !t.conformsToType(n)))
        .unwrap_or_else(|| data.retain())
}

/// The dragged picture of one item: its type's icon, made only when AppKit draws it (many items stay cheap).
fn dragging_item(
    provider: &NSFilePromiseProvider,
    item: &Item,
    at: NSPoint,
    i: usize,
) -> Retained<NSDraggingItem> {
    let dragging = NSDraggingItem::initWithPasteboardWriter(
        NSDraggingItem::alloc(),
        ProtocolObject::from_ref(provider),
    );
    let step = i.min(STACKED - 1) as f64 * 4.0;
    dragging.setDraggingFrame(NSRect::new(
        NSPoint::new(at.x - 16.0 + step, at.y - 16.0 - step),
        NSSize::new(32.0, 32.0),
    ));
    let item = item.clone();
    let provider = RcBlock::new(move || {
        // SAFETY: the icon key is an AppKit constant.
        let key = unsafe { NSDraggingImageComponentIconKey };
        let component = NSDraggingImageComponent::draggingImageComponentWithKey(key);
        let icon = NSWorkspace::sharedWorkspace().iconForContentType(&content_type(&item));
        // SAFETY: an `NSImage` is what an image component's contents may be.
        unsafe { component.setContents(Some(&icon)) };
        component.setFrame(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(32.0, 32.0)));
        let components = NSArray::from_slice(&[&*component]);
        // SAFETY: autoreleased, as the provider's return value must be; never null.
        unsafe { NonNull::new_unchecked(Retained::autorelease_return(components)) }
    });
    // SAFETY: the block returns a valid autoreleased array of image components (above).
    unsafe { dragging.setImageComponentsProvider(Some(&provider)) };
    dragging
}

/// An `NSError` the OS can show: `text` as its description.
fn ns_error(code: isize, text: &str) -> Retained<NSError> {
    let text = NSString::from_str(text);
    // SAFETY: Foundation constants, valid for the process.
    let (key, domain) = unsafe { (NSLocalizedDescriptionKey, NSCocoaErrorDomain) };
    let value: &AnyObject = &text;
    let info = NSDictionary::from_slices(&[key], &[value]);
    // SAFETY: the user info maps `NSLocalizedDescriptionKey` to an `NSString`, as NSError documents.
    unsafe { NSError::errorWithDomain_code_userInfo(domain, code, Some(&info)) }
}

/// Calls AppKit's completion block, once, with what happened.
fn answer(done: &DynBlock<dyn Fn(*mut NSError)>, outcome: Outcome) {
    let error = match outcome {
        Outcome::Done => None,
        Outcome::Failed(why) => Some(ns_error(WRITE_FAILED, &why)),
        Outcome::Cancelled => Some(ns_error(USER_CANCELLED, "Cancelled")),
    };
    let error = error
        .as_ref()
        .map_or(ptr::null_mut(), |e| Retained::as_ptr(e).cast_mut());
    done.call((error,));
}

struct PromiseIvars {
    index: usize,
    remote_name: String,
    name: fn(&str) -> Option<String>,
    tx: UnboundedSender<Message>,
    queue: Retained<NSOperationQueue>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements and `Promise` doesn't implement `Drop`.
    #[unsafe(super = NSObject)]
    #[name = "MyXtermDragOutPromise"]
    #[ivars = PromiseIvars]
    struct Promise;

    // SAFETY: `NSObjectProtocol` has no safety requirements.
    unsafe impl NSObjectProtocol for Promise {}

    // SAFETY: the signatures are AppKit's (objc2-app-kit's `NSFilePromiseProviderDelegate`).
    unsafe impl NSFilePromiseProviderDelegate for Promise {
        #[unsafe(method_id(filePromiseProvider:fileNameForType:))]
        fn file_name(
            &self,
            _provider: &NSFilePromiseProvider,
            _type: &NSString,
        ) -> Retained<NSString> {
            // No Rust panic may unwind into AppKit (review S3).
            let name = catch_unwind(AssertUnwindSafe(|| self.name()));
            NSString::from_str(&name.unwrap_or_else(|_| PLACEHOLDER.to_string()))
        }

        #[unsafe(method(filePromiseProvider:writePromiseToURL:completionHandler:))]
        fn write_promise(
            &self,
            _provider: &NSFilePromiseProvider,
            url: &NSURL,
            done: &DynBlock<dyn Fn(*mut NSError)>,
        ) {
            // Held for the whole (blocking) call, whatever a later edit does with `self` (review S6).
            let this = self.retain();
            let outcome = catch_unwind(AssertUnwindSafe(|| this.write(url))).unwrap_or_else(|_| {
                Outcome::Failed("MyXterm hit an internal error; nothing was saved.".into())
            });
            answer(done, outcome);
        }

        #[unsafe(method_id(operationQueueForFilePromiseProvider:))]
        fn operation_queue(&self, _provider: &NSFilePromiseProvider) -> Retained<NSOperationQueue> {
            self.ivars().queue.clone()
        }
    }
);

// SAFETY: AppKit calls a promise delegate from its operation queue. The ivars are `Send + Sync` (a `String`, a fn
// pointer, an unbounded sender, an `NSOperationQueue`, which Foundation documents as thread safe) and never change
// after creation.
unsafe impl Send for Promise {}
// SAFETY: as above.
unsafe impl Sync for Promise {}

impl Promise {
    fn new(ivars: PromiseIvars) -> Retained<Self> {
        let this = Self::alloc().set_ivars(ivars);
        // SAFETY: `init` of NSObject.
        unsafe { msg_send![super(this), init] }
    }

    /// The name the OS gets for this entry, computed now from the remote name (review M2).
    fn name(&self) -> String {
        promise_name(self.ivars().name, &self.ivars().remote_name)
    }

    /// Writes the entry into the folder of `url`: asks the app and waits for its answer. Runs on our queue.
    fn write(&self, url: &NSURL) -> Outcome {
        if MainThreadMarker::new().is_some() {
            // The answer comes from the main thread: waiting here would hang the app.
            return Outcome::Failed(
                "MyXterm was asked to write on its main thread; nothing was saved.".into(),
            );
        }
        let ivars = self.ivars();
        if (ivars.name)(&ivars.remote_name).is_none() {
            return Outcome::Failed(
                "This name can't be used on this computer; nothing was saved.".into(),
            );
        }
        let dir = match url.to_file_path().as_deref().map(destination) {
            Some(Ok(dir)) => dir,
            Some(Err(why)) => {
                return Outcome::Failed(format!(
                    "Not a place to save to ({why}); nothing was saved."
                ));
            }
            None => {
                return Outcome::Failed("Not a folder on this computer; nothing was saved.".into());
            }
        };
        let (reply, answer) = std::sync::mpsc::channel();
        let asked = ivars.tx.unbounded_send(Message::Write {
            index: ivars.index,
            dir,
            reply: Reply(reply),
        });
        if asked.is_err() {
            // The drag session is gone (the panel closed).
            return Outcome::Cancelled;
        }
        // A reply dropped unanswered (session dropped, app quitting) is a cancel.
        answer.recv().unwrap_or(Outcome::Cancelled)
    }
}

struct SourceIvars {
    tx: UnboundedSender<Message>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements and `Source` doesn't implement `Drop`.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[name = "MyXtermDragOutSource"]
    #[ivars = SourceIvars]
    struct Source;

    // SAFETY: `NSObjectProtocol` has no safety requirements.
    unsafe impl NSObjectProtocol for Source {}

    // SAFETY: the signatures are AppKit's (objc2-app-kit's `NSDraggingSource`).
    unsafe impl NSDraggingSource for Source {
        #[unsafe(method(draggingSession:sourceOperationMaskForDraggingContext:))]
        fn operation_mask(
            &self,
            _session: &NSDraggingSession,
            _context: NSDraggingContext,
        ) -> NSDragOperation {
            // A download is a copy, wherever it lands (nothing inside MyXterm takes file promises).
            NSDragOperation::Copy
        }

        #[unsafe(method(draggingSession:endedAtPoint:operation:))]
        fn ended(&self, _session: &NSDraggingSession, _at: NSPoint, operation: NSDragOperation) {
            let dropped = operation != NSDragOperation::None;
            // The app may have dropped the session already; nothing waits then. No panic may unwind into AppKit.
            let _ = catch_unwind(AssertUnwindSafe(|| {
                self.ivars().tx.unbounded_send(Message::Ended { dropped })
            }));
        }
    }
);

impl Source {
    fn new(mtm: MainThreadMarker, tx: UnboundedSender<Message>) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(SourceIvars { tx });
        // SAFETY: `init` of NSObject.
        unsafe { msg_send![super(this), init] }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::StreamExt;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};

    fn temp_dir(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("myxterm-drag-out-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("mkdir");
        dir
    }

    fn file_url(path: &std::path::Path) -> Retained<NSURL> {
        NSURL::from_file_path(path).expect("url")
    }

    /// What AppKit's completion block saw: one entry per call, `None` for no error, else (code, description).
    type Calls = Arc<Mutex<Vec<Option<(isize, String)>>>>;

    /// Calls the delegate's write method the way AppKit does, on a thread of its own, and records the block's calls.
    fn write_on_queue(
        delegate: Retained<Promise>,
        url: PathBuf,
    ) -> (std::thread::JoinHandle<()>, Calls) {
        let calls: Calls = Arc::default();
        let seen = calls.clone();
        let thread = std::thread::spawn(move || {
            let provider = NSFilePromiseProvider::initWithFileType_delegate(
                NSFilePromiseProvider::alloc(),
                &NSString::from_str("public.data"),
                ProtocolObject::from_ref(&*delegate),
            );
            let block = RcBlock::new(move |error: *mut NSError| {
                // SAFETY: AppKit's contract (and `answer`): null or a valid NSError for the call.
                let entry = unsafe { error.as_ref() }
                    .map(|e| (e.code(), e.localizedDescription().to_string()));
                seen.lock().expect("lock").push(entry);
            });
            let url = file_url(&url);
            // SAFETY: the selector and argument types are those of `NSFilePromiseProviderDelegate`.
            let () = unsafe {
                msg_send![
                    &*delegate,
                    filePromiseProvider: &*provider,
                    writePromiseToURL: &*url,
                    completionHandler: &*block
                ]
            };
        });
        (thread, calls)
    }

    fn delegate(
        remote_name: &str,
        tx: &UnboundedSender<Message>,
    ) -> (Retained<Promise>, Retained<NSFilePromiseProvider>) {
        let items = [Item::new(remote_name, false)];
        let (mut d, mut p) = promises(&items, myxterm_files::local_name, tx, &writers());
        (d.remove(0), p.remove(0))
    }

    /// Done, failed, cancelled, connection lost (the app answers failed), session dropped with the promise pending,
    /// session gone before the promise: AppKit's block is called exactly once each time, with the right error.
    #[test]
    fn each_promise_is_answered_exactly_once() {
        let dir = temp_dir("once");
        enum How {
            Answer(Outcome),
            DropReply,
            DropSession,
        }
        let cases = [
            How::Answer(Outcome::Done),
            How::Answer(Outcome::Failed("disk full".into())),
            How::Answer(Outcome::Cancelled),
            How::Answer(Outcome::Failed("The connection to ops@db1 was lost".into())),
            How::DropReply,
            How::DropSession,
        ];
        for how in cases {
            let (tx, mut rx) = unbounded();
            let (d, _p) = delegate("a.txt", &tx);
            drop(tx);
            if matches!(how, How::DropSession) {
                drop(rx);
                let (thread, calls) = write_on_queue(d, dir.join("a.txt"));
                thread.join().expect("join");
                let calls = calls.lock().expect("lock").clone();
                assert_eq!(calls.len(), 1);
                assert_eq!(calls[0].as_ref().map(|c| c.0), Some(USER_CANCELLED));
                continue;
            }
            let (thread, calls) = write_on_queue(d, dir.join("a.txt"));
            let Some(Message::Write {
                index,
                dir: to,
                reply,
            }) = futures::executor::block_on(rx.next())
            else {
                panic!("no write request");
            };
            assert_eq!((index, to.as_path()), (0, dir.as_path()));
            assert!(
                calls.lock().expect("lock").is_empty(),
                "nothing before the answer"
            );
            let expect = match how {
                How::Answer(o) => {
                    let e = match &o {
                        Outcome::Done => None,
                        Outcome::Failed(m) => Some((WRITE_FAILED, m.clone())),
                        Outcome::Cancelled => Some((USER_CANCELLED, "Cancelled".into())),
                    };
                    reply.send(o);
                    e.map(|(c, _)| c)
                }
                _ => {
                    drop(reply);
                    Some(USER_CANCELLED)
                }
            };
            thread.join().expect("join");
            let calls = calls.lock().expect("lock").clone();
            assert_eq!(calls.len(), 1, "exactly once");
            assert_eq!(calls[0].as_ref().map(|c| c.0), expect);
            if let Some((WRITE_FAILED, text)) = &calls[0] {
                assert!(
                    text.contains("disk full") || text.contains("lost"),
                    "{text}"
                );
            }
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The write goes into the URL's own folder only; a URL with `..` or no folder is refused without asking the
    /// app, and so is an entry whose name this system can't use.
    #[test]
    fn a_write_outside_the_urls_folder_is_refused() {
        let dir = temp_dir("refused");
        for (name, url) in [
            ("a.txt", PathBuf::from("/")),
            ("a.txt", dir.join("..").join("a.txt")),
            ("..", dir.join("x")),
            ("a/b", dir.join("x")),
        ] {
            let (tx, mut rx) = unbounded();
            let (d, _p) = delegate(name, &tx);
            let (thread, calls) = write_on_queue(d, url.clone());
            thread.join().expect("join");
            let calls = calls.lock().expect("lock").clone();
            assert_eq!(calls.len(), 1, "{url:?}");
            assert_eq!(
                calls[0].as_ref().map(|c| c.0),
                Some(WRITE_FAILED),
                "{name} {url:?}"
            );
            assert!(rx.try_recv().is_err(), "the app wasn't asked");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The name given to the OS is `local_name` of the remote name, computed when asked, for hostile names too.
    #[test]
    fn the_promise_name_is_local_name_of_the_remote_name() {
        let long = format!("{}a", "é".repeat(127));
        assert_eq!(long.len(), 255);
        let (tx, _rx) = unbounded();
        for remote in [
            "a.txt",
            "..",
            ".",
            "a/b",
            "a:b",
            "a\0b",
            "-rf",
            " lead",
            long.as_str(),
        ] {
            let (d, p) = delegate(remote, &tx);
            // SAFETY: the selector and argument types are those of `NSFilePromiseProviderDelegate`.
            let got: Retained<NSString> = unsafe {
                msg_send![&*d, filePromiseProvider: &*p, fileNameForType: &*NSString::from_str("public.data")]
            };
            let want = myxterm_files::local_name(remote).unwrap_or_else(|| "MyXterm item".into());
            assert_eq!(got.to_string(), want, "{remote:?}");
            assert!(!got.to_string().contains('/'), "{remote:?}");
        }
    }

    /// The providers hold their delegates weakly: the session's `Keep` is what keeps them; once it is dropped the
    /// provider has none (so the app must keep it until every promise is answered).
    #[test]
    fn the_session_keeps_the_delegates_alive() {
        let (tx, _rx) = unbounded();
        let items = [Item::new("a", false), Item::new("d", true)];
        let queue = writers();
        let (delegates, providers) = promises(&items, myxterm_files::local_name, &tx, &queue);
        let watched: Vec<_> = providers.clone();
        let keep = Keep {
            _delegates: delegates,
            _providers: providers,
            _source: None,
            _queue: queue,
            _session: None,
        };
        // The getter returns its delegate autoreleased: look inside a pool, so only `Keep` holds it afterwards.
        let has_delegates = || {
            objc2::rc::autoreleasepool(|_| {
                watched
                    .iter()
                    .map(|p| p.delegate().is_some())
                    .collect::<Vec<_>>()
            })
        };
        assert_eq!(has_delegates(), [true, true]);
        assert_eq!(watched[1].fileType().to_string(), "public.folder");
        drop(keep);
        assert_eq!(has_delegates(), [false, false]);
    }

    /// An Objective-C exception inside a guarded AppKit call is an error, not an abort.
    #[test]
    fn an_objective_c_exception_is_an_error() {
        let empty = NSArray::<NSObject>::new();
        let got = guarded(|| {
            // SAFETY: `objectAtIndex:` with an index out of range throws NSRangeException, which `guarded` catches.
            let _: *mut AnyObject = unsafe { msg_send![&*empty, objectAtIndex: 3usize] };
        });
        let err = got.expect_err("thrown");
        assert!(
            err.contains("NSRangeException") || err.contains("range"),
            "{err}"
        );
    }

    /// Review C2: only a left press or a left drag in our window is kept. This tests the decision over the event
    /// type and the window comparison; an `NSEvent` for our window can't be made in a unit test (no window off the
    /// main thread), so `arm` reading the real event and `begin` starting the drag are hand checks.
    #[test]
    fn only_a_left_press_or_drag_in_our_window_starts_a_drag() {
        for kind in [NSEventType::LeftMouseDown, NSEventType::LeftMouseDragged] {
            assert!(keeps(kind, true), "{kind:?}");
            assert!(!keeps(kind, false), "{kind:?} in another window");
        }
        for kind in [
            NSEventType::KeyDown,
            NSEventType::KeyUp,
            NSEventType::FlagsChanged,
            NSEventType::RightMouseDown,
            NSEventType::RightMouseDragged,
            NSEventType::OtherMouseDown,
            NSEventType::OtherMouseDragged,
            NSEventType::MouseMoved,
            NSEventType::LeftMouseUp,
            NSEventType::ScrollWheel,
            NSEventType::AppKitDefined,
            NSEventType::ApplicationDefined,
        ] {
            assert!(!keeps(kind, true), "{kind:?}");
        }
    }

    /// A file named like a bundle (`x.app`) is offered as plain data, a folder as a folder.
    #[test]
    fn a_bundle_name_is_offered_as_data() {
        let item = |n: &str, d: bool| Item::new(n, d);
        let id = |i: Item| content_type(&i).identifier().to_string();
        assert_eq!(id(item("x.app", false)), "public.data");
        assert_eq!(id(item("x", true)), "public.folder");
        assert_eq!(id(item("notes.txt", false)), "public.plain-text");
    }

    /// Off the main thread, or without a window, there is no event to keep: `arm` returns nothing, so `begin` can't
    /// be reached and the app shows its notice.
    #[test]
    fn arm_without_a_valid_event_keeps_nothing() {
        struct NoWindow;
        impl HasWindowHandle for NoWindow {
            fn window_handle(
                &self,
            ) -> Result<raw_window_handle::WindowHandle<'_>, raw_window_handle::HandleError>
            {
                Err(raw_window_handle::HandleError::Unavailable)
            }
        }
        assert!(arm(&NoWindow).is_none());
    }
}
