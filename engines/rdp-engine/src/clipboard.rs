//! The `CLIPRDR` static channel (MS-RDPECLIP) as a bridge to the app (docs/design/RDP_CLIPBOARD.md, review
//! RDP_CLIPBOARD_R1).
//!
//! The helper never touches the OS clipboard or the file system for clipboard data: the backend below only records
//! what the channel asked for ([`Action`]s for the server, [`Event`]s for the app), and the session loop drains both
//! after every PDU, every app command and every deadline ([`Shared::take`]). Text, and files when the session allows
//! them (metadata and bytes only cross the pipe; the app reads and writes files). The app enforces all
//! policy (what reaches the OS clipboard, what may be offered); the helper keeps its own bounds so a hostile server
//! can't make it queue work (R1 B2-B4):
//! - one remote fetch at a time; copies arriving meanwhile coalesce into one more fetch;
//! - one local-text request to the app at a time, answered within [`ANSWER_TIMEOUT`] or refused;
//! - a format-data response is accepted only while a fetch is outstanding and only up to the size cap;
//! - files: one remote chunk fetch at a time, answers no longer than asked; at most [`MAX_NEED_CHUNKS`] server
//!   requests with the app and [`MAX_QUEUED_CHUNKS`] more waiting for a slot; a request for more than
//!   [`MAX_CHUNK`] is answered with [`MAX_CHUNK`] bytes (a short read, as `IStream::Read` allows: the server asks
//!   again from where the answer ended); every refusal is told to the app ([`Event::ServeRefused`]); an offer is all-or-nothing (no silent filtering that would shift indexes, R1 B1) and a
//!   server request is served only for the offer generation its clipboard lock was taken on.
//!
//! The channel isn't registered at all when the session's clipboard is Off (R1 B7), and with Text only no file
//! capabilities are advertised.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ironrdp_cliprdr::backend::CliprdrBackend;
use ironrdp_cliprdr::pdu::{
    ClipboardFileAttributes, ClipboardFormat, ClipboardFormatId, ClipboardGeneralCapabilityFlags,
    FileContentsFlags, FileContentsRequest, FileContentsResponse, FileDescriptor,
    FormatDataRequest, FormatDataResponse, LockDataId, OwnedFormatDataResponse,
};
use myxterm_rdp::proto::{
    Event, LocalFile, MAX_CHUNK, MAX_CLIPBOARD_TEXT, MAX_FILE_NAME, MAX_REMOTE_FILES, RemoteFile,
    ServeRefusal, clipboard_text_fits,
};

/// How long the app has to answer a NeedText, and the server to answer a fetch.
pub const ANSWER_TIMEOUT: Duration = Duration::from_secs(5);
/// How long a file chunk may take (either way) before it is failed.
pub const CHUNK_TIMEOUT: Duration = Duration::from_secs(30);
/// Server file requests with the app at once (R1 B2); more wait in a queue of [`MAX_QUEUED_CHUNKS`].
pub const MAX_NEED_CHUNKS: usize = 4;
/// Server file requests waiting for a slot with the app; beyond that they are refused (still bounded, R1 B2).
pub const MAX_QUEUED_CHUNKS: usize = 64;
/// Clipboard locks remembered for an offer (the crate caps its own at 100).
const MAX_LOCKS: usize = 100;
/// Seconds between 1601-01-01 (FILETIME) and 1970-01-01.
const FILETIME_UNIX_OFFSET: u64 = 11_644_473_600;

/// Something the channel must send to the server; done by the session loop with the session's processor.
#[derive(Debug)]
pub enum Action {
    /// Advertise the local clipboard (an empty list = "nothing to offer").
    Advertise(Vec<ClipboardFormat>),
    /// Ask the server for its clipboard in this format.
    Fetch(ClipboardFormatId),
    /// Answer the server's oldest FormatDataRequest.
    Answer(OwnedFormatDataResponse),
    /// Ask the server for the bytes of one of its files.
    RequestContents(FileContentsRequest),
    /// Answer a server's file request.
    SubmitContents(FileContentsResponse<'static>),
    /// Put local files on the remote clipboard.
    OfferFiles(Vec<FileDescriptor>),
}

/// The remote's file list the app was told about.
#[derive(Debug)]
struct RemoteList {
    id: u32,
    clip_data_id: Option<u32>,
    len: usize,
}

/// The outstanding remote chunk fetch.
#[derive(Debug)]
struct Fetch {
    stream: u32,
    len: u32,
    deadline: Instant,
}

/// The local files on offer: their sizes, by index.
#[derive(Debug)]
struct Offer {
    generation: u32,
    sizes: Vec<u64>,
}

/// State shared between the backend (called inside IronRDP's channel processing) and the session loop.
#[derive(Debug, Default)]
pub struct Shared {
    actions: Vec<Action>,
    to_app: Vec<Event>,
    /// The channel finished its handshake.
    ready: bool,
    /// What was offered to the server's clipboard and not answered yet: keys wait for it (BUG-303).
    pub offers: crate::hold::Offers,
    /// The app said its clipboard holds text, and the remote hasn't copied since.
    local_text: bool,
    /// The NeedText the app still has to answer: (id, deadline).
    need: Option<(u32, Instant)>,
    next_id: u32,
    /// A fetch of CF_UNICODETEXT is outstanding until this deadline.
    fetching: Option<Instant>,
    /// The remote copied again while a fetch was outstanding: fetch once more afterwards.
    refetch: bool,
    /// The session allows files (Text and files).
    files: bool,
    lists: u32,
    remote_list: Option<RemoteList>,
    chunk: Option<Fetch>,
    next_stream: u32,
    offer: Option<Offer>,
    /// Clipboard lock id → offer generation it was taken on.
    locks: HashMap<u32, u32>,
    /// Every outstanding server file request (with the app or waiting): stream → (deadline, offer generation,
    /// file index).
    needs: HashMap<u32, (Instant, u32, u32)>,
    /// The streams the app was asked for (at most [`MAX_NEED_CHUNKS`]).
    with_app: HashSet<u32>,
    /// NeedChunk events waiting for a slot with the app, oldest first (at most [`MAX_QUEUED_CHUNKS`]).
    waiting: VecDeque<Event>,
}

impl Shared {
    /// Actions for the server and events for the app, in order.
    pub fn take(&mut self) -> (Vec<Action>, Vec<Event>) {
        (
            std::mem::take(&mut self.actions),
            std::mem::take(&mut self.to_app),
        )
    }

