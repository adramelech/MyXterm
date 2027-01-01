//! Windows: an OLE drag of virtual files (SFTP-108). Every `unsafe` block says why it holds.
//!
//! - The drag runs on a thread of its own (`DoDragDrop` has a message loop of its own and returns only after the
//!   target's `Drop`), so the app's window never waits for Explorer. The thread shares the window thread's input while
//!   the button is down, as Chromium does for its downloads by drag; the two are separated before the drop.
//! - Explorer gets a list of names and sizes at once ([`crate::listing`]). Contents are given only after the drop: the
//!   first request for one makes the app download that item into a private folder, checked as every download is, and
//!   Explorer then reads the finished file. A download that fails gives Explorer an error, never half a file.
//! - The data object lives in the multithreaded apartment: a request that waits blocks one of COM's own threads.
//! - `CF_HDROP` is never offered: no real path leaves the app, and no MyXterm window takes the drag for an upload.

use super::listing::{self, Entry};
use super::{Item, Message, Outcome, Reply};
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, mpsc};
use std::time::Duration;
use windows::Win32::Foundation::{
    CloseHandle, DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, DRAGDROP_S_USEDEFAULTCURSORS, DV_E_FORMATETC,
    DV_E_LINDEX, E_ABORT, E_FAIL, E_NOTIMPL, GlobalFree, HANDLE, HWND, LPARAM,
    OLE_E_ADVISENOTSUPPORTED, POINT, S_OK, WPARAM,
};
use windows::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
use windows::Win32::System::Com::Marshal::CoMarshalInterThreadInterfaceInStream;
use windows::Win32::System::Com::StructuredStorage::CoGetInterfaceAndReleaseStream;
use windows::Win32::System::Com::{
    COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize, DATADIR_GET, DVASPECT_CONTENT, FORMATETC,
    IAdviseSink, IBindCtx, IDataObject, IDataObject_Impl, IEnumFORMATETC, IEnumSTATDATA, IStream,
    STGM_READ, STGM_SHARE_DENY_WRITE, STGMEDIUM, STGMEDIUM_0, TYMED_HGLOBAL, TYMED_ISTREAM,
};
use windows::Win32::System::DataExchange::RegisterClipboardFormatW;
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::System::Ole::{
    DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_NONE, DoDragDrop, IDropSource, IDropSource_Impl,
    OleInitialize, OleUninitialize,
};
use windows::Win32::System::SystemServices::{MK_LBUTTON, MODIFIERKEYS_FLAGS};
use windows::Win32::System::Threading::{
    AttachThreadInput, GetCurrentProcess, GetCurrentThreadId, OpenProcess, OpenProcessToken,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, ReleaseCapture, VIRTUAL_KEY, VK_ESCAPE, VK_LBUTTON, VK_RBUTTON,
};
use windows::Win32::UI::Shell::{
    CFSTR_FILECONTENTS, CFSTR_FILEDESCRIPTORW, CFSTR_PREFERREDDROPEFFECT,
    IDataObjectAsyncCapability, IDataObjectAsyncCapability_Impl, SHCreateStdEnumFmtEtc,
    SHCreateStreamOnFileEx,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetShellWindow, GetSystemMetrics, GetWindowThreadProcessId, PostMessageW,
    PostThreadMessageW, SM_SWAPBUTTON, WM_KEYDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
};
use windows::core::{BOOL, HRESULT, Interface, PCWSTR, Ref, implement};

/// How often the mouse button is looked at while a drag runs (a thread of that drag only).
const PULSE: Duration = Duration::from_millis(30);
/// The window waits this long at most for a drag to start: two threads and an object, no other program.
const START: Duration = Duration::from_millis(500);

/// The window a drag starts in; made while its button is down.
pub struct Armed {
    window: isize,
}

/// A drag Windows took over.
pub struct Session {
    pub messages: UnboundedReceiver<Message>,
    /// Dropping it ends the drag and answers everything Explorer still waits for as cancelled.
    pub keep: Keep,
}

pub struct Keep(Arc<Shared>);

