//! MyXterm serial consoles (SER-001): port discovery, line settings, BREAK and vendor presets, on top of the
//! `serialport` crate (MPL-2.0, used unmodified; built without libudev so nothing extra is linked on Linux).
//!
//! [`open`] returns a [`Connection`]: a [`PortReader`] for the session's reader thread, a [`PortWriter`] for its
//! writer thread, and a [`Control`] that sends BREAK and closes the port.
//!
//! - **Idle cost.** On macOS/Linux the reader waits in `poll(2)` on the port and a wake-up socket with no timeout,
//!   so an idle serial tab makes no system calls at all, and closing the tab wakes it at once. On Windows the port is
//!   opened for overlapped I/O (`myxterm-comport`): the reader waits on its pending read and a close event with no
//!   timer, and the writer's requests run alongside it, so a keystroke never waits for a read (BUG-106, issue #217).
//! - **Unplug.** A device that disappears turns into a read error ("device disconnected"), never a panic or a hang.
//! - **Virtual machines** (SER-101): a path may also be a named pipe of this computer (Windows, `\\.\pipe\name`), a
//!   Unix socket or a pseudo-terminal: the serial port of a virtual machine. They have no speed, no control lines and
//!   no BREAK; reading, writing and closing are the same as for a port.
//! - **Discovery** is on demand ([`list_ports`]): no polling, no hot-plug thread. The UI refreshes when the editor
//!   opens and when the user asks.

#![forbid(unsafe_code)]

#[cfg(unix)]
mod bytes;

use std::io::{self, Read, Write};
#[cfg(unix)]
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

pub use serialport::{
    DataBits as SpDataBits, FlowControl as SpFlow, Parity as SpParity, StopBits as SpStop,
};

/// Baud rates offered as one-click chips. Any other rate can be typed.
pub const BAUD_PRESETS: [u32; 5] = [9600, 19200, 38400, 57600, 115200];
/// Accepted range for a custom rate. USB adapters go well past 115200 (FTDI: 3 Mbaud); the OS rejects what the
/// hardware can't do.
pub const BAUD_MIN: u32 = 50;
pub const BAUD_MAX: u32 = 4_000_000;
/// Default BREAK length. Cisco's password recovery asks for a BREAK "within 60 seconds" of power-up and terminal
/// programs send 250-500 ms; 250 ms works on Cisco, Juniper and Arista consoles.
pub const DEFAULT_BREAK: Duration = Duration::from_millis(250);
/// Longest BREAK accepted (anything longer is a mistake, not a signal).
pub const MAX_BREAK: Duration = Duration::from_secs(5);
/// Bound on one blocking write (a device holding XOFF or CTS low forever must not wedge the writer thread).
pub const WRITE_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Parity {
    #[default]
    None,
    Odd,
    Even,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FlowControl {
    #[default]
    None,
    /// Hardware (RTS/CTS).
    RtsCts,
    /// Software (XON/XOFF).
    XonXoff,
}

/// Line settings of a serial session. `Default` is the near-universal console setting, 9600 8N1, no flow control.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LineSettings {
    pub baud: u32,
    /// 5–8.
    pub data_bits: u8,
    pub parity: Parity,
    /// 1 or 2.
    pub stop_bits: u8,
    pub flow: FlowControl,
    /// Keep DTR and RTS off (SER-104). They are on by default, on every system.
    pub lines_off: bool,
}

impl Default for LineSettings {
    fn default() -> Self {
        LineSettings {
            baud: 9600,
            data_bits: 8,
            parity: Parity::None,
            stop_bits: 1,
            flow: FlowControl::None,
            lines_off: false,
        }
    }
}

impl LineSettings {
    /// "9600 8N1", plus the flow control when it isn't none: "115200 8N1 RTS/CTS".
    pub fn summary(&self) -> String {
        let p = match self.parity {
            Parity::None => 'N',
            Parity::Odd => 'O',
            Parity::Even => 'E',
        };
        let flow = match self.flow {
            FlowControl::None => "",
            FlowControl::RtsCts => " RTS/CTS",
            FlowControl::XonXoff => " XON/XOFF",
        };
        format!(
            "{} {}{p}{}{flow}",
            self.baud, self.data_bits, self.stop_bits
        )
    }

    /// Rejects settings no UART supports, naming the field.
    pub fn validate(&self) -> Result<(), String> {
        if !(BAUD_MIN..=BAUD_MAX).contains(&self.baud) {
            return Err(format!(
                "baud rate {} is outside {BAUD_MIN}–{BAUD_MAX}",
                self.baud
            ));
        }
        data_bits(self.data_bits)?;
        stop_bits(self.stop_bits)?;
        Ok(())
    }