    /// The earliest deadline the session loop must wake up for (`None` = nothing outstanding: no timer, idle 0 %).
    pub fn deadline(&self) -> Option<Instant> {
        [
            self.need.map(|n| n.1),
            self.fetching,
            self.chunk.as_ref().map(|c| c.deadline),
        ]
        .into_iter()
        .flatten()
        .chain(self.needs.values().map(|n| n.0))
        .min()
    }

    /// Expires what is overdue at `now`: an unanswered NeedText is refused to the server, a lost fetch is dropped.
    pub fn expire(&mut self, now: Instant) {
        if self.need.is_some_and(|(_, d)| d <= now) {
            self.need = None;
            self.actions
                .push(Action::Answer(OwnedFormatDataResponse::new_error()));
        }
        if self.fetching.is_some_and(|d| d <= now) {
            self.fetching = None;
            self.fetch_again_if_asked(now);
        }
        if self.chunk.as_ref().is_some_and(|c| c.deadline <= now) {
            self.chunk = None;
            self.to_app.push(Event::ChunkFailed);
        }
        let mut overdue: Vec<(u32, u32, u32)> = self
            .needs
            .iter()
            .filter(|(_, n)| n.0 <= now)
            .map(|(s, n)| (*s, n.1, n.2))
            .collect();
        overdue.sort_unstable();
        for (stream, generation, index) in overdue {
            self.drop_need(stream);
            self.actions
                .push(Action::SubmitContents(FileContentsResponse::new_error(
                    stream,
                )));
            self.to_app.push(Event::ServeRefused {
                generation,
                index,
                why: ServeRefusal::TimedOut,
            });
        }
        self.release_waiting();
    }

    /// Forgets outstanding request `stream`, wherever it is (with the app or waiting).
    fn drop_need(&mut self, stream: u32) -> bool {
        if self.needs.remove(&stream).is_none() {
            return false;
        }
        if !self.with_app.remove(&stream) {
            self.waiting
                .retain(|e| !matches!(e, Event::NeedChunk { stream: s, .. } if *s == stream));
        }
        true
    }

    /// Hands waiting requests to the app while it has free slots, oldest first.
    fn release_waiting(&mut self) {
        while self.with_app.len() < MAX_NEED_CHUNKS {
            let Some(e) = self.waiting.pop_front() else {
                break;
            };
            if let Event::NeedChunk { stream, .. } = e {
                self.with_app.insert(stream);
            }
            self.to_app.push(e);
        }
    }

    /// The app asks for bytes of a remote file. Refused (ChunkFailed) when another fetch is outstanding or the list
    /// is no longer the remote's current one.
    pub fn fetch_chunk(&mut self, list: u32, index: u32, offset: u64, len: u32, now: Instant) {
        let current = self.remote_list.as_ref().filter(|l| l.id == list);
        let (Some(l), None) = (current, &self.chunk) else {
            self.to_app.push(Event::ChunkFailed);
            return;
        };
        if index as usize >= l.len || len == 0 || len as usize > MAX_CHUNK {
            self.to_app.push(Event::ChunkFailed);
            return;
        }
        self.next_stream = self.next_stream.wrapping_add(1);
        let stream = self.next_stream;
        self.chunk = Some(Fetch {
            stream,
            len,
            deadline: now + CHUNK_TIMEOUT,
        });
        self.actions
            .push(Action::RequestContents(FileContentsRequest {
                stream_id: stream,
                index: index as i32,
                flags: FileContentsFlags::RANGE,
                position: offset,
                requested_size: len,
                data_id: l.clip_data_id,
            }));
    }

    /// The app offers local files. All-or-nothing: one name the crate would drop is a refused offer, because a
    /// filtered list would shift every later index (R1 B1).
    pub fn offer_files(&mut self, generation: u32, files: Vec<LocalFile>) {
        if !self.files || !self.ready || files.is_empty() || !files.iter().all(offerable) {
            return;
        }
        let descriptors = files
            .iter()
            .map(|f| {
                let mut d = FileDescriptor::new(f.name.clone());
                d.attributes = Some(ClipboardFileAttributes::NORMAL);
                d.last_write_time = Some(
                    f.mtime
                        .saturating_add(FILETIME_UNIX_OFFSET)
                        .saturating_mul(10_000_000),
                );
                d.file_size = Some(f.size);
                d
            })
            .collect();
        self.offer = Some(Offer {
            generation,
            sizes: files.iter().map(|f| f.size).collect(),
        });
        self.locks.clear();
        self.local_text = false; // a file copy replaces the advertised text, as on any desktop
        self.actions.push(Action::OfferFiles(descriptors));
    }

    /// The app withdraws its file offer: the remote clipboard is emptied (or holds the text offer again).
    pub fn withdraw_files(&mut self) {
        if self.offer.take().is_none() {
            return;
        }
        self.locks.clear();
        self.with_app.clear();
        self.waiting.clear();
        let mut streams: Vec<u32> = self.needs.drain().map(|(s, _)| s).collect();
        streams.sort_unstable();
        for stream in streams {
            self.actions
                .push(Action::SubmitContents(FileContentsResponse::new_error(
                    stream,
                )));
        }
        let formats = if self.local_text {
            text_formats()
        } else {
            Vec::new()
        };
        self.actions.push(Action::Advertise(formats));
    }