impl Drop for Keep {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

/// How far the download of a dragged item is.
#[derive(Clone, Debug, PartialEq)]
enum Fetch {
    No,
    Running,
    Here,
    Failed(HRESULT),
}

/// What the threads of one drag share.
struct Shared {
    entries: Vec<Entry>,
    /// The private folder of this drag; item `n` is downloaded into `<folder>/<n>`.
    folder: PathBuf,
    items: Mutex<Vec<Fetch>>,
    changed: Condvar,
    /// The button was let go over a target: contents may be asked for.
    dropped: AtomicBool,
    cancelled: AtomicBool,
    tx: UnboundedSender<Message>,
}

impl Shared {
    fn new(
        entries: Vec<Entry>,
        items: usize,
        folder: PathBuf,
        tx: UnboundedSender<Message>,
    ) -> Shared {
        Shared {
            entries,
            folder,
            items: Mutex::new(vec![Fetch::No; items]),
            changed: Condvar::new(),
            dropped: AtomicBool::new(false),
            cancelled: AtomicBool::new(false),
            tx,
        }
    }

    fn lock(&self) -> MutexGuard<'_, Vec<Fetch>> {
        self.items.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        let _guard = self.lock();
        self.changed.notify_all();
    }

    /// The finished file of entry `index`; the first request for an item downloads it. Blocks the calling COM thread.
    fn file(self: &Arc<Self>, index: usize) -> Result<PathBuf, HRESULT> {
        let entry = self.entries.get(index).ok_or(DV_E_LINDEX)?;
        if entry.is_dir {
            return Err(DV_E_LINDEX);
        }
        // Nothing is downloaded for a pointer that only passes over.
        if !self.dropped.load(Ordering::Acquire) {
            return Err(E_FAIL);
        }
        let item = entry.item;
        let dir = self.folder.join(item.to_string());
        let mut items = self.lock();
        loop {
            if self.cancelled.load(Ordering::Acquire) {
                return Err(E_ABORT);
            }
            match items.get(item).cloned().unwrap_or(Fetch::Failed(E_FAIL)) {
                Fetch::Here => break,
                Fetch::Failed(why) => return Err(why),
                Fetch::Running => {
                    items = self.changed.wait(items).unwrap_or_else(|e| e.into_inner());
                }
                Fetch::No => {
                    items[item] = Fetch::Running;
                    drop(items);
                    let end = self.fetch(item, &dir);
                    items = self.lock();
                    items[item] = end;
                    self.changed.notify_all();
                }
            }
        }
        drop(items);
        let path = dir.join(&entry.staged);
        // A link never appears in a download; one in its place is not followed.
        let plain = std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_file());
        plain.then_some(path).ok_or(E_FAIL)
    }

    /// Has the app download `item` into `dir`, and waits for the end.
    fn fetch(self: &Arc<Self>, item: usize, dir: &Path) -> Fetch {
        if std::fs::create_dir(dir).is_err() {
            return Fetch::Failed(E_FAIL);
        }
        let (tx, rx) = mpsc::channel();
        let message = Message::Write {
            index: item,
            dir: dir.to_path_buf(),
            reply: Reply(tx),
        };
        if self.tx.unbounded_send(message).is_err() {
            return Fetch::Failed(E_ABORT);
        }
        loop {
            match rx.recv_timeout(Duration::from_millis(250)) {
                Ok(Outcome::Done) => return Fetch::Here,
                Ok(Outcome::Failed(_)) => return Fetch::Failed(E_FAIL),
                Ok(Outcome::Cancelled) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Fetch::Failed(E_ABORT);
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if self.cancelled.load(Ordering::Acquire) {
                        return Fetch::Failed(E_ABORT);
                    }
                }
            }
        }
    }
}

/// The clipboard formats of a drag.
#[derive(Clone, Copy)]
struct Formats {
    list: u16,
    contents: u16,
    effect: u16,
}

impl Formats {
    fn new() -> Formats {
        // SAFETY: the names are constants of Windows, valid and ending in a zero.
        let format = |name: PCWSTR| unsafe { RegisterClipboardFormatW(name) } as u16;
        Formats {
            list: format(CFSTR_FILEDESCRIPTORW),
            contents: format(CFSTR_FILECONTENTS),
            effect: format(CFSTR_PREFERREDDROPEFFECT),
        }
    }