    /// The settings for `myxterm-comport` (Windows), validated.
    #[cfg(windows)]
    fn comport(&self) -> Result<myxterm_comport::Config, String> {
        use myxterm_comport::{Flow, Parity as P};
        self.validate()?;
        Ok(myxterm_comport::Config {
            baud: self.baud,
            data_bits: self.data_bits,
            parity: match self.parity {
                Parity::None => P::None,
                Parity::Odd => P::Odd,
                Parity::Even => P::Even,
            },
            stop_bits: self.stop_bits,
            flow: match self.flow {
                FlowControl::None => Flow::None,
                FlowControl::RtsCts => Flow::RtsCts,
                FlowControl::XonXoff => Flow::XonXoff,
            },
            lines_off: self.lines_off,
            write_timeout: WRITE_TIMEOUT,
        })
    }

    #[cfg(unix)]
    fn builder(&self, path: &str) -> Result<serialport::SerialPortBuilder, String> {
        self.validate()?;
        Ok(serialport::new(path, self.baud)
            .data_bits(data_bits(self.data_bits)?)
            .parity(parity(self.parity))
            .stop_bits(stop_bits(self.stop_bits)?)
            .flow_control(flow(self.flow))
            .timeout(WRITE_TIMEOUT))
    }
}

/// Maps data bits to the `serialport` setting.
pub fn data_bits(n: u8) -> Result<SpDataBits, String> {
    Ok(match n {
        5 => SpDataBits::Five,
        6 => SpDataBits::Six,
        7 => SpDataBits::Seven,
        8 => SpDataBits::Eight,
        _ => return Err(format!("data bits must be 5, 6, 7 or 8 (got {n})")),
    })
}

/// Maps stop bits to the `serialport` setting.
pub fn stop_bits(n: u8) -> Result<SpStop, String> {
    Ok(match n {
        1 => SpStop::One,
        2 => SpStop::Two,
        _ => return Err(format!("stop bits must be 1 or 2 (got {n})")),
    })
}

pub fn parity(p: Parity) -> SpParity {
    match p {
        Parity::None => SpParity::None,
        Parity::Odd => SpParity::Odd,
        Parity::Even => SpParity::Even,
    }
}

pub fn flow(f: FlowControl) -> SpFlow {
    match f {
        FlowControl::None => SpFlow::None,
        FlowControl::RtsCts => SpFlow::Hardware,
        FlowControl::XonXoff => SpFlow::Software,
    }
}

/// A vendor console preset. Every preset cites the vendor document its values come from.
#[derive(Debug, Clone, Copy)]
pub struct Preset {
    pub name: &'static str,
    pub settings: LineSettings,
    pub source: Option<&'static str>,
}

const CONSOLE_9600: LineSettings = LineSettings {
    baud: 9600,
    data_bits: 8,
    parity: Parity::None,
    stop_bits: 1,
    flow: FlowControl::None,
    lines_off: false,
};

/// Console presets (SER-001 acceptance 3). Values checked against the cited pages on 2026-11-27.
pub const PRESETS: &[Preset] = &[
    Preset {
        name: "Cisco console",
        settings: CONSOLE_9600,
        source: Some(
            "https://www.cisco.com/c/en/us/support/docs/dial-access/asynchronous-connections/9321-terminal-settings.html",
        ),
    },
    Preset {
        name: "Juniper console",
        settings: CONSOLE_9600,
        source: Some(
            "https://www.juniper.net/documentation/us/en/hardware/srx340/topics/topic-map/srx340-configuring-junos.html",
        ),
    },
    Preset {
        name: "Arista console",
        settings: CONSOLE_9600,
        source: Some("https://www.arista.com/en/um-eos/eos-initial-switch-access"),
    },
    Preset {
        name: "FortiGate console",
        settings: CONSOLE_9600,
        source: Some(
            "https://docs.fortinet.com/document/fortigate-6000/hardware/fortigate-6000f-system-guide/80331/console-port",
        ),
    },
    Preset {
        name: "115200 8N1 (Linux, embedded)",
        settings: LineSettings {
            baud: 115_200,
            ..CONSOLE_9600
        },
        source: None,
    },
];

/// How a port is attached.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PortKind {
    Usb {
        vid: u16,
        pid: u16,
        manufacturer: Option<String>,
        product: Option<String>,
        serial_number: Option<String>,
    },
    Pci,
    Bluetooth,
    Unknown,
}

/// A discovered serial port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortInfo {
    /// What to open: `/dev/cu.usbserial-1410`, `/dev/ttyUSB0`, `COM3`.
    pub path: String,
    pub kind: PortKind,
}

