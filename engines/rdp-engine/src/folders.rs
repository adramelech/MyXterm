//! Shared folders (MS-RDPEFS drives; docs/design/RDP_FOLDERS_GATEWAY.md, review RDP_FOLDERS_GATEWAY_R1).
//!
//! The helper has no file access. It decodes what the server asks for, sends it to the app as a [`Request`], and turns the
//! app's answer into the server's format. Every rule about files is the app's (`crates/rdp-folders`); what is here keeps the
//! channel from hurting the session:
//! - `ironrdp-rdpdr` decodes and encodes, wrapped by [`Drives`]: its error or panic on a file request is an error answer to
//!   that request, on anything else it ends the sharing, never the session;
//! - lengths are checked before that crate copies anything; "tell me about changes" requests end here;
//! - per folder at most [`ACTIVE`] requests are with the app and [`WAITING`] wait, with a byte limit on both; an answer that
//!   makes no progress for [`TIMEOUT`] is given up;
//! - everything for the channel goes through one queue of whole packets ([`Shared::flush`]), sent in small slices by the
//!   session loop when the socket has room, behind keys and the mouse.

use ironrdp_core::impl_as_any;
use ironrdp_pdu::PduResult;
use ironrdp_pdu::gcc::ChannelName;
use ironrdp_rdpdr::pdu::RdpdrPdu;
use ironrdp_rdpdr::pdu::efs::{
    Boolean, Characteristics, ClientDriveQueryDirectoryResponse,
    ClientDriveQueryInformationResponse, ClientDriveQueryVolumeInformationResponse,
    DeviceControlRequest, DeviceIoRequest, DeviceIoResponse, FileAttributeTagInformation,
    FileAttributes, FileBasicInformation, FileBothDirectoryInformation, FileDirectoryInformation,
    FileFsAttributeInformation, FileFsDeviceInformation, FileFsFullSizeInformation,
    FileFsSizeInformation, FileFsVolumeInformation, FileFullDirectoryInformation,
    FileInformationClass, FileInformationClassLevel, FileNamesInformation, FileStandardInformation,
    FileSystemAttributes, FileSystemInformationClass, FileSystemInformationClassLevel,
    LockOperation, MajorFunction, NtStatus, ServerDeviceAnnounceResponse, ServerDriveIoRequest,
};
use ironrdp_rdpdr::pdu::esc::{ScardCall, ScardIoCtlCode};
use ironrdp_rdpdr::{Rdpdr, RdpdrBackend};
use ironrdp_svc::{SvcClientProcessor, SvcMessage, SvcProcessor};
use myxterm_rdp::folders::{
    self as wire, Answer, How, LockKind, MAX_LOCKS, MAX_PATH, MAX_SHARES, MAX_TRANSFER, Meta, Op,
    Open, Reply, Request, Status,
};
use myxterm_rdp::proto::FolderState;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Requests of one folder with the app at once.
pub const ACTIVE: usize = 16;
/// Requests of one folder waiting here.
pub const WAITING: usize = 64;
/// Bytes of one folder's reads and writes with the app, and as many again waiting; a single request may be larger than what
/// is left when it is alone.
const BYTES: usize = 4 << 20;
/// No folder gets more work while this much waits for the server's line.
const UNSENT: usize = 4 << 20;
/// The app has this long for the next answer of a folder. The app itself gives a request up after 25 s.
pub const TIMEOUT: Duration = Duration::from_secs(30);
/// Opens that were given up and whose file must be closed when it comes after all.
const LATE: usize = 256;
/// Anything but a write that is longer than this isn't a request a server sends.
const MAX_SMALL: usize = 64 << 10;

const IO_REQUEST: &[u8] = b"rDRI";
const IO_HEADER: usize = 24;
const DEVICE_LIST: &[u8] = b"rDAD";

type Frame = zeroize::Zeroizing<Vec<u8>>;

/// The session's shared folders. One for the whole helper: a handover to another server keeps it.
#[derive(Clone)]
pub struct Shared {
    state: Arc<Mutex<State>>,
    off: Off,
}

/// The person stopped the sharing: set on the stdin thread, so that it is never lost in a sign-in or a handover, and for
/// good.
#[derive(Clone, Default)]
pub struct Off(Arc<AtomicBool>);

impl Off {
    pub fn set(&self) {
        self.0.store(true, Ordering::Release);
    }