    fn all(self) -> [FORMATETC; 3] {
        let one = |format, tymed| FORMATETC {
            cfFormat: format,
            ptd: std::ptr::null_mut(),
            dwAspect: DVASPECT_CONTENT.0,
            lindex: -1,
            tymed,
        };
        [
            one(self.list, TYMED_HGLOBAL.0 as u32),
            one(self.contents, TYMED_ISTREAM.0 as u32),
            one(self.effect, TYMED_HGLOBAL.0 as u32),
        ]
    }

    fn has(self, f: &FORMATETC) -> bool {
        (self.all().iter()).any(|o| o.cfFormat == f.cfFormat && o.tymed & f.tymed != 0)
    }
}

/// Not agile: it is called on COM's threads, never on the thread that drags.
#[implement(IDataObject, IDataObjectAsyncCapability, Agile = false)]
struct Data {
    shared: Arc<Shared>,
    formats: Formats,
    /// Explorer copies on a thread of its own and says when it is done.
    working: AtomicBool,
    /// Told when Explorer says it is done. Gone with the object: the last one that held it let go, also after
    /// Explorer itself ended.
    over: mpsc::Sender<()>,
}

/// `bytes` in memory that the receiver frees.
fn global(bytes: &[u8]) -> windows::core::Result<STGMEDIUM> {
    // SAFETY: the block is as long as `bytes`, is written only while it is locked, and belongs to the receiver
    // afterwards (`pUnkForRelease` empty); it is freed here when it can't be locked.
    unsafe {
        let block = GlobalAlloc(GMEM_MOVEABLE, bytes.len())?;
        let at = GlobalLock(block);
        if at.is_null() {
            let _ = GlobalFree(Some(block));
            return Err(E_FAIL.into());
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), at.cast::<u8>(), bytes.len());
        let _ = GlobalUnlock(block);
        Ok(STGMEDIUM {
            tymed: TYMED_HGLOBAL.0 as u32,
            u: STGMEDIUM_0 { hGlobal: block },
            pUnkForRelease: std::mem::ManuallyDrop::new(None),
        })
    }
}

/// `path` as a stream that can only be read; nobody writes to the file meanwhile.
fn stream(path: &Path) -> windows::core::Result<IStream> {
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let mode = (STGM_READ | STGM_SHARE_DENY_WRITE).0;
    // SAFETY: `wide` ends in a zero and lives through the call.
    unsafe { SHCreateStreamOnFileEx(PCWSTR(wide.as_ptr()), mode, 0, false, None) }
}

impl IDataObject_Impl for Data_Impl {
    fn GetData(&self, ask: *const FORMATETC) -> windows::core::Result<STGMEDIUM> {
        // SAFETY: COM gives a valid pointer or null.
        let ask = unsafe { ask.as_ref() }.ok_or(DV_E_FORMATETC)?;
        if !self.formats.has(ask) {
            return Err(DV_E_FORMATETC.into());
        }
        if ask.cfFormat == self.formats.list {
            return global(&listing::descriptor(&self.shared.entries));
        }
        if ask.cfFormat == self.formats.effect {
            return global(&DROPEFFECT_COPY.0.to_le_bytes());
        }
        let index = usize::try_from(ask.lindex).map_err(|_| DV_E_LINDEX)?;
        let file = self.shared.file(index)?;
        Ok(STGMEDIUM {
            tymed: TYMED_ISTREAM.0 as u32,
            u: STGMEDIUM_0 {
                pstm: std::mem::ManuallyDrop::new(Some(stream(&file)?)),
            },
            pUnkForRelease: std::mem::ManuallyDrop::new(None),
        })
    }

    fn GetDataHere(&self, _: *const FORMATETC, _: *mut STGMEDIUM) -> windows::core::Result<()> {
        Err(DV_E_FORMATETC.into())
    }

    fn QueryGetData(&self, ask: *const FORMATETC) -> HRESULT {
        // SAFETY: COM gives a valid pointer or null.
        match unsafe { ask.as_ref() } {
            Some(ask) if self.formats.has(ask) => S_OK,
            _ => DV_E_FORMATETC,
        }
    }

    fn GetCanonicalFormatEtc(&self, _: *const FORMATETC, out: *mut FORMATETC) -> HRESULT {
        // SAFETY: COM gives a valid pointer or null; the caller frees no device then.
        if let Some(out) = unsafe { out.as_mut() } {
            out.ptd = std::ptr::null_mut();
        }
        E_NOTIMPL
    }