impl PortInfo {
    /// A human name: "FT232R USB UART (0403:6001)", "Bluetooth", or the path's last component.
    pub fn friendly(&self) -> String {
        match &self.kind {
            PortKind::Usb {
                vid,
                pid,
                manufacturer,
                product,
                ..
            } => {
                let name = product
                    .as_deref()
                    .or(manufacturer.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("USB serial");
                let clean: String = name.chars().filter(|c| !c.is_control()).take(64).collect();
                format!("{clean} ({vid:04x}:{pid:04x})")
            }
            PortKind::Pci => "Built-in / PCI".into(),
            PortKind::Bluetooth => "Bluetooth".into(),
            PortKind::Unknown => "Serial port".into(),
        }
    }
}

/// On macOS each device appears twice: `tty.*` (dial-in: an open waits for carrier detect) and `cu.*` (call-out,
/// what a console needs). Only `cu.*` is offered, and a saved `tty.*` path is opened as its `cu.*` twin.
pub fn preferred_path(path: &str) -> String {
    if cfg!(target_os = "macos")
        && let Some(rest) = path.strip_prefix("/dev/tty.")
    {
        return format!("/dev/cu.{rest}");
    }
    path.to_string()
}

/// Whether `path` names the serial port of a virtual machine rather than a wire: a named pipe on Windows, elsewhere a
/// socket (anything outside `/dev`) or a pseudo-terminal. By the name alone, for what the program says about it.
pub fn is_virtual(path: &str) -> bool {
    let path = path.trim();
    #[cfg(windows)]
    {
        myxterm_comport::is_pipe(path)
    }
    #[cfg(not(windows))]
    {
        path.starts_with('/') && !path.starts_with("/dev/") || bytes::is_pty(path)
    }
}

fn keep(path: &str) -> bool {
    !(cfg!(target_os = "macos") && path.starts_with("/dev/tty."))
}

/// Lists serial ports now present, USB adapters first, then by path. Returns an error message instead of
/// panicking where the OS hides device information (sandboxes, containers).
pub fn list_ports() -> Result<Vec<PortInfo>, String> {
    // serialport's sysfs scan (Linux without libudev) panics if /sys/class/tty is missing (Flatpak/Snap/containers).
    let found = std::panic::catch_unwind(serialport::available_ports)
        .map_err(|_| "this system doesn't expose serial devices to MyXterm".to_string())?
        .map_err(|e| e.to_string())?;
    let mut ports: Vec<PortInfo> = found
        .into_iter()
        .filter(|p| keep(&p.port_name))
        .map(|p| PortInfo {
            path: p.port_name,
            kind: match p.port_type {
                serialport::SerialPortType::UsbPort(u) => PortKind::Usb {
                    vid: u.vid,
                    pid: u.pid,
                    manufacturer: u.manufacturer,
                    product: u.product,
                    serial_number: u.serial_number,
                },
                serialport::SerialPortType::PciPort => PortKind::Pci,
                serialport::SerialPortType::BluetoothPort => PortKind::Bluetooth,
                serialport::SerialPortType::Unknown => PortKind::Unknown,
            },
        })
        .collect();
    ports.sort_by(|a, b| {
        let usb = |p: &PortInfo| !matches!(p.kind, PortKind::Usb { .. });
        (usb(a), natural_key(&a.path)).cmp(&(usb(b), natural_key(&b.path)))
    });
    ports.dedup_by(|a, b| a.path == b.path);
    Ok(ports)
}

/// Sort key so COM10 comes after COM9.
fn natural_key(s: &str) -> (String, u64) {
    let digits: String = s
        .chars()
        .rev()
        .take_while(char::is_ascii_digit)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let prefix = s[..s.len() - digits.len()].to_ascii_lowercase();
    (prefix, digits.parse().unwrap_or(0))
}

/// Why a port couldn't be opened, in words a user can act on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenError {
    /// Another program (or another tab) holds the port.
    Busy(String),
    PermissionDenied(String),
    NotFound(String),
    /// No virtual machine (or other program) serves this pipe or socket.
    NobodyThere(String),
    /// A pipe or socket this user may not open.
    NotYours(String),
    InvalidSettings(String),
    Other(String),
}

impl std::fmt::Display for OpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OpenError::Busy(p) => write!(
                f,
                "{p} is in use by another program (screen, minicom, PuTTY or another MyXterm tab){}",
                if cfg!(windows) {
                    ", or is no longer present"
                } else {
                    ""
                }
            ),
            OpenError::PermissionDenied(p) => {
                write!(f, "permission denied opening {p}{}", permission_hint())
            }
            OpenError::NotFound(p) => write!(
                f,
                "{p} isn't present: it may have been unplugged or renumbered; refresh the port list"
            ),
            OpenError::NobodyThere(p) => write!(
                f,
                "nothing answers at {p}: is the virtual machine running, and does its serial port have this name?"
            ),
            OpenError::NotYours(p) => write!(
                f,
                "this user may not open {p}{}",
                if cfg!(windows) {
                    ". Hyper-V gives the pipes of its virtual machines to administrators only: start MyXterm as administrator"
                } else {
                    ": its owner and rights decide"
                }
            ),
            OpenError::InvalidSettings(e) => write!(f, "invalid line settings: {e}"),
            OpenError::Other(e) => f.write_str(e),
        }
    }
}

impl std::error::Error for OpenError {}