    fn get(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

struct State {
    names: Vec<String>,
    /// For the server, in order.
    out: Vec<SvcMessage>,
    /// For the app.
    asks: Vec<Frame>,
    told: FolderState,
    now: FolderState,
    next_id: u32,
    active: HashMap<u32, Pending>,
    lanes: [Lane; MAX_SHARES],
    /// Opens given up, by request, with their folder.
    late: HashMap<u32, u8>,
    /// Encoded bytes the session loop still has to send.
    unsent: usize,
    /// The app got a request since the last [`wire::RESET`].
    used: bool,
    accepted: usize,
    answered: HashSet<u32>,
}

#[derive(Default)]
struct Lane {
    active: usize,
    bytes: usize,
    waiting: VecDeque<(Pending, Op)>,
    waiting_bytes: usize,
    /// The last time something of this folder moved, while requests are with the app.
    moved: Option<Instant>,
}

struct Pending {
    io: DeviceIoRequest,
    share: u8,
    what: What,
    bytes: usize,
    /// A read's pieces.
    data: Vec<u8>,
}

/// What the server is answered with.
#[derive(Clone, PartialEq)]
enum What {
    Create,
    Read,
    Write,
    /// Nothing but the status: close, flush, lock.
    Plain,
    /// The length is repeated.
    Set(u32),
    Info(u32),
    List {
        class: u32,
        first: bool,
    },
    Volume(u32),
}

/// Bytes the answers of a major function have behind the status when there is nothing to say.
fn empty_body(major: &MajorFunction) -> usize {
    match major {
        MajorFunction::Read
        | MajorFunction::QueryInformation
        | MajorFunction::SetInformation
        | MajorFunction::QueryVolumeInformation
        | MajorFunction::SetVolumeInformation
        | MajorFunction::DeviceControl => 4,
        _ => 5,
    }
}

/// One `DR_DEVICE_IOCOMPLETION`.
fn completion(device: u32, id: u32, status: Status, body: &[&[u8]]) -> SvcMessage {
    let mut v = Vec::with_capacity(16 + body.iter().map(|b| b.len()).sum::<usize>());
    v.extend_from_slice(b"rDCI");
    for n in [device, id, status.0] {
        v.extend_from_slice(&n.to_le_bytes());
    }
    for b in body {
        v.extend_from_slice(b);
    }
    SvcMessage::from(v)
}

fn refused(io: &DeviceIoRequest, status: Status) -> SvcMessage {
    let zeros = [0u8; 5];
    completion(
        io.device_id,
        io.completion_id,
        status,
        &[&zeros[..empty_body(&io.major_function)]],
    )
}

impl Shared {
    /// `names`: the drives, in the app's order.
    pub fn new(names: &[String], off: Off) -> Shared {
        Shared {
            state: Arc::new(Mutex::new(State {
                names: names.iter().take(MAX_SHARES).cloned().collect(),
                out: Vec::new(),
                asks: Vec::new(),
                told: FolderState::Waiting,
                now: FolderState::Waiting,
                next_id: 0,
                active: HashMap::new(),
                lanes: Default::default(),
                late: HashMap::new(),
                unsent: 0,
                used: false,
                accepted: 0,
                answered: HashSet::new(),
            })),
            off,
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The channel for a new connection. What an earlier server had open is closed; after "stop" there is no drive.
    pub fn channel(&self) -> Drives {
        let names = {
            let mut g = self.lock();
            g.start_over();
            g.unsent = 0;
            if self.off.get() {
                g.now = FolderState::Stopped;
                Vec::new()
            } else {
                g.now = FolderState::Waiting;
                g.names.clone()
            }
        };
        let drives = names
            .into_iter()
            .zip(1u32..)
            .map(|(name, id)| (id, name))
            .collect();
        let no_devices = self.off.get();
        let inner = (!no_devices).then(|| {
            Rdpdr::new(
                Box::new(Bridge(self.clone())),
                // Not this computer's name.
                "MYXTERM".into(),
            )
            .with_drives(Some(drives))
        });
        Drives {
            inner,
            no_devices,
            shared: self.clone(),
        }
    }

    /// The person stopped the sharing ([`Off`]).
    pub fn stopped(&self) -> bool {
        self.off.get()
    }

    /// The app answered.
    pub fn reply(&self, r: Reply) {
        self.lock().reply(r, Instant::now());
    }

    /// When [`Shared::expire`] has something to do.
    pub fn deadline(&self) -> Option<Instant> {
        self.lock()
            .lanes
            .iter()
            .filter_map(|l| l.moved)
            .min()
            .map(|t| t + TIMEOUT)
    }

    pub fn expire(&self, now: Instant) {
        self.lock().expire(now);
    }

    /// What is ready: messages for the server, frames for the app, a state the app doesn't know yet. `unsent`: bytes the
    /// caller still has to send.
    pub fn flush(&self, unsent: usize) -> (Vec<SvcMessage>, Vec<Frame>, Option<FolderState>) {
        let mut g = self.lock();
        g.unsent = unsent;
        for share in 0..MAX_SHARES {
            g.admit(share, Instant::now());
        }
        let state = (g.now != g.told).then_some(g.now);
        g.told = g.now;
        (
            std::mem::take(&mut g.out),
            std::mem::take(&mut g.asks),
            state,
        )
    }
}

impl State {
    /// Forgets everything of the server before; the app closes its files.
    fn start_over(&mut self) {
        self.active.clear();
        self.lanes = Default::default();
        self.late.clear();
        self.out.clear();
        self.accepted = 0;
        self.answered.clear();
        if self.used {
            self.used = false;
            self.asks.clear();
            self.asks.push(wire::encode_reset());
        }
    }

    /// Sharing ends on this connection: every open question is answered, the app closes its files.
    fn finish(&mut self, state: FolderState) {
        let ids: Vec<u32> = self.active.keys().copied().collect();
        let mut open: Vec<Pending> = ids.iter().filter_map(|id| self.active.remove(id)).collect();
        for l in &mut self.lanes {
            open.extend(l.waiting.drain(..).map(|w| w.0));
        }
        let answers: Vec<SvcMessage> = open
            .iter()
            .map(|p| refused(&p.io, Status::CANCELLED))
            .collect();
        let before = std::mem::take(&mut self.out);
        self.start_over();
        self.out = before;
        self.out.extend(answers);
        self.now = state;
    }

    fn ask(&mut self, r: &Request) {
        self.used = true;
        self.asks.extend(wire::encode(r));
    }

    fn id(&mut self) -> u32 {
        loop {
            self.next_id = self.next_id.wrapping_add(1);
            // After 2^32 of them: not one that is still in use.
            if !self.active.contains_key(&self.next_id) && !self.late.contains_key(&self.next_id) {
                return self.next_id;
            }
        }
    }

    fn submit(&mut self, io: DeviceIoRequest, what: What, op: Op, bytes: usize) {
        let Some(share) = io
            .device_id
            .checked_sub(1)
            .and_then(|n| usize::try_from(n).ok())
            .filter(|n| *n < self.names.len())
        else {
            return;
        };
        let written = match &op {
            Op::Write { data, .. } => data.len(),
            _ => 0,
        };
        let l = &mut self.lanes[share];
        if l.waiting.len() >= WAITING
            || (written > 0 && l.waiting_bytes > 0 && l.waiting_bytes + written > BYTES)
        {
            self.out.push(refused(&io, Status::INSUFFICIENT_RESOURCES));
            return;
        }
        l.waiting_bytes += written;
        let p = Pending {
            io,
            share: share as u8,
            what,
            bytes,
            data: Vec::new(),
        };
        l.waiting.push_back((p, op));
        self.admit(share, Instant::now());
    }

    /// Gives waiting requests of a folder to the app, in order, as far as the limits go.
    fn admit(&mut self, share: usize, now: Instant) {
        loop {
            let l = &mut self.lanes[share];
            let Some((p, _)) = l.waiting.front() else {
                return;
            };
            if l.active >= ACTIVE
                || (l.active > 0 && l.bytes + p.bytes > BYTES)
                || (p.bytes > 0 && self.unsent > UNSENT)
            {
                return;
            }
            let Some((p, op)) = l.waiting.pop_front() else {
                return;
            };
            if let Op::Write { data, .. } = &op {
                l.waiting_bytes -= data.len();
            }
            l.active += 1;
            l.bytes += p.bytes;
            l.moved.get_or_insert(now);
            let id = self.id();
            self.ask(&Request {
                id,
                share: p.share,
                op,
            });
            self.active.insert(id, p);
        }
    }

    fn reply(&mut self, r: Reply, now: Instant) {
        if let Some(share) = self.late.get(&r.id).copied() {
            if r.last() {
                self.late.remove(&r.id);
            }
            // The server was told that this open failed.
            if let Ok(Answer::Opened { file, .. }) = r.result {
                let id = self.id();
                self.ask(&Request {
                    id,
                    share,
                    op: Op::Close { file },
                });
            }
            return;
        }
        let Some(p) = self.active.get_mut(&r.id) else {
            return;
        };
        let share = usize::from(p.share);
        self.lanes[share].moved = Some(now);
        if let Ok(Answer::Data { bytes, more }) = &r.result
            && p.what == What::Read
        {
            if p.data.len() + bytes.len() <= p.bytes {
                p.data.extend_from_slice(bytes);
            }
            if *more {
                return;
            }
        }
        let Some(p) = self.active.remove(&r.id) else {
            return;
        };
        let l = &mut self.lanes[share];
        l.active -= 1;
        l.bytes -= p.bytes;
        if l.active == 0 {
            l.moved = None;
        }
        let name = self.names.get(share).cloned().unwrap_or_default();
        self.out.push(answer(p, r.result, &name));
        self.admit(share, now);
    }

    fn expire(&mut self, now: Instant) {
        for share in 0..MAX_SHARES {
            let l = &mut self.lanes[share];
            if l.moved.is_none_or(|t| now < t + TIMEOUT) {
                continue;
            }
            let waiting = std::mem::take(&mut l.waiting);
            *l = Lane::default();
            let ids: Vec<u32> = self
                .active
                .iter()
                .filter(|(_, p)| usize::from(p.share) == share)
                .map(|(id, _)| *id)
                .collect();
            for id in ids {
                let Some(p) = self.active.remove(&id) else {
                    continue;
                };
                if p.what == What::Create {
                    self.late.insert(id, p.share);
                }
                self.out.push(refused(&p.io, Status::IO_TIMEOUT));
            }
            for (p, _) in waiting {
                self.out.push(refused(&p.io, Status::IO_TIMEOUT));
            }
            // Behind the requests it is about: what the app hasn't begun must not happen after this answer.
            self.asks.push(wire::encode_give_up(share as u8));
        }
    }

    /// The server's request as the app understands it, or the answer that needs no app. `None`: no answer at all.
    fn request(&mut self, r: ServerDriveIoRequest) {
        use ServerDriveIoRequest as R;
        match r {
            R::ServerCreateDriveRequest(r) => {
                if self.late.len() >= LATE {
                    return self.out.push(refused(
                        &r.device_io_request,
                        Status::INSUFFICIENT_RESOURCES,
                    ));
                }
                if !wire::path_fits(&r.path) {
                    return self
                        .out
                        .push(refused(&r.device_io_request, Status::OBJECT_NAME_INVALID));
                }
                // The size to reserve, the attributes and the sharing the server wants have no meaning here.
                let op = Op::Open(Open {
                    path: r.path,
                    access: r.desired_access.bits(),
                    disposition: r.create_disposition.into(),
                    options: r.create_options.bits(),
                });
                self.submit(r.device_io_request, What::Create, op, 0);
            }
            R::DeviceCloseRequest(r) => {
                let file = r.device_io_request.file_id;
                self.submit(r.device_io_request, What::Plain, Op::Close { file }, 0);
            }
            R::DeviceReadRequest(r) => {
                if r.length > MAX_TRANSFER {
                    return self
                        .out
                        .push(refused(&r.device_io_request, Status::INVALID_PARAMETER));
                }
                let op = Op::Read {
                    file: r.device_io_request.file_id,
                    offset: r.offset,
                    len: r.length,
                };
                self.submit(r.device_io_request, What::Read, op, r.length as usize);
            }
            R::DeviceWriteRequest(r) => {
                let bytes = r.write_data.len();
                let op = Op::Write {
                    file: r.device_io_request.file_id,
                    offset: r.offset,
                    data: r.write_data,
                };
                self.submit(r.device_io_request, What::Write, op, bytes);
            }
            R::DeviceFlushBuffersRequest(r) => {
                let file = r.device_io_request.file_id;
                self.submit(r.device_io_request, What::Plain, Op::Flush { file }, 0);
            }
            R::ServerDriveQueryInformationRequest(r) => {
                let class = u32::from(r.file_info_class_lvl);
                if info(class, &Meta::default()).is_none() {
                    return self
                        .out
                        .push(refused(&r.device_io_request, Status::NOT_SUPPORTED));
                }
                let file = r.device_io_request.file_id;
                self.submit(r.device_io_request, What::Info(class), Op::Info { file }, 0);
            }
            R::ServerDriveQueryDirectoryRequest(r) => {
                let first = r.initial_query != 0;
                if first && !wire::path_fits(&r.path) {
                    return self
                        .out
                        .push(refused(&r.device_io_request, Status::OBJECT_NAME_INVALID));
                }
                let op = Op::List {
                    file: r.device_io_request.file_id,
                    pattern: first.then_some(r.path),
                };
                let what = What::List {
                    class: u32::from(r.file_info_class_lvl),
                    first,
                };
                self.submit(r.device_io_request, what, op, 0);
            }
            R::ServerDriveQueryVolumeInformationRequest(r) => {
                let class = u32::from(r.fs_info_class_lvl);
                if volume(class, 0, 0, false, "").is_none() {
                    return self
                        .out
                        .push(refused(&r.device_io_request, Status::NOT_SUPPORTED));
                }
                self.submit(r.device_io_request, What::Volume(class), Op::Volume, 0);
            }
            R::ServerDriveSetInformationRequest(r) => {
                let file = r.device_io_request.file_id;
                let length = u32::try_from(r.set_buffer.size()).unwrap_or(0);
                let op = match r.set_buffer {
                    // The attributes stay as they are: hiding a file is not the server's business.
                    FileInformationClass::Basic(b) => Op::SetTimes {
                        file,
                        created: b.creation_time,
                        accessed: b.last_access_time,
                        written: b.last_write_time,
                    },
                    FileInformationClass::EndOfFile(e) => Op::SetEnd {
                        file,
                        size: e.end_of_file,
                    },
                    FileInformationClass::Allocation(a) => Op::SetAllocation {
                        file,
                        size: a.allocation_size,
                    },
                    FileInformationClass::Disposition(d) => Op::SetDelete {
                        file,
                        on: d.delete_pending != 0,
                    },
                    FileInformationClass::Rename(n) if wire::path_fits(&n.file_name) => {
                        Op::Rename {
                            file,
                            path: n.file_name,
                            replace: n.replace_if_exists == Boolean::True,
                        }
                    }
                    _ => {
                        return self
                            .out
                            .push(refused(&r.device_io_request, Status::NOT_SUPPORTED));
                    }
                };
                self.submit(r.device_io_request, What::Set(length), op, 0);
            }
            R::ServerDriveLockControlRequest(r) => {
                if r.locks.len() > MAX_LOCKS {
                    return self
                        .out
                        .push(refused(&r.device_io_request, Status::INVALID_PARAMETER));
                }
                let op = Op::Lock {
                    file: r.device_io_request.file_id,
                    kind: match r.operation {
                        LockOperation::Shared => LockKind::Shared,
                        LockOperation::Exclusive => LockKind::Exclusive,
                        LockOperation::Unlock => LockKind::Unlock,
                        LockOperation::UnlockMultiple => LockKind::UnlockAll,
                    },
                    ranges: r.locks.iter().map(|l| (l.offset, l.length)).collect(),
                };
                self.submit(r.device_io_request, What::Plain, op, 0);
            }
            // Never answered, as FreeRDP does: there is nothing to tell, and a queue of them would wait for ever.
            R::ServerDriveNotifyChangeDirectoryRequest(_) => {}
            R::DeviceControlRequest(r) => self.control(&r),
            R::ServerDriveQuerySecurityRequest(r) => self
                .out
                .push(refused(&r.device_io_request, Status::NOT_SUPPORTED)),
            R::ServerDriveSetSecurityRequest(r) => self
                .out
                .push(refused(&r.device_io_request, Status::NOT_SUPPORTED)),
        }
    }

    fn control<T: ironrdp_rdpdr::pdu::efs::IoCtlCode>(&mut self, r: &DeviceControlRequest<T>) {
        self.out.push(refused(&r.header, Status::NOT_SUPPORTED));
    }
}

fn answer(p: Pending, result: Result<Answer, Status>, name: &str) -> SvcMessage {
    let io = p.io;
    let ok = |body: &[&[u8]]| completion(io.device_id, io.completion_id, Status::OK, body);
    let reply = || DeviceIoResponse::new(io.clone(), NtStatus::SUCCESS);
    let a = match result {
        Ok(a) => a,
        Err(s) => return refused(&io, s),
    };
    match (p.what, a) {
        (What::Create, Answer::Opened { file, how }) => {
            // MS-RDPEFS 2.2.1.5.1: 0 made new (or replaced), 1 opened, 3 emptied.
            let how = match how {
                How::Superseded | How::Created => 0u8,
                How::Opened => 1,
                How::Overwritten => 3,
            };
            ok(&[&file.to_le_bytes(), &[how]])
        }
        (What::Read, Answer::Data { .. }) => ok(&[&(p.data.len() as u32).to_le_bytes(), &p.data]),
        (What::Write, Answer::Written(n)) => ok(&[&n.to_le_bytes(), &[0]]),
        (What::Plain, Answer::Done) => ok(&[&[0; 5]]),
        (What::Set(length), Answer::Done) => ok(&[&length.to_le_bytes()]),
        (What::Info(class), Answer::Info(m)) => match info(class, &m) {
            Some(b) => SvcMessage::from(RdpdrPdu::ClientDriveQueryInformationResponse(
                ClientDriveQueryInformationResponse {
                    device_io_response: reply(),
                    buffer: Some(b),
                },
            )),
            None => refused(&io, Status::NOT_SUPPORTED),
        },
        (What::List { first, .. }, Answer::Entry(None)) => refused(
            &io,
            if first {
                Status::NO_SUCH_FILE
            } else {
                Status::NO_MORE_FILES
            },
        ),
        (What::List { class, .. }, Answer::Entry(Some(e))) => match entry(class, e.name, &e.meta) {
            Some(b) => SvcMessage::from(RdpdrPdu::ClientDriveQueryDirectoryResponse(
                ClientDriveQueryDirectoryResponse {
                    device_io_reply: reply(),
                    buffer: Some(b),
                },
            )),
            None => refused(&io, Status::NOT_SUPPORTED),
        },
        (
            What::Volume(class),
            Answer::Volume {
                total,
                free,
                read_only,
            },
        ) => match volume(class, total, free, read_only, name) {
            Some(b) => SvcMessage::from(RdpdrPdu::ClientDriveQueryVolumeInformationResponse(
                ClientDriveQueryVolumeInformationResponse::new(
                    io.clone(),
                    NtStatus::SUCCESS,
                    Some(b),
                ),
            )),
            None => refused(&io, Status::NOT_SUPPORTED),
        },
        _ => refused(&io, Status::UNSUCCESSFUL),
    }
}

fn signed(n: u64) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

fn flag(b: bool) -> Boolean {
    if b { Boolean::True } else { Boolean::False }
}

fn info(class: u32, m: &Meta) -> Option<FileInformationClass> {
    let attributes = FileAttributes::from_bits_retain(m.attributes);
    Some(match FileInformationClassLevel::from(class) {
        FileInformationClassLevel::FILE_BASIC_INFORMATION => {
            FileInformationClass::Basic(FileBasicInformation {
                creation_time: m.created,
                last_access_time: m.accessed,
                last_write_time: m.written,
                change_time: m.changed,
                file_attributes: attributes,
            })
        }
        FileInformationClassLevel::FILE_STANDARD_INFORMATION => {
            FileInformationClass::Standard(FileStandardInformation {
                allocation_size: signed(m.allocated),
                end_of_file: signed(m.size),
                number_of_links: m.links,
                delete_pending: flag(m.delete_pending),
                directory: flag(m.directory),
            })
        }
        FileInformationClassLevel::FILE_ATTRIBUTE_TAG_INFORMATION => {
            FileInformationClass::AttributeTag(FileAttributeTagInformation {
                file_attributes: attributes,
                reparse_tag: 0,
            })
        }
        _ => return None,
    })
}

fn entry(class: u32, name: String, m: &Meta) -> Option<FileInformationClass> {
    let a = FileAttributes::from_bits_retain(m.attributes);
    let (c, r, w, h, size) = (m.created, m.accessed, m.written, m.changed, signed(m.size));
    Some(match FileInformationClassLevel::from(class) {
        FileInformationClassLevel::FILE_BOTH_DIRECTORY_INFORMATION => {
            FileBothDirectoryInformation::new(c, r, w, h, size, a, name).into()
        }
        FileInformationClassLevel::FILE_FULL_DIRECTORY_INFORMATION => {
            FileFullDirectoryInformation::new(c, r, w, h, size, a, name).into()
        }
        FileInformationClassLevel::FILE_DIRECTORY_INFORMATION => {
            FileDirectoryInformation::new(c, r, w, h, size, a, name).into()
        }
        FileInformationClassLevel::FILE_NAMES_INFORMATION => FileNamesInformation::new(name).into(),
        _ => return None,
    })
}

fn volume(
    class: u32,
    total: u64,
    free: u64,
    read_only: bool,
    name: &str,
) -> Option<FileSystemInformationClass> {
    const SECTOR: u32 = 512;
    const SECTORS: u32 = 8;
    let units = |b: u64| signed(b / u64::from(SECTOR * SECTORS));
    Some(match FileSystemInformationClassLevel::from(class) {
        FileSystemInformationClassLevel::FILE_FS_VOLUME_INFORMATION => {
            FileSystemInformationClass::FileFsVolumeInformation(FileFsVolumeInformation {
                volume_creation_time: 0,
                volume_serial_number: 0,
                supports_objects: Boolean::False,
                volume_label: name.to_string(),
            })
        }
        FileSystemInformationClassLevel::FILE_FS_SIZE_INFORMATION => {
            FileSystemInformationClass::FileFsSizeInformation(FileFsSizeInformation {
                total_alloc_units: units(total),
                available_alloc_units: units(free),
                sectors_per_alloc_unit: SECTORS,
                bytes_per_sector: SECTOR,
            })
        }
        FileSystemInformationClassLevel::FILE_FS_FULL_SIZE_INFORMATION => {
            FileSystemInformationClass::FileFsFullSizeInformation(FileFsFullSizeInformation {
                total_alloc_units: units(total),
                caller_available_alloc_units: units(free),
                actual_available_alloc_units: units(free),
                sectors_per_alloc_unit: SECTORS,
                bytes_per_sector: SECTOR,
            })
        }
        FileSystemInformationClassLevel::FILE_FS_ATTRIBUTE_INFORMATION => {
            let mut a = FileSystemAttributes::FILE_CASE_PRESERVED_NAMES
                | FileSystemAttributes::FILE_UNICODE_ON_DISK;
            if read_only {
                a |= FileSystemAttributes::FILE_READ_ONLY_VOLUME;
            }
            FileSystemInformationClass::FileFsAttributeInformation(FileFsAttributeInformation {
                file_system_attributes: a,
                max_component_name_len: 255,
                file_system_name: "MyXterm".into(),
            })
        }
        FileSystemInformationClassLevel::FILE_FS_DEVICE_INFORMATION => {
            FileSystemInformationClass::FileFsDeviceInformation(FileFsDeviceInformation {
                // FILE_DEVICE_DISK
                device_type: 7,
                characteristics: if read_only {
                    Characteristics::FILE_READ_ONLY_DEVICE
                } else {
                    Characteristics::empty()
                },
            })
        }
        _ => return None,
    })
}

/// What `ironrdp-rdpdr` calls. Never an error: that would end the channel.
struct Bridge(Shared);

impl std::fmt::Debug for Bridge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Bridge")
    }
}

impl_as_any!(Bridge);

impl RdpdrBackend for Bridge {
    /// The server begins, or begins again.
    fn reset(&mut self) -> PduResult<()> {
        self.0.lock().start_over();
        Ok(())
    }

    fn remove_drive(&mut self, _: u32) -> PduResult<Vec<SvcMessage>> {
        Ok(Vec::new())
    }

    fn handle_server_device_announce_response(
        &mut self,
        r: ServerDeviceAnnounceResponse,
    ) -> PduResult<()> {
        let mut g = self.0.lock();
        if g.answered.insert(r.device_id) && r.result_code == NtStatus::SUCCESS {
            g.accepted += 1;
        }
        g.now = if g.accepted > 0 {
            FolderState::Shared
        } else if g.answered.len() >= g.names.len() {
            FolderState::Refused
        } else {
            g.now
        };
        Ok(())
    }

    /// No smart card is ever offered.
    fn handle_scard_call(
        &mut self,
        _: DeviceControlRequest<ScardIoCtlCode>,
        _: ScardCall,
    ) -> PduResult<Vec<SvcMessage>> {
        Ok(Vec::new())
    }

    fn handle_drive_io_request(&mut self, r: ServerDriveIoRequest) -> PduResult<Vec<SvcMessage>> {
        self.0.lock().request(r);
        Ok(Vec::new())
    }
}

/// A device list with the drives' names as Windows reads them: UTF-8. `ironrdp-rdpdr` writes UTF-16, as MS-RDPEFS 2.2.3.1
/// says, and Windows takes that for a name of one letter ("Reports" was the drive "R"; Windows 10 1809, BUG-247). Any other
/// message stays as it is.
fn readable_names(m: SvcMessage) -> SvcMessage {
    match m.encode_unframed_pdu() {
        Ok(b) if b.starts_with(DEVICE_LIST) => utf8_names(&b).map_or(m, SvcMessage::from),
        _ => m,
    }
}

fn utf8_names(list: &[u8]) -> Option<Vec<u8>> {
    let (head, mut rest) = list.split_at_checked(8)?;
    let mut out = head.to_vec();
    while !rest.is_empty() {
        // Type, number and the short DOS name; then the length and the name.
        let (device, more) = rest.split_at_checked(16)?;
        let (length, more) = more.split_first_chunk::<4>()?;
        let (name, more) = more.split_at_checked(u32::from_le_bytes(*length) as usize)?;
        let units = (name.as_chunks::<2>().0.iter()).map(|c| u16::from_le_bytes(*c));
        // Ends with a zero, as the crate's does.
        let name: String = char::decode_utf16(units)
            .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
            .collect();
        out.extend_from_slice(device);
        out.extend_from_slice(&(name.len() as u32).to_le_bytes());
        out.extend_from_slice(name.as_bytes());
        rest = more;
    }
    Some(out)
}

/// The channel. See the module.
pub struct Drives {
    /// `None`: ended after an error, or never anything to share.
    inner: Option<Rdpdr>,
    /// The sharing was stopped before this connection: the server is told "no devices" ([`crate::rdpdr`]), because it
    /// may wait for the list.
    no_devices: bool,
    shared: Shared,
}

/// What is known of a request before anything is decoded.
enum Look {
    /// To the crate.
    Pass,
    Ignore,
    Answer(SvcMessage),
}

/// Lengths a server may claim are checked here, before the crate copies what they name (R1 M5).
fn look(m: &[u8]) -> Look {
    if !m.starts_with(IO_REQUEST) || m.len() < IO_HEADER {
        return if m.len() > MAX_SMALL {
            Look::Ignore
        } else {
            Look::Pass
        };
    }
    let word = |at: usize| {
        m.get(at..at + 4)
            .and_then(|b| b.try_into().ok())
            .map(u32::from_le_bytes)
    };
    let (Some(device), Some(id), Some(major), Some(minor)) =
        (word(4), word(12), word(16), word(20))
    else {
        return Look::Ignore;
    };
    let no = |status, body: usize| Look::Answer(completion(device, id, status, &[&[0; 5][..body]]));
    let short = m.len() <= MAX_SMALL;
    match major {
        // Create: the path.
        0 => match word(IO_HEADER + 28) {
            Some(n) if n as usize > (MAX_PATH + 1) * 2 => no(Status::OBJECT_NAME_INVALID, 5),
            Some(_) if short => Look::Pass,
            _ => no(Status::INVALID_PARAMETER, 5),
        },
        // Write.
        4 => match word(IO_HEADER) {
            Some(n) if n <= MAX_TRANSFER && m.len() <= MAX_TRANSFER as usize + MAX_SMALL => {
                Look::Pass
            }
            _ => no(Status::INVALID_PARAMETER, 5),
        },
        // Query directory; "notify change" has minor 2.
        12 if minor == 2 => Look::Ignore,
        // (A continuation has no path, whatever its length says.)
        12 => match word(IO_HEADER + 5).filter(|_| m.get(IO_HEADER + 4) != Some(&0)) {
            Some(n) if n as usize > (MAX_PATH + 1) * 2 => no(Status::OBJECT_NAME_INVALID, 5),
            _ if short => Look::Pass,
            _ => no(Status::INVALID_PARAMETER, 5),
        },
        _ if short => Look::Pass,
        5 | 6 | 10 | 11 | 14 => no(Status::INVALID_PARAMETER, 4),
        _ => no(Status::INVALID_PARAMETER, 5),
    }
}

/// The answer to a file request when nothing is shared any more; `None`: it is none.
fn gone(m: &[u8]) -> Option<SvcMessage> {
    let (head, _) = m.split_first_chunk::<IO_HEADER>()?;
    if !head.starts_with(IO_REQUEST) {
        return None;
    }
    let word = |at: usize| u32::from_le_bytes([head[at], head[at + 1], head[at + 2], head[at + 3]]);
    // As `empty_body`, for a number that may be none of the known ones.
    let body = match word(16) {
        3 | 5 | 6 | 10 | 11 | 14 => 4,
        _ => 5,
    };
    let zeros = &[0; 5][..body];
    Some(completion(word(4), word(12), Status::CANCELLED, &[zeros]))
}

impl Drives {
    /// Withdraws the drives: the app closed its files already.
    pub fn stop(&mut self) {
        self.end(FolderState::Stopped);
    }

    fn end(&mut self, state: FolderState) {
        let mut messages = Vec::new();
        if let Some(mut r) = self.inner.take() {
            let n = self.shared.lock().names.len() as u32;
            for id in 1..=n {
                match myxterm_helper::contain(|| r.remove_drive(id)) {
                    Some(Ok(m)) => messages.extend(m),
                    Some(Err(_)) => {}
                    None => break,
                }
            }
        }
        let mut g = self.shared.lock();
        // Every open question first, then the removal.
        g.finish(state);
        g.out.extend(messages);
    }
}

impl std::fmt::Debug for Drives {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Drives({})",
            if self.inner.is_some() { "on" } else { "ended" }
        )
    }
}