    fn SetData(
        &self,
        _: *const FORMATETC,
        _: *const STGMEDIUM,
        _: BOOL,
    ) -> windows::core::Result<()> {
        // Nothing of the target's is kept, and what it offered stays its own.
        Err(E_NOTIMPL.into())
    }

    fn EnumFormatEtc(&self, direction: u32) -> windows::core::Result<IEnumFORMATETC> {
        if direction != DATADIR_GET.0 as u32 {
            return Err(E_NOTIMPL.into());
        }
        // SAFETY: the function copies the slice.
        unsafe { SHCreateStdEnumFmtEtc(&self.formats.all()) }
    }

    fn DAdvise(
        &self,
        _: *const FORMATETC,
        _: u32,
        _: Ref<IAdviseSink>,
    ) -> windows::core::Result<u32> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }

    fn DUnadvise(&self, _: u32) -> windows::core::Result<()> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }

    fn EnumDAdvise(&self) -> windows::core::Result<IEnumSTATDATA> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }
}

impl IDataObjectAsyncCapability_Impl for Data_Impl {
    fn SetAsyncMode(&self, _: BOOL) -> windows::core::Result<()> {
        Ok(())
    }

    fn GetAsyncMode(&self) -> windows::core::Result<BOOL> {
        Ok(true.into())
    }

    fn StartOperation(&self, _: Ref<IBindCtx>) -> windows::core::Result<()> {
        self.working.store(true, Ordering::Release);
        Ok(())
    }

    fn InOperation(&self) -> windows::core::Result<BOOL> {
        Ok(self.working.load(Ordering::Acquire).into())
    }

    fn EndOperation(&self, _: HRESULT, _: Ref<IBindCtx>, _: u32) -> windows::core::Result<()> {
        self.working.store(false, Ordering::Release);
        let _ = self.over.send(());
        Ok(())
    }
}

/// Whether the button that drags is down now, whatever messages say.
fn button_down() -> bool {
    // SAFETY: no pointers.
    unsafe {
        let swapped = GetSystemMetrics(SM_SWAPBUTTON) != 0;
        let key: VIRTUAL_KEY = if swapped { VK_RBUTTON } else { VK_LBUTTON };
        GetAsyncKeyState(i32::from(key.0)) < 0
    }
}

fn escape_down() -> bool {
    // SAFETY: no pointers.
    unsafe { GetAsyncKeyState(i32::from(VK_ESCAPE.0)) < 0 }
}

/// Input shared between this thread and the window's; ends when dropped.
struct SharedInput {
    ours: u32,
    theirs: u32,
}

impl SharedInput {
    fn new(theirs: u32) -> Option<SharedInput> {
        // SAFETY: no pointers; both threads exist.
        unsafe {
            let ours = GetCurrentThreadId();
            AttachThreadInput(ours, theirs, true)
                .as_bool()
                .then_some(SharedInput { ours, theirs })
        }
    }
}

impl Drop for SharedInput {
    fn drop(&mut self) {
        // SAFETY: undoes the call in `new`.
        let _ = unsafe { AttachThreadInput(self.ours, self.theirs, false) };
    }
}

#[implement(IDropSource)]
struct Source {
    shared: Arc<Shared>,
    /// Until the button is let go: a target that takes long must not hold up the window's keyboard and mouse.
    input: Mutex<Option<SharedInput>>,
}

impl IDropSource_Impl for Source_Impl {
    fn QueryContinueDrag(&self, escape: BOOL, _: MODIFIERKEYS_FLAGS) -> HRESULT {
        let escape = escape.as_bool() || escape_down();
        let stop = escape || self.shared.cancelled.load(Ordering::Acquire);
        if !stop && button_down() {
            return S_OK;
        }
        self.input.lock().unwrap_or_else(|e| e.into_inner()).take();
        if stop {
            return DRAGDROP_S_CANCEL;
        }
        self.shared.dropped.store(true, Ordering::Release);
        DRAGDROP_S_DROP
    }

    fn GiveFeedback(&self, _: DROPEFFECT) -> HRESULT {
        DRAGDROP_S_USEDEFAULTCURSORS
    }
}