impl From<OpenError> for io::Error {
    fn from(e: OpenError) -> io::Error {
        let kind = match &e {
            OpenError::Busy(_) => io::ErrorKind::ResourceBusy,
            OpenError::PermissionDenied(_) | OpenError::NotYours(_) => {
                io::ErrorKind::PermissionDenied
            }
            OpenError::NotFound(_) | OpenError::NobodyThere(_) => io::ErrorKind::NotFound,
            OpenError::InvalidSettings(_) => io::ErrorKind::InvalidInput,
            OpenError::Other(_) => io::ErrorKind::Other,
        };
        io::Error::new(kind, e.to_string())
    }
}

/// Platform hint appended to a permission error.
pub fn permission_hint() -> &'static str {
    if cfg!(target_os = "linux") {
        ". Serial devices belong to the `dialout` group (`uucp` on Arch): run `sudo usermod -aG dialout $USER`, \
         then log out and back in. Flatpak/Snap builds also need device access granted."
    } else if cfg!(windows) {
        ". The port may be open in another program."
    } else {
        ""
    }
}

#[cfg(unix)]
fn map_open_error(path: &str, e: serialport::Error) -> OpenError {
    use serialport::ErrorKind as K;
    match e.kind() {
        K::NoDevice => OpenError::Busy(path.into()),
        K::InvalidInput => OpenError::InvalidSettings(e.to_string()),
        K::Io(io::ErrorKind::PermissionDenied) => OpenError::PermissionDenied(path.into()),
        K::Io(io::ErrorKind::NotFound) => OpenError::NotFound(path.into()),
        _ => OpenError::Other(format!("couldn't open {path}: {e}")),
    }
}

/// Windows open errors. A COM port is opened exclusively, so "access denied" (and a sharing violation) means another
/// program holds it; "file/path not found" means no such port.
#[cfg(windows)]
fn map_open_error(path: &str, e: io::Error) -> OpenError {
    const ERROR_FILE_NOT_FOUND: i32 = 2;
    const ERROR_PATH_NOT_FOUND: i32 = 3;
    const ERROR_ACCESS_DENIED: i32 = 5;
    const ERROR_SHARING_VIOLATION: i32 = 32;
    match (e.raw_os_error(), e.kind()) {
        (Some(ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND), _) => OpenError::NotFound(path.into()),
        (Some(ERROR_ACCESS_DENIED | ERROR_SHARING_VIOLATION), _) => OpenError::Busy(path.into()),
        (_, io::ErrorKind::InvalidInput) => OpenError::InvalidSettings(e.to_string()),
        _ => OpenError::Other(format!("couldn't open {path}: {e}")),
    }
}

#[cfg(windows)]
fn map_pipe_error(path: &str, e: io::Error) -> OpenError {
    const ERROR_FILE_NOT_FOUND: i32 = 2;
    const ERROR_ACCESS_DENIED: i32 = 5;
    const ERROR_PIPE_BUSY: i32 = 231;
    match e.raw_os_error() {
        Some(ERROR_FILE_NOT_FOUND) => OpenError::NobodyThere(path.into()),
        Some(ERROR_ACCESS_DENIED) => OpenError::NotYours(path.into()),
        Some(ERROR_PIPE_BUSY) => OpenError::Busy(path.into()),
        _ => OpenError::Other(format!("couldn't open {path}: {e}")),
    }
}

/// An open port split for a reader thread and a writer thread.
pub struct Connection {
    pub reader: PortReader,
    pub writer: PortWriter,
    pub control: Control,
    /// The path actually opened (a macOS `tty.*` becomes `cu.*`).
    pub path: String,
}

/// Opens `path` exclusively with `settings`. Blocks only briefly, but call it off the UI thread anyway.
pub fn open(path: &str, settings: &LineSettings) -> Result<Connection, OpenError> {
    let path = preferred_path(path.trim());
    if path.is_empty() {
        return Err(OpenError::InvalidSettings("no port selected".into()));
    }
    // Settings first, so a bad baud rate is reported as such whatever the name.
    settings.validate().map_err(OpenError::InvalidSettings)?;
    check_port_name(&path).map_err(OpenError::Other)?;
    open_native(path, settings)
}

/// Checks a port name from the editor or a session file. On Windows only device names are accepted (`COM3`,
/// `\\.\COM12`, com0com's `CNCA0`) and named pipes of this computer (`\\.\pipe\vm1`): a session file must not make Windows open a network share (which would offer the
/// user's credentials to that host), a file, or another namespace. Elsewhere any path is a device path and the OS
/// decides; the editor already refuses empty names and control characters.
pub fn check_port_name(path: &str) -> Result<(), String> {
    #[cfg(windows)]
    {
        if myxterm_comport::is_pipe(path) {
            return myxterm_comport::pipe_path(path).map(|_| ());
        }
        myxterm_comport::device_path(path).map(|_| ())
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        Ok(())
    }
}