    /// The app's bytes for a server file request. Anything not outstanding is ignored.
    pub fn answer_chunk(&mut self, stream: u32, data: Option<Vec<u8>>) {
        if !self.with_app.contains(&stream) || !self.drop_need(stream) {
            return;
        }
        let response = match data {
            Some(d) if d.len() <= MAX_CHUNK => FileContentsResponse::new_data_response(stream, d),
            _ => FileContentsResponse::new_error(stream),
        };
        self.actions.push(Action::SubmitContents(response));
        self.release_waiting();
    }

    /// The app's clipboard holds text: advertise it (again) when the channel is up.
    pub fn offer_text(&mut self) {
        self.local_text = true;
        if self.ready {
            self.actions.push(Action::Advertise(text_formats()));
        }
    }

    /// The app's answer to NeedText `id`. Anything not matching the outstanding request is ignored.
    pub fn answer_text(&mut self, id: u32, text: Option<String>) {
        if self.need.map(|n| n.0) != Some(id) {
            return;
        }
        self.need = None;
        let answer = match text {
            Some(t) if clipboard_text_fits(&t) => OwnedFormatDataResponse::new_unicode_string(&t),
            _ => OwnedFormatDataResponse::new_error(),
        };
        self.actions.push(Action::Answer(answer));
    }

    fn fetch_again_if_asked(&mut self, now: Instant) {
        if self.refetch {
            self.refetch = false;
            self.fetching = Some(now + ANSWER_TIMEOUT);
            self.actions
                .push(Action::Fetch(ClipboardFormatId::CF_UNICODETEXT));
        }
    }
}

/// A name the crate's `initiate_file_copy` keeps unchanged (MS-RDPECLIP 2.2.5.2.3.1, FILECLIP_NO_FILE_PATHS): a
/// non-empty base name of at most 259 UTF-16 units, no path separators or drive prefix.
fn offerable(f: &LocalFile) -> bool {
    !f.name.is_empty()
        && f.name.len() <= MAX_FILE_NAME
        && f.name.encode_utf16().count() <= 259
        && !f.name.contains(['/', '\\', ':'])
        && f.name != "."
        && f.name != ".."
}

fn text_formats() -> Vec<ClipboardFormat> {
    vec![ClipboardFormat::new(ClipboardFormatId::CF_UNICODETEXT)]
}

/// The most UTF-16 bytes a remote text answer may have: more can't decode to at most [`MAX_CLIPBOARD_TEXT`] bytes of
/// UTF-8, so larger answers are refused before decoding.
const MAX_TEXT_WIRE: usize = MAX_CLIPBOARD_TEXT * 2 + 2;

/// Decodes a CF_UNICODETEXT answer: UTF-16LE up to the first NUL, invalid sequences replaced. `None` = too large.
pub fn decode_text(data: &[u8]) -> Option<String> {
    if data.len() > MAX_TEXT_WIRE {
        return None;
    }
    let units: Vec<u16> = data
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .take_while(|u| *u != 0)
        .collect();
    let text = String::from_utf16_lossy(&units);
    clipboard_text_fits(&text).then_some(text)
}

#[derive(Debug)]
pub struct Bridge {
    shared: Arc<Mutex<Shared>>,
    files: bool,
}

impl Bridge {
    /// `files`: the session allows file transfer (Text and files); otherwise no file capability is advertised.
    pub fn new(shared: Arc<Mutex<Shared>>, files: bool) -> Bridge {
        shared.lock().unwrap_or_else(|e| e.into_inner()).files = files;
        Bridge { shared, files }
    }

    fn with<R>(&self, f: impl FnOnce(&mut Shared) -> R) -> R {
        let mut g = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        f(&mut g)
    }
}

impl ironrdp_core::AsAny for Bridge {
    fn as_any(&self) -> &dyn core::any::Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn core::any::Any {
        self
    }
}

impl CliprdrBackend for Bridge {
    fn temporary_directory(&self) -> &str {
        // Sent to the server in a Temporary Directory PDU: a fixed value, never a real local path (R1 B12).
        "C:\\Temp"
    }

    fn client_capabilities(&self) -> ClipboardGeneralCapabilityFlags {
        let text = ClipboardGeneralCapabilityFlags::USE_LONG_FORMAT_NAMES;
        if !self.files {
            return text; // Text only: no file-transfer capabilities are advertised (R1 B7)
        }
        text | ClipboardGeneralCapabilityFlags::STREAM_FILECLIP_ENABLED
            | ClipboardGeneralCapabilityFlags::FILECLIP_NO_FILE_PATHS
            | ClipboardGeneralCapabilityFlags::CAN_LOCK_CLIPDATA
            | ClipboardGeneralCapabilityFlags::HUGE_FILE_SUPPORT_ENABLED
    }

    fn on_ready(&mut self) {
        self.with(|s| {
            s.ready = true;
            s.to_app.push(Event::ClipboardReady);
        });
    }

    fn on_request_format_list(&mut self) {
        // MS-RDPECLIP 1.3.2.1: the client sends its Format List once the channel is up, even when empty.
        self.with(|s| {
            let formats = if s.local_text {
                text_formats()
            } else {
                Vec::new()
            };
            s.actions.push(Action::Advertise(formats));
        });
    }

    fn on_format_list_response(&mut self, _ok: bool) {
        self.with(|s| s.offers.answered());
    }

    fn on_process_negotiated_capabilities(&mut self, _: ClipboardGeneralCapabilityFlags) {}