/// The window behind `window`.
fn hwnd(window: &impl HasWindowHandle) -> Option<isize> {
    match window.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
        _ => None,
    }
}

/// Whether the process of `process` runs elevated.
fn elevated(process: HANDLE) -> Option<bool> {
    let mut token = HANDLE::default();
    let mut answer = TOKEN_ELEVATION::default();
    let mut len = 0;
    // SAFETY: `token` is closed here; `answer` is as long as said and lives through the call.
    unsafe {
        OpenProcessToken(process, TOKEN_QUERY, &mut token).ok()?;
        let got = GetTokenInformation(
            token,
            TokenElevation,
            Some((&raw mut answer).cast()),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut len,
        );
        let _ = CloseHandle(token);
        got.ok()?;
    }
    Some(answer.TokenIsElevated != 0)
}

/// Whether Windows lets the desktop take a drag of ours: not from a program run as administrator to an Explorer that
/// isn't (the drop would do nothing, without a word).
pub fn desktop_takes_drags() -> bool {
    // SAFETY: no pointers but `pid`, which lives through its call; the process handle is closed here.
    unsafe {
        if elevated(GetCurrentProcess()) != Some(true) {
            return true;
        }
        let mut pid = 0;
        GetWindowThreadProcessId(GetShellWindow(), Some(&mut pid));
        let Ok(shell) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return false;
        };
        let same = elevated(shell) == Some(true);
        let _ = CloseHandle(shell);
        same
    }
}

/// Called when an in-app drag starts: the window it starts in, if its button is down.
pub fn arm(window: &impl HasWindowHandle) -> Option<Armed> {
    let window = hwnd(window)?;
    button_down().then_some(Armed { window })
}

/// An interface on its way to another thread.
struct Marshalled(IStream);

// SAFETY: a stream of `CoMarshalInterThreadInterfaceInStream` is made to be handed to one other thread, which is all that
// is done with it.
unsafe impl Send for Marshalled {}

/// Makes the data object of a drag on this thread, which is in the multithreaded apartment and stays until nobody can
/// ask the object for anything any more.
fn data_thread(shared: Arc<Shared>, made: mpsc::Sender<Result<Marshalled, String>>) {
    // SAFETY: undone at the end of this function.
    if let Err(e) = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.ok() {
        let _ = made.send(Err(e.to_string()));
        return;
    }
    let (over, ended) = mpsc::channel();
    let tx = shared.tx.clone();
    {
        let data: IDataObject = Data {
            shared,
            formats: Formats::new(),
            working: AtomicBool::new(false),
            over,
        }
        .into();
        // SAFETY: `data` is a live object of this apartment.
        let stream = unsafe { CoMarshalInterThreadInterfaceInStream(&IDataObject::IID, &data) };
        let _ = made.send(stream.map(Marshalled).map_err(|e| e.to_string()));
    }
    // Explorer said it is done, or the object is gone: nothing more will be asked for.
    let _ = ended.recv();
    let _ = tx.unbounded_send(Message::Ended { dropped: false });
    while ended.recv().is_ok() {}
    // SAFETY: undoes the call above, on the same thread.
    unsafe { CoUninitialize() };
}

/// Runs the drag on this thread, from the check of the button to the end of the target's `Drop`.
fn drag_thread(
    shared: &Arc<Shared>,
    data: Marshalled,
    window: isize,
    started: &mpsc::Sender<Result<(), String>>,
) -> Result<(), String> {
    let text = |e: windows::core::Error| e.to_string();
    // The call releases the stream itself, whatever it returns.
    let stream = std::mem::ManuallyDrop::new(data.0);
    // SAFETY: OLE runs on this thread (see `begin`), and the stream is used this once.
    let data: IDataObject = unsafe { CoGetInterfaceAndReleaseStream(&*stream) }.map_err(text)?;
    let window = HWND(window as *mut _);
    // SAFETY: no pointers.
    let (here, theirs) = unsafe { (GetCurrentThreadId(), GetWindowThreadProcessId(window, None)) };
    // A drag that starts after the button went up would drop at once on whatever is under the pointer.
    if !button_down() {
        return Err("the mouse button is up".into());
    }
    let input = SharedInput::new(theirs).ok_or("the window's input can't be shared")?;
    let source: IDropSource = Source {
        shared: shared.clone(),
        input: Mutex::new(Some(input)),
    }
    .into();
    let _ = started.send(Ok(()));
    let running = Arc::new(AtomicBool::new(true));
    let pulse = {
        let running = running.clone();
        std::thread::spawn(move || pulse(here, &running))
    };
    let mut effect = DROPEFFECT_NONE;
    // SAFETY: both objects and `effect` live through the call; this thread has OLE.
    let _ = unsafe { DoDragDrop(&data, &source, DROPEFFECT_COPY, &mut effect) };
    running.store(false, Ordering::Release);
    let _ = pulse.join();
    // The window saw the button go down and never up; outside of it, as it was.
    // SAFETY: no pointers; a window that is gone makes it fail.
    let _ = unsafe { PostMessageW(Some(window), WM_LBUTTONUP, WPARAM(0), LPARAM(0xffff_ffff)) };
    Ok(())
}