#[cfg(unix)]
fn open_native(path: String, settings: &LineSettings) -> Result<Connection, OpenError> {
    if let Some(end) = bytes::open(&path)? {
        return connection(
            Io::Bytes(end.reader),
            WriteIo::Bytes(end.writer),
            None,
            path.clone(),
        )
        .map_err(|e| OpenError::Other(format!("couldn't open {path}: {e}")));
    }
    let builder = settings
        .builder(&path)
        .map_err(OpenError::InvalidSettings)?;
    let mut port = builder
        .open_native()
        .map_err(|e| map_open_error(&path, e))?;
    if settings.lines_off {
        use serialport::SerialPort;
        // Opening raised both; a port without modem lines (a pseudo-terminal) refuses, and has nothing to lower.
        let _ = port.write_data_terminal_ready(false);
        if settings.flow != FlowControl::RtsCts {
            let _ = port.write_request_to_send(false);
        }
    }
    let mut open = attach(port, path.clone())
        .map_err(|e| OpenError::Other(format!("couldn't open {path}: {e}")))?;
    open.control.own = Own::new(settings);
    Ok(open)
}

#[cfg(windows)]
fn open_native(path: String, settings: &LineSettings) -> Result<Connection, OpenError> {
    let opened = if myxterm_comport::is_pipe(&path) {
        myxterm_comport::open_pipe(&path, WRITE_TIMEOUT).map_err(|e| map_pipe_error(&path, e))
    } else {
        let config = settings.comport().map_err(OpenError::InvalidSettings)?;
        myxterm_comport::open(&path, &config).map_err(|e| map_open_error(&path, e))
    };
    let (reader, writer, control) = opened?;
    Ok(Connection {
        reader: PortReader { port: reader },
        writer: PortWriter { port: writer },
        control: Control {
            own: Own::new(settings),
            port: control,
        },
        path,
    })
}

/// Wraps an already open, configured port (`open` uses it; tests attach a pseudo-terminal, whose line settings
/// macOS can't set).
#[cfg(unix)]
pub fn attach(port: Native, path: String) -> io::Result<Connection> {
    let writer = serialport::SerialPort::try_clone(&port).map_err(io::Error::other)?;
    let ctl = serialport::SerialPort::try_clone(&port).map_err(io::Error::other)?;
    connection(Io::Port(port), WriteIo::Port(writer), Some(ctl), path)
}

#[cfg(unix)]
fn connection(
    reader: Io,
    writer: WriteIo,
    ctl: Option<Box<dyn serialport::SerialPort>>,
    path: String,
) -> io::Result<Connection> {
    let closed = Arc::new(AtomicBool::new(false));
    let waker = Waker::new()?;
    let reader = PortReader::new(reader, closed.clone(), &waker)?;
    Ok(Connection {
        reader,
        writer: PortWriter { port: writer },
        control: Control {
            own: Own::new(&LineSettings::default()),
            port: ctl.map(std::sync::Mutex::new),
            closed,
            waker,
        },
        path,
    })
}

/// The platform's native port type (Unix; Windows ports are opened by `myxterm-comport`).
#[cfg(unix)]
pub type Native = serialport::TTYPort;

/// What is read from: a serial port, or the other end of a virtual one.
#[cfg(unix)]
enum Io {
    Port(Native),
    Bytes(std::fs::File),
}

#[cfg(unix)]
enum WriteIo {
    Port(Box<dyn serialport::SerialPort>),
    Bytes(bytes::Writer),
}

#[cfg(unix)]
impl Io {
    fn fd(&self) -> std::os::unix::io::RawFd {
        use std::os::unix::io::AsRawFd;
        match self {
            Io::Port(p) => p.as_raw_fd(),
            Io::Bytes(f) => f.as_raw_fd(),
        }
    }
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Io::Port(p) => p.read(buf),
            Io::Bytes(f) => f.read(buf),
        }
    }
}

#[cfg(unix)]
struct Waker {
    tx: std::os::unix::net::UnixStream,
    rx: std::os::unix::net::UnixStream,
}

#[cfg(unix)]
impl Waker {
    fn new() -> io::Result<Waker> {
        let (tx, rx) = std::os::unix::net::UnixStream::pair()?;
        tx.set_nonblocking(true)?;
        Ok(Waker { tx, rx })
    }
    fn wake(&self) {
        let _ = (&self.tx).write(&[1]);
    }
}

/// Reads from the port. A missing device is an error ("device disconnected"), never `Ok(0)` forever.
pub struct PortReader {
    #[cfg(unix)]
    port: Io,
    #[cfg(unix)]
    closed: Arc<AtomicBool>,
    #[cfg(unix)]
    wake: std::os::unix::net::UnixStream,
    #[cfg(windows)]
    port: myxterm_comport::Reader,
}

fn disconnected(e: Option<io::Error>) -> io::Error {
    match e {
        Some(e) => io::Error::new(
            io::ErrorKind::BrokenPipe,
            format!("device disconnected ({e})"),
        ),
        None => io::Error::new(io::ErrorKind::BrokenPipe, "device disconnected"),
    }
}