impl_as_any!(Drives);

impl SvcProcessor for Drives {
    fn channel_name(&self) -> ChannelName {
        Rdpdr::NAME
    }

    /// Never an error and never an answer from here: what goes to the server waits in the one queue of [`Shared`], so
    /// that a small answer never lands inside a large one.
    fn process(&mut self, m: &[u8]) -> PduResult<Vec<SvcMessage>> {
        let Some(inner) = &mut self.inner else {
            // The server's requests cross the withdrawal on the line. Without an answer to each, the program that copies
            // hangs there, and with it all that touches `\\tsclient`, until the session ends (Windows 10 1809).
            if let Some(a) = gone(m) {
                self.shared.lock().out.push(a);
            } else if self.no_devices {
                let none = crate::rdpdr::answers(m);
                (self.shared.lock().out).extend(none.into_iter().map(SvcMessage::from));
            }
            return Ok(Vec::new());
        };
        match look(m) {
            Look::Ignore => {}
            Look::Answer(a) => self.shared.lock().out.push(a),
            Look::Pass => match myxterm_helper::contain(|| inner.process(m)) {
                Some(Ok(messages)) => {
                    (self.shared.lock().out).extend(messages.into_iter().map(readable_names))
                }
                // A file request this crate can't read: the server gets an error for it.
                Some(Err(_)) if m.starts_with(IO_REQUEST) && m.len() >= IO_HEADER => {
                    let word =
                        |at: usize| u32::from_le_bytes([m[at], m[at + 1], m[at + 2], m[at + 3]]);
                    let a = completion(word(4), word(12), Status::INVALID_PARAMETER, &[&[0; 5]]);
                    self.shared.lock().out.push(a);
                }
                _ => self.end(FolderState::Broken),
            },
        }
        Ok(Vec::new())
    }
}