    fn on_remote_copy(&mut self, formats: &[ClipboardFormat]) {
        let has_text = formats
            .iter()
            .any(|f| f.id() == ClipboardFormatId::CF_UNICODETEXT);
        let file_list = formats.iter().find(|f| {
            f.name()
                .is_some_and(|n| n.value() == ironrdp_cliprdr::pdu::FORMAT_NAME_FILE_LIST)
        });
        self.with(|s| {
            // The remote owns the clipboard now: our advertisements are void, and so is its previous file list.
            s.local_text = false;
            s.offer = None;
            s.locks.clear();
            s.remote_list = None;
            if s.chunk.take().is_some() {
                s.to_app.push(Event::ChunkFailed);
            }
            if let Some(f) = file_list.filter(|_| s.files) {
                // Metadata only; nothing is downloaded until the app asks (R1: no eager download).
                s.actions.push(Action::Fetch(f.id()));
            }
            if !has_text {
                return;
            }
            if s.fetching.is_some() {
                s.refetch = true; // coalesce a flood of copies into one more fetch
            } else {
                s.fetching = Some(Instant::now() + ANSWER_TIMEOUT);
                s.actions
                    .push(Action::Fetch(ClipboardFormatId::CF_UNICODETEXT));
            }
        });
    }

    fn on_format_data_request(&mut self, request: FormatDataRequest) {
        self.with(|s| {
            let text = request.format == ClipboardFormatId::CF_UNICODETEXT;
            if !text || !s.local_text || s.need.is_some() {
                // Not advertised, or one request is already with the app: refuse at once (one at a time).
                s.actions
                    .push(Action::Answer(OwnedFormatDataResponse::new_error()));
                return;
            }
            s.next_id = s.next_id.wrapping_add(1);
            s.need = Some((s.next_id, Instant::now() + ANSWER_TIMEOUT));
            s.to_app.push(Event::NeedText { id: s.next_id });
        });
    }

    fn on_format_data_response(&mut self, response: FormatDataResponse<'_>) {
        self.with(|s| {
            if s.fetching.take().is_none() {
                return; // nothing asked (or it already timed out): ignore (R1 B4)
            }
            if !response.is_error() {
                match decode_text(response.data()) {
                    Some(t) => s.to_app.push(Event::RemoteText(t)),
                    None => s.to_app.push(Event::RemoteTextTooLarge),
                }
            }
            s.fetch_again_if_asked(Instant::now());
        });
    }

    fn on_remote_file_list(&mut self, files: &[FileDescriptor], clip_data_id: Option<u32>) {
        self.with(|s| {
            if !s.files {
                return;
            }
            let ok = files.len() <= MAX_REMOTE_FILES
                && files
                    .iter()
                    .all(|f| !f.name.is_empty() && f.name.len() <= MAX_FILE_NAME);
            if !ok || files.is_empty() {
                s.to_app.push(Event::RemoteFilesRefused {
                    count: u32::try_from(files.len()).unwrap_or(u32::MAX),
                });
                return;
            }
            s.lists = s.lists.wrapping_add(1);
            s.remote_list = Some(RemoteList {
                id: s.lists,
                clip_data_id,
                len: files.len(),
            });
            let list = files
                .iter()
                .enumerate()
                .map(|(i, f)| RemoteFile {
                    index: i as u32,
                    name: f.name.clone(),
                    size: f.file_size,
                    dir: f
                        .attributes
                        .is_some_and(|a| a.contains(ClipboardFileAttributes::DIRECTORY)),
                    nested: f.relative_path.as_deref().is_some_and(|p| !p.is_empty()),
                })
                .collect();
            s.to_app.push(Event::RemoteFiles {
                list: s.lists,
                files: list,
            });
        });
    }

    fn on_file_contents_request(&mut self, request: FileContentsRequest) {
        self.with(|s| {
            let stream = request.stream_id;
            let index = u32::try_from(request.index).unwrap_or(u32::MAX);
            // Every refusal goes to the server as an error answer and to the app with why: a copy on the remote
            // that can't finish is never silent (RC1: a 16 MB file never arrived and nothing said so).
            let refuse = |s: &mut Shared, generation: u32, why: ServeRefusal| {
                s.actions
                    .push(Action::SubmitContents(FileContentsResponse::new_error(
                        stream,
                    )));
                s.to_app.push(Event::ServeRefused {
                    generation,
                    index,
                    why,
                });
            };
            let Some(offer) = s.offer.as_ref() else {
                return refuse(s, 0, ServeRefusal::NotOffered);
            };
            let current = offer.generation;
            // The offer the request means: the one its lock was taken on, else the current one (R1 B1).
            let generation = match request.data_id {
                Some(id) => s.locks.get(&id).copied(),
                None => Some(offer.generation),
            };
            let size = usize::try_from(request.index)
                .ok()
                .and_then(|i| offer.sizes.get(i).copied());
            let Some(generation) = generation else {
                return refuse(s, current, ServeRefusal::NotOffered);
            };
            if generation != current {
                return refuse(s, generation, ServeRefusal::NotOffered);
            }
            let Some(size) = size else {
                return refuse(s, generation, ServeRefusal::OutOfRange);
            };
            if request.flags.contains(FileContentsFlags::SIZE) {
                s.actions.push(Action::SubmitContents(
                    FileContentsResponse::new_size_response(stream, size),
                ));
                return;
            }
            // Nothing asked or nothing left: an empty answer (end of file), as on any stream.
            if request.requested_size == 0 || request.position >= size {
                s.actions.push(Action::SubmitContents(
                    FileContentsResponse::new_data_response(stream, Vec::new()),
                ));
                return;
            }
            if s.needs.contains_key(&stream) || s.needs.len() >= MAX_NEED_CHUNKS + MAX_QUEUED_CHUNKS
            {
                return refuse(s, generation, ServeRefusal::TooManyRequests);
            }
            // More than MAX_CHUNK asked (Windows asks for larger pieces of larger files): a short answer of
            // MAX_CHUNK, never a refusal. The server asks again from where the answer ended.
            let len = (size - request.position)
                .min(u64::from(request.requested_size))
                .min(MAX_CHUNK as u64) as u32;
            s.needs
                .insert(stream, (Instant::now() + CHUNK_TIMEOUT, generation, index));
            s.waiting.push_back(Event::NeedChunk {
                generation,
                stream,
                index,
                offset: request.position,
                len,
            });
            s.release_waiting();
        });
    }