impl PortReader {
    #[cfg(unix)]
    fn new(port: Io, closed: Arc<AtomicBool>, waker: &Waker) -> io::Result<PortReader> {
        Ok(PortReader {
            port,
            closed,
            wake: waker.rx.try_clone()?,
        })
    }
}

impl Read for PortReader {
    #[cfg(unix)]
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        use nix::poll::{PollFd, PollFlags, poll};
        use std::os::unix::io::AsRawFd;
        loop {
            if self.closed.load(Ordering::Acquire) {
                return Ok(0);
            }
            // Wait for data, hang-up or a close request, with no timeout: an idle port costs nothing.
            let port_fd = self.port.fd();
            let mut fds = [
                PollFd::new(port_fd, PollFlags::POLLIN),
                PollFd::new(self.wake.as_raw_fd(), PollFlags::POLLIN),
            ];
            match poll(&mut fds, -1) {
                Ok(_) => {}
                Err(nix::errno::Errno::EINTR) => continue,
                Err(e) => return Err(io::Error::other(e)),
            }
            if self.closed.load(Ordering::Acquire) {
                return Ok(0);
            }
            let ev = fds[0].revents().unwrap_or(PollFlags::empty());
            if ev.intersects(PollFlags::POLLNVAL) {
                return Err(disconnected(None));
            }
            if ev.intersects(PollFlags::POLLIN | PollFlags::POLLHUP | PollFlags::POLLERR) {
                return match self.port.read(buf) {
                    // Readable but nothing to read: the device went away.
                    Ok(0) => Err(disconnected(None)),
                    Ok(n) => Ok(n),
                    Err(e)
                        if matches!(
                            e.kind(),
                            io::ErrorKind::TimedOut
                                | io::ErrorKind::WouldBlock
                                | io::ErrorKind::Interrupted
                        ) && !ev.intersects(PollFlags::POLLHUP | PollFlags::POLLERR) =>
                    {
                        continue;
                    }
                    Err(e) => Err(disconnected(Some(e))),
                };
            }
        }
    }

    /// Blocks in an overlapped read with no timer; `Ok(0)` only after [`Control::close`].
    #[cfg(windows)]
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.port.read(buf).map_err(|e| disconnected(Some(e)))
    }
}

/// Writes to the port. A write that can't complete within [`WRITE_TIMEOUT`] (flow control held) fails.
pub struct PortWriter {
    #[cfg(unix)]
    port: WriteIo,
    #[cfg(windows)]
    port: myxterm_comport::Writer,
}

impl Write for PortWriter {
    #[cfg(unix)]
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match &mut self.port {
            WriteIo::Port(p) => p.write(buf),
            WriteIo::Bytes(w) => w.write(buf),
        }
    }
    #[cfg(windows)]
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.port.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        // `tcdrain` would wait for the UART to empty at 9600 baud; the OS buffer is enough.
        Ok(())
    }
}

/// The control lines of a port (SER-102).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Lines {
    /// What was set last.
    pub dtr: bool,
    /// The same; `None` while RTS/CTS flow control drives it.
    pub rts: Option<bool>,
    /// What the device sets.
    pub cts: bool,
    pub dsr: bool,
    pub dcd: bool,
    pub ri: bool,
}

/// What this side set: no system says it in a common way.
struct Own {
    dtr: AtomicBool,
    rts: Option<AtomicBool>,
}

impl Own {
    fn new(s: &LineSettings) -> Own {
        Own {
            dtr: AtomicBool::new(!s.lines_off),
            rts: (s.flow != FlowControl::RtsCts).then(|| AtomicBool::new(!s.lines_off)),
        }
    }
}

/// BREAK, the control lines and close. Safe to share between threads.
pub struct Control {
    own: Own,
    #[cfg(unix)]
    port: Option<std::sync::Mutex<Box<dyn serialport::SerialPort>>>,
    #[cfg(unix)]
    closed: Arc<AtomicBool>,
    #[cfg(unix)]
    waker: Waker,
    #[cfg(windows)]
    port: myxterm_comport::Control,
}