/// Tells the thread that drags about the mouse and Escape: some messages go to the window the drag started in, and a
/// drag that misses the end of the press would stay on the pointer. Runs only while a drag does.
fn pulse(thread: u32, running: &AtomicBool) {
    let mut last = POINT::default();
    while running.load(Ordering::Acquire) {
        std::thread::sleep(PULSE);
        let mut at = POINT::default();
        // SAFETY: `at` lives through the call; the rest has no pointers.
        unsafe {
            let _ = GetCursorPos(&mut at);
            let message = if !button_down() {
                Some((WM_LBUTTONUP, WPARAM(0)))
            } else if escape_down() {
                Some((WM_KEYDOWN, WPARAM(VK_ESCAPE.0.into())))
            } else if at != last {
                Some((WM_MOUSEMOVE, WPARAM(MK_LBUTTON.0 as usize)))
            } else {
                None
            };
            last = at;
            if let Some((message, w)) = message {
                let _ = PostThreadMessageW(thread, message, w, LPARAM(0));
            }
        }
    }
}

/// Hands the drag of `items` to Windows, once. `folder`: an empty private folder that the app removes after
/// [`Message::Ended`]. Returns when the drag runs, or with why it can't.
pub fn begin(
    armed: Armed,
    items: &[Item],
    name: fn(&str) -> Option<String>,
    folder: PathBuf,
) -> Result<Session, String> {
    let entries = listing::entries(items, name).map_err(|e| format!("{e:?}"))?;
    let (tx, messages) = unbounded();
    let shared = Arc::new(Shared::new(entries, items.len(), folder, tx));
    let (started, start) = mpsc::channel();
    let data = make_data(shared.clone())?;
    let of_drag = shared.clone();
    let window = armed.window;
    std::thread::Builder::new()
        .name("drag-out".into())
        .spawn(move || {
            // SAFETY: undone below, on the same thread, after every object of it is gone.
            if let Err(e) = unsafe { OleInitialize(None) } {
                let _ = started.send(Err(e.to_string()));
                return;
            }
            if let Err(e) = drag_thread(&of_drag, data, window, &started) {
                let _ = started.send(Err(e));
            }
            // SAFETY: undoes the call above.
            unsafe { OleUninitialize() };
        })
        .map_err(|e| e.to_string())?;
    match start.recv_timeout(START) {
        Ok(Ok(())) => {
            // SAFETY: no pointers. The window took the mouse for itself when the button went down; now the drag has it.
            let _ = unsafe { ReleaseCapture() };
            Ok(Session {
                messages,
                keep: Keep(shared),
            })
        }
        Ok(Err(e)) => Err(e),
        Err(_) => {
            shared.cancel();
            Err("the drag did not start".into())
        }
    }
}

/// Starts the data object's thread and waits for the object.
fn make_data(shared: Arc<Shared>) -> Result<Marshalled, String> {
    let (made, got) = mpsc::channel();
    std::thread::Builder::new()
        .name("drag-out-data".into())
        .spawn(move || data_thread(shared, made))
        .map_err(|e| e.to_string())?;
    got.recv_timeout(START)
        .map_err(|_| "no data object".to_string())?
}

#[cfg(test)]
#[path = "win_tests.rs"]
mod tests;