    fn on_file_contents_response(&mut self, response: FileContentsResponse<'_>) {
        self.with(|s| {
            let Some(c) = s
                .chunk
                .as_ref()
                .filter(|c| c.stream == response.stream_id())
            else {
                return; // not ours or already timed out (R1 B4)
            };
            let asked = c.len as usize;
            s.chunk = None;
            if response.is_error() || response.data().len() > asked {
                s.to_app.push(Event::ChunkFailed);
            } else {
                s.to_app.push(Event::RemoteChunk {
                    data: response.data().to_vec(),
                });
            }
        });
    }

    fn on_lock(&mut self, data_id: LockDataId) {
        self.with(|s| {
            if let Some(o) = s.offer.as_ref()
                && s.locks.len() < MAX_LOCKS
            {
                s.locks.insert(data_id.0, o.generation);
            }
        });
    }

    fn on_unlock(&mut self, data_id: LockDataId) {
        self.with(|s| {
            s.locks.remove(&data_id.0);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bridge() -> (Bridge, Arc<Mutex<Shared>>) {
        let shared = Arc::new(Mutex::new(Shared::default()));
        (Bridge::new(shared.clone(), true), shared)
    }

    fn utf16(s: &str) -> Vec<u8> {
        s.encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect()
    }

    fn text_request() -> FormatDataRequest {
        FormatDataRequest {
            format: ClipboardFormatId::CF_UNICODETEXT,
        }
    }

    #[test]
    fn text_decodes_to_the_first_nul_and_replaces_bad_surrogates() {
        assert_eq!(decode_text(&utf16("héllo\r\n🙂")).unwrap(), "héllo\r\n🙂");
        let mut bad = vec![0x00, 0xD8]; // lone high surrogate
        bad.extend(utf16("x"));
        assert_eq!(decode_text(&bad).unwrap(), "\u{FFFD}x");
        assert_eq!(decode_text(&[]).unwrap(), "");
        assert_eq!(decode_text(b"a").unwrap(), "", "odd byte ignored");
    }

    #[test]
    fn oversized_text_is_refused_before_decoding() {
        assert!(decode_text(&vec![b'a'; MAX_TEXT_WIRE + 2]).is_none());
        // Under the wire cap but over the UTF-8 cap after decoding (3-byte chars).
        let big: String = std::iter::repeat_n('€', MAX_CLIPBOARD_TEXT / 3 + 1).collect();
        assert!(decode_text(&utf16(&big)).is_none());
    }

    #[test]
    fn unsolicited_and_late_answers_are_ignored_and_copies_coalesce() {
        let (mut b, shared) = bridge();
        b.on_ready();
        b.on_format_data_response(FormatDataResponse::new_data(utf16("sneaky")));
        for _ in 0..50 {
            b.on_remote_copy(&text_formats()); // a flood while the first fetch is outstanding
        }
        b.on_format_data_response(FormatDataResponse::new_data(utf16("copied")));
        let (actions, events) = shared.lock().unwrap().take();
        let fetches = actions
            .iter()
            .filter(|a| matches!(a, Action::Fetch(_)))
            .count();
        assert_eq!(fetches, 2, "the first, plus one for the whole flood");
        assert_eq!(
            events,
            vec![Event::ClipboardReady, Event::RemoteText("copied".into())]
        );
        // The second fetch times out; its late answer is ignored.
        let mut s = shared.lock().unwrap();
        s.expire(Instant::now() + ANSWER_TIMEOUT * 2);
        assert!(s.deadline().is_none());
        drop(s);
        b.on_format_data_response(FormatDataResponse::new_data(utf16("late")));
        assert!(shared.lock().unwrap().take().1.is_empty());
    }

    #[test]
    fn local_text_is_asked_for_only_when_the_server_wants_it() {
        let (mut b, shared) = bridge();
        shared.lock().unwrap().offer_text();
        assert!(
            shared.lock().unwrap().take().0.is_empty(),
            "not before the channel is up"
        );
        b.on_ready();
        b.on_request_format_list();
        b.on_format_data_request(text_request());
        b.on_format_data_request(text_request()); // second while the first is with the app: refused
        b.on_format_data_request(FormatDataRequest {
            format: ClipboardFormatId::CF_DIB,
        });
        let (actions, events) = shared.lock().unwrap().take();
        assert!(matches!(&actions[0], Action::Advertise(f) if f.len() == 1));
        assert!(matches!(&actions[1], Action::Answer(r) if r.is_error()));
        assert!(matches!(&actions[2], Action::Answer(r) if r.is_error()));
        assert_eq!(events.last(), Some(&Event::NeedText { id: 1 }));
        let mut s = shared.lock().unwrap();
        s.answer_text(99, Some("wrong id".into()));
        assert!(s.take().0.is_empty());
        s.answer_text(1, Some("from mac".into()));
        match &s.take().0[0] {
            Action::Answer(r) => assert_eq!(r.to_unicode_string().unwrap(), "from mac"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn an_unanswered_need_is_refused_at_the_deadline_and_a_remote_copy_voids_the_offer() {
        let (mut b, shared) = bridge();
        b.on_ready();
        shared.lock().unwrap().offer_text();
        b.on_format_data_request(text_request());
        let mut s = shared.lock().unwrap();
        s.take();
        let d = s.deadline().unwrap();
        s.expire(d);
        assert!(matches!(&s.take().0[..], [Action::Answer(r)] if r.is_error()));
        s.answer_text(1, Some("too late".into()));
        assert!(s.take().0.is_empty());
        drop(s);
        b.on_remote_copy(&[]);
        b.on_format_data_request(text_request());
        assert!(
            matches!(&shared.lock().unwrap().take().0[..], [Action::Answer(r)] if r.is_error())
        );
    }

    fn remote_file(name: &str, size: u64) -> FileDescriptor {
        let mut d = FileDescriptor::new(name);
        d.file_size = Some(size);
        d
    }

    fn file_list_format() -> ClipboardFormat {
        ClipboardFormat::new(ClipboardFormatId(0xC0FF))
            .with_name(ironrdp_cliprdr::pdu::ClipboardFormatName::FILE_LIST)
    }

    fn local(name: &str, size: u64) -> LocalFile {
        LocalFile {
            name: name.into(),
            size,
            mtime: 1_700_000_000,
        }
    }

    fn range(
        stream: u32,
        index: i32,
        position: u64,
        size: u32,
        data_id: Option<u32>,
    ) -> FileContentsRequest {
        FileContentsRequest {
            stream_id: stream,
            index,
            flags: FileContentsFlags::RANGE,
            position,
            requested_size: size,
            data_id,
        }
    }

    #[test]
    fn a_remote_file_copy_fetches_metadata_only_and_lists_keep_wire_indexes() {
        let (mut b, shared) = bridge();
        b.on_ready();
        b.on_remote_copy(&[file_list_format()]);
        let (actions, _) = shared.lock().unwrap().take();
        assert!(matches!(
            &actions[..],
            [Action::Fetch(ClipboardFormatId(0xC0FF))]
        ));
        b.on_remote_file_list(
            &[remote_file("a.txt", 3), remote_file("b.bin", 9)],
            Some(42),
        );
        let (_, events) = shared.lock().unwrap().take();
        match &events[..] {
            [Event::RemoteFiles { list: 1, files }] => {
                assert_eq!(files[1].index, 1);
                assert_eq!(files[1].name, "b.bin");
                assert_eq!(files[1].size, Some(9));
            }
            other => panic!("{other:?}"),
        }
        let too_many: Vec<_> = (0..MAX_REMOTE_FILES + 1)
            .map(|i| remote_file(&format!("{i}"), 1))
            .collect();
        b.on_remote_file_list(&too_many, None);
        let (_, events) = shared.lock().unwrap().take();
        assert!(matches!(&events[..], [Event::RemoteFilesRefused { .. }]));
    }

    #[test]
    fn chunk_fetches_are_one_at_a_time_bounded_and_tied_to_the_current_list() {
        let (mut b, shared) = bridge();
        b.on_ready();
        b.on_remote_file_list(&[remote_file("a.txt", 3)], Some(42));
        let now = Instant::now();
        let mut s = shared.lock().unwrap();
        s.take();
        s.fetch_chunk(99, 0, 0, 3, now); // a stale list id
        s.fetch_chunk(1, 5, 0, 3, now); // index out of range
        assert_eq!(s.take().1, vec![Event::ChunkFailed, Event::ChunkFailed]);
        s.fetch_chunk(1, 0, 0, 3, now);
        s.fetch_chunk(1, 0, 3, 3, now); // a second while the first is outstanding
        let (actions, events) = s.take();
        match &actions[..] {
            [Action::RequestContents(r)] => {
                assert_eq!(
                    (r.index, r.position, r.requested_size, r.data_id),
                    (0, 0, 3, Some(42))
                );
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(events, vec![Event::ChunkFailed]);
        drop(s);
        // An answer longer than asked is refused (R1 B4); a wrong stream is ignored.
        b.on_file_contents_response(FileContentsResponse::new_data_response(77, vec![1, 2, 3]));
        b.on_file_contents_response(FileContentsResponse::new_data_response(1, vec![1, 2, 3, 4]));
        assert_eq!(shared.lock().unwrap().take().1, vec![Event::ChunkFailed]);
        let mut s = shared.lock().unwrap();
        s.fetch_chunk(1, 0, 0, 3, now);
        drop(s);
        b.on_file_contents_response(FileContentsResponse::new_data_response(2, vec![7, 8, 9]));
        assert_eq!(
            shared.lock().unwrap().take().1,
            vec![Event::RemoteChunk {
                data: vec![7, 8, 9]
            }]
        );
        // A fetch that never comes back fails at its deadline; its late answer is ignored.
        let mut s = shared.lock().unwrap();
        s.fetch_chunk(1, 0, 0, 3, now);
        s.take();
        s.expire(now + CHUNK_TIMEOUT);
        assert_eq!(s.take().1, vec![Event::ChunkFailed]);
        drop(s);
        b.on_file_contents_response(FileContentsResponse::new_data_response(3, vec![1]));
        assert!(shared.lock().unwrap().take().1.is_empty());
    }

    #[test]
    fn a_new_remote_copy_voids_the_list_and_the_outstanding_fetch() {
        let (mut b, shared) = bridge();
        b.on_ready();
        b.on_remote_file_list(&[remote_file("a.txt", 3)], None);
        shared
            .lock()
            .unwrap()
            .fetch_chunk(1, 0, 0, 3, Instant::now());
        shared.lock().unwrap().take();
        b.on_remote_copy(&text_formats());
        let mut s = shared.lock().unwrap();
        assert!(s.take().1.contains(&Event::ChunkFailed));
        s.fetch_chunk(1, 0, 0, 3, Instant::now());
        assert_eq!(s.take().1, vec![Event::ChunkFailed]);
    }

    #[test]
    fn offers_are_all_or_nothing_and_requests_are_served_for_their_own_generation() {
        let (mut b, shared) = bridge();
        b.on_ready();
        let mut s = shared.lock().unwrap();
        s.offer_files(1, vec![local("ok.txt", 10), local("bad/name", 1)]);
        s.offer_files(1, vec![local("ok.txt", 10), local(&"x".repeat(300), 1)]);
        assert!(s.take().0.is_empty(), "nothing offered");
        s.offer_files(1, vec![local("ok.txt", 10), local("big.iso", 5_000_000)]);
        assert!(matches!(&s.take().0[..], [Action::OfferFiles(d)] if d.len() == 2));
        drop(s);
        b.on_lock(LockDataId(7));
        // SIZE from our own metadata; RANGE clamped to the file and handed to the app.
        b.on_file_contents_request(FileContentsRequest {
            stream_id: 1,
            index: 1,
            flags: FileContentsFlags::SIZE,
            position: 0,
            requested_size: 8,
            data_id: Some(7),
        });
        b.on_file_contents_request(range(2, 0, 4, 65536, Some(7)));
        let (actions, events) = shared.lock().unwrap().take();
        assert!(matches!(&actions[..], [Action::SubmitContents(r)] if !r.is_error()));
        assert_eq!(
            events,
            vec![Event::NeedChunk {
                generation: 1,
                stream: 2,
                index: 0,
                offset: 4,
                len: 6
            }]
        );
        // A newer offer: requests on the old lock are refused, never served from the new list (R1 B1).
        shared
            .lock()
            .unwrap()
            .offer_files(2, vec![local("other.txt", 10)]);
        shared.lock().unwrap().take();
        b.on_file_contents_request(range(3, 0, 0, 10, Some(7)));
        b.on_file_contents_request(range(4, 9, 0, 10, None)); // index out of range
        b.on_file_contents_request(range(6, 0, 0, 10, Some(99))); // a lock never taken
        // More than MAX_CHUNK asked: served short, never refused.
        b.on_file_contents_request(range(5, 0, 0, MAX_CHUNK as u32 + 1, None));
        let (actions, events) = shared.lock().unwrap().take();
        assert_eq!(actions.len(), 3);
        assert!(
            actions
                .iter()
                .all(|a| matches!(a, Action::SubmitContents(r) if r.is_error()))
        );
        // Each refusal is told to the app, with why.
        assert_eq!(
            events,
            vec![
                // The newer offer dropped the old locks: the request is for a file no longer on offer.
                Event::ServeRefused {
                    generation: 2,
                    index: 0,
                    why: ServeRefusal::NotOffered
                },
                Event::ServeRefused {
                    generation: 2,
                    index: 9,
                    why: ServeRefusal::OutOfRange
                },
                Event::ServeRefused {
                    generation: 2,
                    index: 0,
                    why: ServeRefusal::NotOffered
                },
                Event::NeedChunk {
                    generation: 2,
                    stream: 5,
                    index: 0,
                    offset: 0,
                    len: 10
                },
            ]
        );
        // No offer at all.
        shared.lock().unwrap().withdraw_files();
        shared.lock().unwrap().take();
        b.on_file_contents_request(range(7, 0, 0, 10, None));
        assert_eq!(
            shared.lock().unwrap().take().1,
            vec![Event::ServeRefused {
                generation: 0,
                index: 0,
                why: ServeRefusal::NotOffered
            }]
        );
    }

    #[test]
    fn server_requests_are_capped_answered_once_and_refused_at_the_deadline() {
        let (mut b, shared) = bridge();
        b.on_ready();
        shared
            .lock()
            .unwrap()
            .offer_files(1, vec![local("a.txt", 100)]);
        shared.lock().unwrap().take();
        let total = (MAX_NEED_CHUNKS + MAX_QUEUED_CHUNKS) as u32;
        for stream in 1..=total + 1 {
            b.on_file_contents_request(range(stream, 0, 0, 10, None));
        }
        let (actions, events) = shared.lock().unwrap().take();
        // MAX_NEED_CHUNKS go to the app; the rest wait; the one past the queue is refused and reported.
        let asked = |e: &[Event]| {
            e.iter()
                .filter(|e| matches!(e, Event::NeedChunk { .. }))
                .count()
        };
        assert_eq!(asked(&events), MAX_NEED_CHUNKS);
        assert!(events.contains(&Event::ServeRefused {
            generation: 1,
            index: 0,
            why: ServeRefusal::TooManyRequests
        }));
        assert!(
            matches!(&actions[..], [Action::SubmitContents(r)] if r.is_error()),
            "the one over the cap"
        );
        // The same stream asked twice while outstanding is refused, not served twice.
        b.on_file_contents_request(range(1, 0, 0, 10, None));
        assert_eq!(shared.lock().unwrap().take().0.len(), 1);
        let mut s = shared.lock().unwrap();
        s.answer_chunk(1, Some(vec![0; 10]));
        s.answer_chunk(1, Some(vec![0; 10])); // twice: the second is ignored
        s.answer_chunk(99, Some(vec![0; 10])); // unknown
        s.answer_chunk(total, Some(vec![0; 10])); // still waiting: the app was never asked for it
        let (actions, events) = s.take();
        assert_eq!(actions.len(), 1);
        // A freed slot hands the oldest waiting request to the app.
        assert!(matches!(
            &events[..],
            [Event::NeedChunk {
                stream,
                ..
            }] if *stream == MAX_NEED_CHUNKS as u32 + 1
        ));
        assert!(s.deadline().is_some());
        s.expire(Instant::now() + CHUNK_TIMEOUT * 2);
        let (actions, events) = s.take();
        assert_eq!(actions.len(), total as usize - 1);
        assert!(events.iter().all(|e| matches!(
            e,
            Event::ServeRefused {
                why: ServeRefusal::TimedOut,
                ..
            }
        )));
        assert_eq!(events.len(), total as usize - 1);
        assert!(s.deadline().is_none(), "nothing left armed");
        // Withdrawing the offer empties the remote clipboard.
        s.withdraw_files();
        assert!(matches!(&s.take().0[..], [Action::Advertise(f)] if f.is_empty()));
    }

    /// RC1: a 16,873,216-byte file offered to Windows never arrived (a 31-byte one did). A server that reads with
    /// pieces larger than MAX_CHUNK, or many at once, gets every byte in order at every size, and the copy matches.
    #[test]
    fn offered_files_of_every_size_arrive_whole_whatever_the_server_asks_for() {
        const RC1_ZIP: u64 = 16_873_216;
        let sizes = [
            31u64,
            4096,
            MAX_CHUNK as u64 - 1,
            MAX_CHUNK as u64,
            MAX_CHUNK as u64 + 1,
            5 * MAX_CHUNK as u64 + 17,
            RC1_ZIP,
        ];
        // What a server may ask for per request: small pieces, exactly the cap, Explorer-sized pieces, and the
        // whole file at once.
        let pieces = [64 * 1024u32, MAX_CHUNK as u32, 8 << 20, u32::MAX];
        for size in sizes {
            let file: Vec<u8> = (0..size).map(|i| (i * 31 % 251) as u8).collect();
            for piece in pieces {
                for parallel in [1usize, 8] {
                    let (mut b, shared) = bridge();
                    b.on_ready();
                    shared
                        .lock()
                        .unwrap()
                        .offer_files(1, vec![local("rc1.zip", size)]);
                    shared.lock().unwrap().take();
                    b.on_lock(LockDataId(3));
                    let mut got = vec![0u8; file.len()];
                    let mut written = 0u64;
                    let mut next = 0u64; // where the server asks next
                    let mut stream = 0u32;
                    let mut asked: HashMap<u32, (u64, u64)> = HashMap::new(); // stream → (from, to)
                    let mut rounds = 0;
                    let mut events: Vec<Event> = Vec::new();
                    while written < size {
                        rounds += 1;
                        assert!(rounds < 100_000, "no progress at {size}/{piece}/{parallel}");
                        // The server keeps up to `parallel` requests outstanding.
                        while asked.len() < parallel && next < size {
                            stream += 1;
                            b.on_file_contents_request(range(stream, 0, next, piece, Some(3)));
                            let to = next.saturating_add(u64::from(piece)).min(size);
                            asked.insert(stream, (next, to));
                            next = to;
                        }
                        // The app answers what it was asked, from the file.
                        events.extend(shared.lock().unwrap().take().1);
                        for e in std::mem::take(&mut events) {
                            match e {
                                Event::NeedChunk {
                                    stream,
                                    offset,
                                    len,
                                    ..
                                } => {
                                    let at = offset as usize;
                                    shared.lock().unwrap().answer_chunk(
                                        stream,
                                        Some(file[at..at + len as usize].to_vec()),
                                    );
                                }
                                other => panic!("{other:?} at {size}/{piece}/{parallel}"),
                            }
                        }
                        // The server takes the answers; a short one is asked again from where it ended.
                        let (actions, released) = shared.lock().unwrap().take();
                        events.extend(released);
                        for a in actions {
                            let Action::SubmitContents(r) = a else {
                                panic!("{a:?}");
                            };
                            assert!(!r.is_error(), "{size}/{piece}/{parallel}");
                            let (at, asked_end) =
                                asked.remove(&r.stream_id()).expect("answer to a request");
                            let d = r.data();
                            assert!(d.len() <= MAX_CHUNK && !d.is_empty());
                            got[at as usize..at as usize + d.len()].copy_from_slice(d);
                            written += d.len() as u64;
                            let end = at + d.len() as u64;
                            assert!(end <= asked_end, "no more than asked");
                            if end < asked_end {
                                stream += 1;
                                b.on_file_contents_request(range(
                                    stream,
                                    0,
                                    end,
                                    (asked_end - end) as u32,
                                    Some(3),
                                ));
                                asked.insert(stream, (end, asked_end));
                            }
                        }
                    }
                    assert_eq!(written, size, "{size}/{piece}/{parallel}: every byte once");
                    assert!(asked.is_empty() && events.is_empty());
                    assert!(got == file, "{size}/{piece}/{parallel}: the copy differs");
                    // Past the end: an empty answer, not an error.
                    b.on_file_contents_request(range(stream + 1, 0, size, piece, Some(3)));
                    let (actions, events) = shared.lock().unwrap().take();
                    assert!(events.is_empty());
                    assert!(
                        matches!(&actions[..], [Action::SubmitContents(r)] if !r.is_error() && r.data().is_empty())
                    );
                }
            }
        }
    }

    #[test]
    fn text_only_sessions_ignore_files() {
        let shared = Arc::new(Mutex::new(Shared::default()));
        let mut b = Bridge::new(shared.clone(), false);
        assert!(
            !b.client_capabilities()
                .contains(ClipboardGeneralCapabilityFlags::STREAM_FILECLIP_ENABLED)
        );
        b.on_ready();
        b.on_remote_copy(&[file_list_format()]);
        b.on_remote_file_list(&[remote_file("a.txt", 3)], None);
        let mut s = shared.lock().unwrap();
        s.offer_files(1, vec![local("a.txt", 1)]);
        let (actions, events) = s.take();
        assert!(actions.is_empty());
        assert_eq!(events, vec![Event::ClipboardReady]);
    }

    #[test]
    fn over_long_local_text_is_refused_not_cut() {
        let (mut b, shared) = bridge();
        b.on_ready();
        shared.lock().unwrap().offer_text();
        b.on_format_data_request(text_request());
        let mut s = shared.lock().unwrap();
        s.take();
        s.answer_text(1, Some("a".repeat(MAX_CLIPBOARD_TEXT + 1)));
        assert!(matches!(&s.take().0[..], [Action::Answer(r)] if r.is_error()));
    }
}