impl Control {
    /// The port, for what only a real one has.
    #[cfg(unix)]
    fn wire(&self) -> io::Result<std::sync::MutexGuard<'_, Box<dyn serialport::SerialPort>>> {
        match &self.port {
            Some(p) => Ok(p.lock().unwrap_or_else(|e| e.into_inner())),
            None => Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "a virtual serial port has no BREAK and no control lines",
            )),
        }
    }

    /// Holds the line in BREAK for `duration` (clamped to [`MAX_BREAK`]). Blocks for that long: call it from the
    /// session's writer thread, not the UI thread.
    #[cfg(unix)]
    pub fn send_break(&self, duration: Duration) -> io::Result<()> {
        let port = self.wire()?;
        port.set_break().map_err(io::Error::other)?;
        std::thread::sleep(duration.min(MAX_BREAK));
        port.clear_break().map_err(io::Error::other)
    }

    /// Holds the line in BREAK for `duration` (clamped to [`MAX_BREAK`]). Blocks for that long: call it from the
    /// session's writer thread, not the UI thread.
    #[cfg(windows)]
    pub fn send_break(&self, duration: Duration) -> io::Result<()> {
        self.port.set_break(true)?;
        std::thread::sleep(duration.min(MAX_BREAK));
        self.port.set_break(false)
    }

    /// The lines now. Asks the driver; an adapter without them may say no or report them off.
    pub fn lines(&self) -> io::Result<Lines> {
        let (cts, dsr, dcd, ri) = self.device_lines()?;
        Ok(Lines {
            dtr: self.own.dtr.load(Ordering::Acquire),
            rts: self.own.rts.as_ref().map(|r| r.load(Ordering::Acquire)),
            cts,
            dsr,
            dcd,
            ri,
        })
    }

    #[cfg(unix)]
    fn device_lines(&self) -> io::Result<(bool, bool, bool, bool)> {
        let mut port = self.wire()?;
        Ok((
            port.read_clear_to_send().map_err(io::Error::other)?,
            port.read_data_set_ready().map_err(io::Error::other)?,
            port.read_carrier_detect().map_err(io::Error::other)?,
            port.read_ring_indicator().map_err(io::Error::other)?,
        ))
    }

    #[cfg(windows)]
    fn device_lines(&self) -> io::Result<(bool, bool, bool, bool)> {
        self.port.device_lines()
    }

    /// Switches DTR.
    pub fn set_dtr(&self, on: bool) -> io::Result<()> {
        #[cfg(unix)]
        self.wire()?
            .write_data_terminal_ready(on)
            .map_err(io::Error::other)?;
        #[cfg(windows)]
        self.port.set_dtr(on)?;
        self.own.dtr.store(on, Ordering::Release);
        Ok(())
    }

    /// Switches RTS. Refused while the flow control drives it.
    pub fn set_rts(&self, on: bool) -> io::Result<()> {
        let Some(own) = &self.own.rts else {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "RTS/CTS flow control drives RTS",
            ));
        };
        #[cfg(unix)]
        self.wire()?
            .write_request_to_send(on)
            .map_err(io::Error::other)?;
        #[cfg(windows)]
        self.port.set_rts(on)?;
        own.store(on, Ordering::Release);
        Ok(())
    }

    /// Ends the session: the reader returns end-of-stream at once. Never blocks.
    pub fn close(&self) {
        #[cfg(unix)]
        {
            self.closed.store(true, Ordering::Release);
            self.waker.wake();
        }
        #[cfg(windows)]
        self.port.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_9600_8n1_without_flow_control() {
        let s = LineSettings::default();
        assert_eq!(s.summary(), "9600 8N1");
        assert!(s.validate().is_ok());
    }

    #[test]
    fn summary_names_parity_stop_bits_and_flow() {
        let s = LineSettings {
            baud: 115_200,
            data_bits: 7,
            parity: Parity::Even,
            stop_bits: 2,
            flow: FlowControl::RtsCts,
            lines_off: false,
        };
        assert_eq!(s.summary(), "115200 7E2 RTS/CTS");
        let s = LineSettings {
            parity: Parity::Odd,
            flow: FlowControl::XonXoff,
            lines_off: false,
            ..LineSettings::default()
        };
        assert_eq!(s.summary(), "9600 8O1 XON/XOFF");
    }

    #[test]
    fn line_settings_map_to_serialport() {
        assert_eq!(data_bits(5), Ok(SpDataBits::Five));
        assert_eq!(data_bits(6), Ok(SpDataBits::Six));
        assert_eq!(data_bits(7), Ok(SpDataBits::Seven));
        assert_eq!(data_bits(8), Ok(SpDataBits::Eight));
        assert!(data_bits(9).is_err() && data_bits(0).is_err());
        assert_eq!(stop_bits(1), Ok(SpStop::One));
        assert_eq!(stop_bits(2), Ok(SpStop::Two));
        assert!(stop_bits(3).is_err());
        assert_eq!(parity(Parity::None), SpParity::None);
        assert_eq!(parity(Parity::Odd), SpParity::Odd);
        assert_eq!(parity(Parity::Even), SpParity::Even);
        assert_eq!(flow(FlowControl::None), SpFlow::None);
        assert_eq!(flow(FlowControl::RtsCts), SpFlow::Hardware);
        assert_eq!(flow(FlowControl::XonXoff), SpFlow::Software);
    }

    #[test]
    fn invalid_settings_are_rejected_by_name() {
        let bad = |s: LineSettings| s.validate().expect_err("invalid");
        assert!(
            bad(LineSettings {
                baud: 0,
                ..LineSettings::default()
            })
            .contains("baud")
        );
        assert!(
            bad(LineSettings {
                baud: 10_000_000,
                ..LineSettings::default()
            })
            .contains("baud")
        );
        assert!(
            bad(LineSettings {
                data_bits: 9,
                ..LineSettings::default()
            })
            .contains("data bits")
        );
        assert!(
            bad(LineSettings {
                stop_bits: 0,
                ..LineSettings::default()
            })
            .contains("stop bits")
        );
        assert!(matches!(
            open(
                "/dev/null",
                &LineSettings {
                    baud: 1,
                    ..LineSettings::default()
                }
            )
            .err(),
            Some(OpenError::InvalidSettings(_))
        ));
        assert!(matches!(
            open("  ", &LineSettings::default()).err(),
            Some(OpenError::InvalidSettings(_))
        ));
    }

    #[test]
    fn presets_cite_sources_and_are_valid() {
        assert!(PRESETS.len() >= 4);
        for p in PRESETS {
            assert!(p.settings.validate().is_ok(), "{}", p.name);
            if let Some(url) = p.source {
                assert!(url.starts_with("https://"), "{}", p.name);
            }
        }
        for vendor in ["Cisco", "Juniper", "Arista", "FortiGate"] {
            let p = PRESETS
                .iter()
                .find(|p| p.name.starts_with(vendor))
                .expect(vendor);
            assert_eq!(p.settings.summary(), "9600 8N1", "{vendor}");
            assert!(p.source.is_some(), "{vendor} cites its docs");
        }
    }

    #[test]
    fn macos_tty_paths_become_cu() {
        let p = preferred_path("/dev/tty.usbserial-1410");
        if cfg!(target_os = "macos") {
            assert_eq!(p, "/dev/cu.usbserial-1410");
            assert!(!keep("/dev/tty.Bluetooth-Incoming-Port"));
        } else {
            assert_eq!(p, "/dev/tty.usbserial-1410");
        }
        assert_eq!(preferred_path("COM3"), "COM3");
        assert_eq!(preferred_path("/dev/ttyUSB0"), "/dev/ttyUSB0");
        assert!(keep("/dev/cu.usbserial-1410"));
    }

    #[test]
    fn friendly_names() {
        let usb = PortInfo {
            path: "/dev/cu.usbserial-A1".into(),
            kind: PortKind::Usb {
                vid: 0x0403,
                pid: 0x6001,
                manufacturer: Some("FTDI".into()),
                product: Some("FT232R USB UART\x1b[2J".into()),
                serial_number: None,
            },
        };
        assert_eq!(usb.friendly(), "FT232R USB UART[2J (0403:6001)");
        let bare = PortInfo {
            path: "COM1".into(),
            kind: PortKind::Usb {
                vid: 0x067b,
                pid: 0x2303,
                manufacturer: None,
                product: None,
                serial_number: None,
            },
        };
        assert_eq!(bare.friendly(), "USB serial (067b:2303)");
    }

    #[test]
    fn natural_sort_puts_com10_after_com9() {
        let mut v = ["COM10", "COM9", "COM1"];
        v.sort_by_key(|s| natural_key(s));
        assert_eq!(v, ["COM1", "COM9", "COM10"]);
    }

    #[test]
    fn open_errors_are_actionable() {
        let e = open("/dev/cu.myxterm-no-such-port", &LineSettings::default())
            .err()
            .expect("no such port");
        // On Windows that path isn't a device name at all; a COM port that doesn't exist is checked below.
        if !cfg!(windows) {
            assert!(matches!(e, OpenError::NotFound(_)), "{e:?}");
            assert!(e.to_string().contains("refresh the port list"));
        }
        assert!(check_port_name("COM3").is_ok());
        if cfg!(windows) {
            // A UNC path in a session file is refused before Windows would connect to the host.
            assert!(check_port_name(r"\\host\share\x").is_err());
            let e = open(r"\\host\share\x", &LineSettings::default())
                .err()
                .expect("refused");
            assert!(matches!(e, OpenError::Other(_)), "{e:?}");
            assert!(e.to_string().contains("COM3"), "{e}");
            // COM ports are numbered from 1 and no runner has 254 of them.
            let e = open("COM254", &LineSettings::default())
                .err()
                .expect("no such port");
            assert!(matches!(e, OpenError::NotFound(_)), "{e:?}");
        }
        let io: io::Error = OpenError::Busy("COM3".into()).into();
        assert_eq!(io.kind(), io::ErrorKind::ResourceBusy);
        assert!(io.to_string().contains("in use by another program"));
        let perm = OpenError::PermissionDenied("/dev/ttyUSB0".into()).to_string();
        if cfg!(target_os = "linux") {
            assert!(perm.contains("dialout"));
        }
    }

    /// Discovery never panics; on a machine without adapters it may be empty.
    #[test]
    fn listing_ports_works_without_hardware() {
        let ports = list_ports().expect("list");
        for p in &ports {
            assert!(keep(&p.path), "{}", p.path);
            assert!(!p.friendly().is_empty());
        }
    }
}