impl SvcClientProcessor for Drives {}

/// Encoded packets on their way to the server: whole ones only, a little at a time.
#[derive(Default)]
pub struct Bulk {
    bytes: Vec<u8>,
    at: usize,
}

/// Bytes in one turn of the session loop (at least one packet).
pub const SLICE: usize = 4 << 10;

impl Bulk {
    pub fn push(&mut self, frames: &[u8]) {
        if self.at == self.bytes.len() {
            self.bytes.clear();
            self.at = 0;
            // Don't keep the largest read's memory for the rest of the session.
            self.bytes.shrink_to(64 << 10);
        } else if self.at >= 1 << 20 && self.at >= self.bytes.len() / 2 {
            // A long copy never empties it: drop what is sent.
            self.bytes.drain(..self.at);
            self.at = 0;
        }
        self.bytes.extend_from_slice(frames);
    }

    pub fn len(&self) -> usize {
        self.bytes.len() - self.at
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The next whole TPKT packets, about [`SLICE`] bytes.
    pub fn next(&mut self) -> &[u8] {
        let start = self.at;
        while let [3, _, hi, lo, ..] = self.bytes[self.at..] {
            let n = usize::from(u16::from_be_bytes([hi, lo]));
            let end = self.at + n;
            if n < 4 || end > self.bytes.len() || (self.at > start && end - start > SLICE) {
                break;
            }
            self.at = end;
        }
        if self.at == start {
            // Not a packet: can't happen with frames from the encoder. All of it, rather than none for ever.
            self.at = self.bytes.len();
        }
        &self.bytes[start..self.at]
    }
}

#[cfg(test)]
#[path = "folders_tests.rs"]
mod tests;
