//! The user's own icons for sessions and folders (SESS-127). A picture file is read once, when the user adds it:
//! MyXterm keeps a small copy (at most 64 x 64, PNG) in the `icons` folder of its data folder, and only that copy is
//! ever drawn. The original may be moved or deleted, and a portable copy takes its icons along.
//!
//! A copy is named `own-<number> <name>.png`. The number is made from the pixels ([`OwnIcon`]), so adding the same
//! picture again gives the same icon.

use crate::list_picker::{ListPicker, PickItem};
use gpui::{App, AppContext, Entity, RenderImage, SharedString, SvgRenderer, Task};
use image::{ImageFormat, RgbaImage};
use myxterm_l10n::tr;
use myxterm_sessions::icon::OwnIcon;
use myxterm_sync::pictures::{Kept, Picture};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};

/// The copy's largest side: 16 logical pixels at 400 %.
const SIDE: u32 = 64;
/// The largest file read when an icon is added, and the largest side of the picture in it.
const MAX_FILE: u64 = 16 * 1024 * 1024;
const MAX_SIDE: u32 = 8192;
/// The largest SVG file: drawing one takes time and memory by what it says, not by its size on the screen.
const MAX_SVG: usize = 1024 * 1024;
/// The stack of the thread that reads a picture. The SVG reader calls itself for every nested element, up to 1024 deep:
/// more than the threads of the background pool have. Only what is used of it takes memory.
const READER_STACK: usize = 64 * 1024 * 1024;
/// How many copies are listed, and how large one can be (a 64 x 64 PNG is far smaller).
const MAX_ICONS: usize = 1000;
const MAX_COPY: u64 = 64 * 1024;
/// The longest name, in characters.
const MAX_NAME: usize = 40;

/// The id of the list's row that adds a picture; no icon can have it.
pub const ADD_ID: &str = "+own";

struct Own {
    name: SharedString,
    /// From another computer of the user, or from a backup file.
    received: bool,
    picture: RgbaImage,
    /// The picture as it is drawn, by its size in device pixels.
    drawn: HashMap<u32, Arc<RenderImage>>,
}

impl Own {
    fn new(name: String, picture: RgbaImage) -> Own {
        Own {
            name: name.into(),
            received: false,
            picture,
            drawn: HashMap::new(),
        }
    }
}

/// The copies that were read so far. Frames look here only: no file is opened for them.
#[derive(Default)]
struct Library(BTreeMap<OwnIcon, Own>);

fn library() -> MutexGuard<'static, Library> {
    static LIBRARY: LazyLock<Mutex<Library>> = LazyLock::new(Mutex::default);
    LIBRARY.lock().unwrap_or_else(|p| p.into_inner())
}

/// The folder of the copies (it may not exist). The demo never shows or changes the user's own.
fn folder() -> Option<PathBuf> {
    if std::env::var_os("MYXTERM_DEMO").is_some() {
        return Some(
            std::env::temp_dir().join(format!("myxterm-demo-icons-{}", std::process::id())),
        );
    }
    myxterm_sessions::data_dir().map(|d| d.join("icons"))
}

/// Reads the folder in the background, after the start and when a list of icons opens (another MyXterm may have changed
/// it), and draws again if that changed something. Whether it did.
pub fn load(cx: &App) -> Task<bool> {
    let read = cx.background_spawn(async {
        let Some(dir) = folder() else { return false };
        tidy(&dir);
        read(&dir)
    });
    cx.spawn(async move |cx| {
        let changed = read.await;
        if changed {
            cx.update(|cx| cx.refresh_windows());
        }
        changed
    })
}

/// Takes in the copies in `dir` that aren't known yet and forgets those that are gone. Blocking, but the library is
/// locked for the exchange only. Whether something changed.
fn read(dir: &Path) -> bool {
    let known: HashSet<OwnIcon> = library().0.keys().copied().collect();
    let received = received(dir);
    let (mut there, mut new) = (HashSet::new(), Vec::new());
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let Some((icon, name)) = e.file_name().to_str().and_then(parse_file_name) else {
            continue;
        };
        if there.len() >= MAX_ICONS {
            break;
        }
        if known.contains(&icon) {
            there.insert(icon);
        } else if let Some(picture) = read_copy(&e.path()) {
            there.insert(icon);
            let mut own = Own::new(name, picture);
            own.received = received.contains_key(&icon.id());
            new.push((icon, own));
        }
    }
    let mut library = library();
    let before = library.0.len();
    // One that was added meanwhile isn't gone.
    library
        .0
        .retain(|i, _| there.contains(i) || !known.contains(i));
    let changed = library.0.len() != before || !new.is_empty();
    library.0.extend(new);
    changed
}

/// `own-0123456789abcdef Proxmox.png` → the icon and "Proxmox".
fn parse_file_name(file: &str) -> Option<(OwnIcon, String)> {
    let stem = file.strip_suffix(".png")?;
    let (id, name) = stem.split_once(' ').unwrap_or((stem, ""));
    Some((OwnIcon::parse(id)?, clean_name(name)))
}

/// A name that is safe in a file name on every system.
fn clean_name(name: &str) -> String {
    let bad = |c: char| c.is_control() || "<>:\"/\\|?*".contains(c);
    let name = name.replace(bad, " ");
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    let short: String = name.chars().take(MAX_NAME).collect();
    short.trim_end().to_string()
}

fn read_copy(file: &Path) -> Option<RgbaImage> {
    // symlink_metadata: a link is left out, never followed.
    let m = std::fs::symlink_metadata(file).ok()?;
    if !m.is_file() || m.len() > MAX_COPY {
        return None;
    }
    let bytes = std::fs::read(file).ok()?;
    let picture = decode(&bytes, ImageFormat::Png, SIDE)?;
    Some(picture)
}

fn decode(bytes: &[u8], format: ImageFormat, max_side: u32) -> Option<RgbaImage> {
    use image::ImageDecoder;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(max_side);
    limits.max_image_height = Some(max_side);
    if max_side <= SIDE {
        // Can come from another computer: text and colour profiles in it get no room.
        limits.max_alloc = Some(1 << 20);
    }
    let mut reader = image::ImageReader::with_format(Cursor::new(bytes), format);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().ok()?;
    let turned = decoder.orientation().ok();
    let mut picture = image::DynamicImage::from_decoder(decoder).ok()?;
    if let Some(turned) = turned {
        picture.apply_orientation(turned);
    }
    Some(picture.into_rgba8())
}

/// [`picture`] on a thread of its own: a file that needs too much stack for the background pool, or that a decoder panics
/// on, is a damaged file and not the end of the program.
fn picture_apart(bytes: &[u8], svg: &SvgRenderer) -> Result<RgbaImage, String> {
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .name("icon-reader".into())
            .stack_size(READER_STACK)
            .spawn_scoped(scope, || picture(bytes, svg))
            .map_err(|e| e.to_string())?
            .join()
            .unwrap_or_else(|_| Err(tr!("the file is damaged")))
            .map_err(str::to_string)
    })
}

/// The picture in `bytes`, whatever the file is called, or why it can't be an icon.
fn picture(bytes: &[u8], svg: &SvgRenderer) -> Result<RgbaImage, &'static str> {
    let damaged = || tr!("the file is damaged");
    let picture = match image::guess_format(bytes) {
        Ok(f @ (ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::Ico | ImageFormat::Bmp)) => {
            let reader = image::ImageReader::with_format(Cursor::new(bytes), f);
            let (w, h) = reader.into_dimensions().unwrap_or_default();
            if w.max(h) > MAX_SIDE {
                return Err(tr!("it is more than 8192 pixels wide or high"));
            }
            let odd_ico = || (f == ImageFormat::Ico).then(|| ico_pngs(bytes)).flatten();
            decode(bytes, f, MAX_SIDE)
                .or_else(odd_ico)
                .ok_or_else(damaged)?
        }
        _ if !std::str::from_utf8(bytes).is_ok_and(|t| t.contains("<svg")) => {
            return Err(tr!("it has to be a PNG, JPG, ICO, BMP or SVG file"));
        }
        _ if bytes.len() > MAX_SVG => {
            return Err(tr!("an SVG file can have 1 MB at most"));
        }
        _ if !stands_alone(bytes) => {
            return Err(tr!("it refers to something outside itself"));
        }
        _ if !cheap_to_draw(bytes) => {
            return Err(tr!(
                "it uses a pattern or a filter, which an icon can't have"
            ));
        }
        _ => svg_picture(bytes, svg).ok_or_else(damaged)?,
    };
    // An icon like that would look like a missing one.
    match picture.pixels().any(|p| p.0[3] > 0) {
        true => Ok(picture),
        false => Err(tr!("there is nothing to see in it")),
    }
}

/// The largest PNG in an ICO file. The `image` crate takes only those with an alpha channel; Windows takes all. Of the
/// others only the size is read.
fn ico_pngs(ico: &[u8]) -> Option<RgbaImage> {
    let entries = ico.get(6..)?.as_chunks::<16>().0;
    let number = |b: &[u8]| Some(u32::from_le_bytes(b.try_into().ok()?) as usize);
    let png = |e: &[u8; 16]| {
        let (len, at) = (number(&e[8..12])?, number(&e[12..16])?);
        let bytes = ico.get(at..at.checked_add(len)?)?;
        let reader = image::ImageReader::with_format(Cursor::new(bytes), ImageFormat::Png);
        Some((reader.into_dimensions().ok()?.0, bytes))
    };
    let count = u16::from_le_bytes([*ico.get(4)?, *ico.get(5)?]);
    let pngs = entries
        .iter()
        .take(usize::from(count.min(64)))
        .filter_map(png);
    let (_, largest) = pngs.max_by_key(|(width, _)| *width)?;
    decode(largest, ImageFormat::Png, MAX_SIDE)
}

/// Whether an SVG refers only to parts of itself (`href="#gradient"`). The renderer would open the files that others
/// name, `#/../logo.png` among them. An entity could hide such a reference, and no icon needs one.
fn stands_alone(svg: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(svg) else {
        return false;
    };
    let own = |after: &str| {
        // Not an attribute: the letters in a text or a name.
        let Some(value) = after.trim_start().strip_prefix('=') else {
            return true;
        };
        let mut value = value.trim_start().chars();
        let quote = value.next();
        let plain = |c: &char| c.is_ascii_alphanumeric() || "-_.:".contains(*c);
        value.next() == Some('#') && quote.is_some() && value.find(|c| !plain(c)) == quote
    };
    !text.contains("<!ENTITY") && text.split("href").skip(1).all(own)
}

/// Whether an SVG has no `<pattern>` and no `<filter>`. The renderer takes the size of a pattern's tile and the number of
/// a filter's steps as the file says them: a line of text could ask for 400 GB, or for days. (Names of elements can't be
/// written in another way: [`stands_alone`] refuses entities.)
fn cheap_to_draw(svg: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(svg) else {
        return false;
    };
    text.split('<').skip(1).all(|tag| {
        let end = tag.find(|c: char| c.is_whitespace() || "/>".contains(c));
        let name = &tag[..end.unwrap_or(tag.len())];
        let name = name.rsplit(':').next().unwrap_or(name);
        !matches!(name, "pattern" | "filter")
    })
}

fn svg_picture(bytes: &[u8], svg: &SvgRenderer) -> Option<RgbaImage> {
    let drawing = svg.parse_svg(bytes).ok()?;
    // As wide as the copy; the height follows (up to a limit in GPUI). A very flat one would have none: larger then.
    let drawn = [SIDE, 16 * SIDE].into_iter().find_map(|side| {
        let side = gpui::DevicePixels(side as i32);
        let size = gpui::SvgSize::Size(gpui::size(side, side));
        svg.render_parsed(&drawing, size).ok()
    })?;
    let (w, h) = (drawn.size(0).width.0, drawn.size(0).height.0);
    let mut rgba = drawn.as_bytes(0)?.to_vec();
    swap_red_and_blue(&mut rgba);
    RgbaImage::from_raw(w.try_into().ok()?, h.try_into().ok()?, rgba)
}

/// GPUI's images are BGRA.
fn swap_red_and_blue(pixels: &mut [u8]) {
    for p in pixels.as_chunks_mut::<4>().0 {
        p.swap(0, 2);
    }
}

/// `picture` with colours that count as much as they are seen; otherwise clear pixels leave a dark edge. A large one is
/// averaged down to a size that is still far above an icon's, which keeps a photo from taking a gigabyte.
fn seen(picture: &RgbaImage) -> image::Rgba32FImage {
    const ENOUGH: u32 = 16 * SIDE;
    let (w, h) = picture.dimensions();
    let block = w.max(h).div_ceil(ENOUGH).max(1);
    image::Rgba32FImage::from_fn(w.div_ceil(block), h.div_ceil(block), |x, y| {
        let (left, top) = (x * block, y * block);
        let (right, bottom) = ((left + block).min(w), (top + block).min(h));
        let mut sum = [0.0; 4];
        for (y, x) in (top..bottom).flat_map(|y| (left..right).map(move |x| (y, x))) {
            let [r, g, b, a] = picture.get_pixel(x, y).0.map(|v| f32::from(v) / 255.0);
            for (sum, v) in sum.iter_mut().zip([r * a, g * a, b * a, a]) {
                *sum += v;
            }
        }
        let n = ((right - left) * (bottom - top)) as f32;
        image::Rgba(sum.map(|v| v / n))
    })
}

/// `picture` as large as fits into `side` x `side`, in the middle of a clear square.
fn square(picture: &RgbaImage, side: u32) -> RgbaImage {
    use image::{Rgba, imageops};
    let (w, h) = picture.dimensions();
    let mut out = RgbaImage::new(side, side);
    if w == 0 || h == 0 {
        return out;
    }
    if (w, h) == (side, side) {
        return picture.clone();
    }
    let scale = f64::from(side) / f64::from(w.max(h));
    let fit = |n: u32| ((f64::from(n) * scale).round() as u32).clamp(1, side);
    let filter = imageops::FilterType::CatmullRom;
    let small = imageops::resize(&seen(picture), fit(w), fit(h), filter);
    let (left, top) = ((side - small.width()) / 2, (side - small.height()) / 2);
    for (x, y, p) in small.enumerate_pixels() {
        let [r, g, b, a] = p.0;
        let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        let plain = |v: f32| if a > 0.0 { byte(v / a) } else { 0 };
        out.put_pixel(
            left + x,
            top + y,
            Rgba([plain(r), plain(g), plain(b), byte(a)]),
        );
    }
    out
}

fn number(picture: &RgbaImage) -> OwnIcon {
    let mut h = Sha256::new();
    h.update(picture.width().to_le_bytes());
    h.update(picture.as_raw());
    let hash = h.finalize();
    let mut first = [0; 8];
    first.copy_from_slice(&hash[..8]);
    OwnIcon(u64::from_be_bytes(first))
}

/// Adds the picture in `file` and returns its icon, or why that didn't work.
pub fn add_file(file: &Path, svg: &SvgRenderer) -> Result<OwnIcon, String> {
    let failed = |why: String| tr!("Can't use this picture as an icon: {why}.", why = why);
    let unreadable = |e: std::io::Error| failed(e.to_string());
    let mut bytes = Vec::new();
    std::fs::File::open(file)
        .and_then(|f| f.take(MAX_FILE + 1).read_to_end(&mut bytes))
        .map_err(unreadable)?;
    if bytes.len() as u64 > MAX_FILE {
        return Err(failed(tr!("the file is larger than 16 MB").into()));
    }
    let picture = picture_apart(&bytes, svg).map_err(failed)?;
    drop(bytes);
    let side = picture.width().max(picture.height()).min(SIDE);
    let picture = square(&picture, side);
    let icon = number(&picture);
    let name = clean_name(&file.file_stem().unwrap_or_default().to_string_lossy());
    let dir = folder().ok_or_else(|| failed(tr!("there is no data folder").into()))?;

    read(&dir);
    let (there, count) = {
        let library = library();
        (library.0.contains_key(&icon), library.0.len())
    };
    if there {
        // Chosen by the person now, wherever it came from.
        change_received(&dir, |r| r.remove(&icon.id()).is_some());
        if let Some(own) = library().0.get_mut(&icon) {
            own.received = false;
        }
        return Ok(icon);
    }
    if count >= MAX_ICONS {
        return Err(failed(tr!("there are 1000 icons already").into()));
    }
    write_copy(&dir, icon, &name, &picture).map_err(unreadable)?;
    library().0.insert(icon, Own::new(name, picture));
    Ok(icon)
}

/// The copies `sessions` names (the text of a sessions file), for a backup file. Blocking.
pub fn used_in(sessions: &str) -> Vec<myxterm_backup::Icon> {
    folder().map_or_else(Vec::new, |dir| used(&dir, sessions))
}

fn used(dir: &Path, sessions: &str) -> Vec<myxterm_backup::Icon> {
    let copies = std::fs::read_dir(dir).into_iter().flatten().flatten();
    let mut out: Vec<_> = copies
        .filter_map(|e| {
            let name = e.file_name().to_str()?.to_string();
            let (icon, _) = parse_file_name(&name)?;
            if !sessions.contains(&icon.id()) {
                return None;
            }
            let picture = read_copy(&e.path())?;
            (number(&picture) == icon).then_some(())?;
            // The pixels and nothing else that is in the file.
            let png = png(&picture).ok()?;
            Some(myxterm_backup::Icon { name, png })
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// Keeps the pictures of a restored backup that aren't here yet. The file can be somebody else's: each picture has to be
/// one that MyXterm itself could have written, and none replaces another. Blocking.
pub fn take_in(icons: Vec<myxterm_backup::Icon>) {
    if let Some(dir) = folder().filter(|_| !icons.is_empty()) {
        let _ = std::thread::Builder::new()
            .name("icon-reader".into())
            .spawn(move || keep(&dir, icons))
            .map(|t| t.join());
    }
}

/// The icons that have a copy in `dir`, by the names of the files.
fn here<C: FromIterator<OwnIcon>>(dir: &Path) -> C {
    (std::fs::read_dir(dir).into_iter().flatten().flatten())
        .filter_map(|e| Some(parse_file_name(e.file_name().to_str()?)?.0))
        .collect()
}

fn keep(dir: &Path, icons: Vec<myxterm_backup::Icon>) {
    let mut here: HashSet<OwnIcon> = here(dir);
    for i in icons {
        let Some((icon, name)) = parse_file_name(&i.name) else {
            continue;
        };
        if here.len() >= MAX_ICONS || here.contains(&icon) || i.png.len() as u64 > MAX_COPY {
            continue;
        }
        if keep_one(dir, icon, &name, &i.png) == Kept::Yes {
            here.insert(icon);
        }
    }
}

/// Keeps a picture that isn't from this computer, if it is the one of this number and one that MyXterm could have made
/// itself from a file ([`picture`], [`square`]): a square with something to see in it. Its pixels, and nothing else that is
/// in the file.
fn keep_one(dir: &Path, icon: OwnIcon, name: &str, png: &[u8]) -> Kept {
    // A picture on which the decoder panics costs that picture, not the others.
    let read = std::panic::catch_unwind(|| decode(png, ImageFormat::Png, SIDE));
    let good = |p: &RgbaImage| {
        p.width() == p.height() && p.pixels().any(|p| p.0[3] > 0) && number(p) == icon
    };
    let Some(picture) = read.ok().flatten().filter(good) else {
        return Kept::Bad;
    };
    if write_copy(dir, icon, name, &picture).is_err() {
        return Kept::Later;
    }
    change_received(dir, |r| r.insert(icon.id(), None).is_none());
    Kept::Yes
}

/// The pictures of this computer for sync (`myxterm_sync::pictures`). Blocking.
pub struct Shelf;

impl myxterm_sync::pictures::Library for Shelf {
    fn have(&self) -> BTreeSet<OwnIcon> {
        folder().map_or_else(BTreeSet::new, |dir| here(&dir))
    }

    fn get(&self, icon: OwnIcon) -> Option<Picture> {
        let copies = std::fs::read_dir(folder()?).ok()?.flatten();
        let (path, name) = copies.into_iter().find_map(|e| {
            let (i, name) = parse_file_name(e.file_name().to_str()?)?;
            (i == icon).then(|| (e.path(), name))
        })?;
        let picture = read_copy(&path).filter(|p| number(p) == icon)?;
        Some(Picture {
            name,
            png: png(&picture).ok()?,
        })
    }

    fn keep(&self, icon: OwnIcon, p: Picture) -> Kept {
        let Some(dir) = folder() else {
            return Kept::Later;
        };
        if here::<HashSet<_>>(&dir).len() >= MAX_ICONS {
            return Kept::Later;
        }
        // A thread of its own, as for every picture that isn't ours.
        let read = std::thread::Builder::new()
            .name("icon-reader".into())
            .spawn(move || keep_one(&dir, icon, &clean_name(&p.name), &p.png));
        read.map_or(Kept::Later, |t| t.join().unwrap_or(Kept::Bad))
    }
}

/// Beside the copies: those that came from elsewhere, each with the day since which nothing here has used it.
const RECEIVED: &str = "received.json";
/// They go after so many days. One the user added stays until the user deletes it.
const UNUSED_DAYS: u64 = 30;
type Received = BTreeMap<String, Option<u64>>;

fn received(dir: &Path) -> Received {
    let read = || {
        let file = dir.join(RECEIVED);
        let m = std::fs::symlink_metadata(&file).ok()?;
        (m.is_file() && m.len() < 1 << 20).then_some(())?;
        serde_json::from_slice(&std::fs::read(file).ok()?).ok()
    };
    read().unwrap_or_default()
}

/// `change` says whether there is something to write.
fn change_received(dir: &Path, change: impl FnOnce(&mut Received) -> bool) {
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|p| p.into_inner());
    let mut all = received(dir);
    if change(&mut all)
        && let Ok(bytes) = serde_json::to_vec(&all)
        // Lost, the pictures count as the user's own and stay.
        && let Err(e) = myxterm_paths::store::write_atomic(&dir.join(RECEIVED), &bytes, false)
    {
        eprintln!("myxterm: icons: {e}"); // l10n: not-ui stderr log
    }
}

/// Removes pictures from elsewhere that nothing has used for a month, so that they can't fill the list for good. Blocking;
/// nothing is read when none came from elsewhere.
fn tidy(dir: &Path) {
    if received(dir).is_empty() {
        return;
    }
    let Some(data) = myxterm_sessions::data_dir() else {
        return;
    };
    // Deleted sessions can come back for a while, with their icon.
    let Some(used) = texts(
        &data,
        &["sessions.toml", "removed-sessions.toml", "teams.json"],
    ) else {
        return;
    };
    tidy_on(dir, &used, crate::file_list::now_secs() / 86_400);
}

/// The text of these files. `None`: one is there and can't be read, so nobody knows what is in use.
fn texts(data: &Path, names: &[&str]) -> Option<Vec<String>> {
    let mut out = Vec::new();
    for n in names {
        match std::fs::read(data.join(n)) {
            Ok(b) => out.push(String::from_utf8_lossy(&b).into_owned()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return None,
        }
    }
    Some(out)
}

fn tidy_on(dir: &Path, used: &[String], today: u64) {
    change_received(dir, |all| {
        let before = all.clone();
        all.retain(|id, since| {
            if used.iter().any(|t| t.contains(id.as_str())) {
                *since = None;
                return true;
            }
            today.saturating_sub(*since.get_or_insert(today)) < UNUSED_DAYS
        });
        let gone: HashSet<_> = (before.keys().filter(|id| !all.contains_key(*id)))
            .filter_map(|id| OwnIcon::parse(id))
            .collect();
        for e in
            (std::fs::read_dir(dir).into_iter().flatten().flatten()).filter(|_| !gone.is_empty())
        {
            let icon = e.file_name().to_str().and_then(parse_file_name);
            if icon.is_some_and(|(i, _)| gone.contains(&i)) {
                let _ = std::fs::remove_file(e.path());
            }
        }
        *all != before
    });
}

fn png(picture: &RgbaImage) -> std::io::Result<Vec<u8>> {
    let mut png = Cursor::new(Vec::new());
    picture
        .write_to(&mut png, ImageFormat::Png)
        .map_err(std::io::Error::other)?;
    Ok(png.into_inner())
}

/// Writes the copy in one step: a half written file never has an icon's name.
fn write_copy(dir: &Path, icon: OwnIcon, name: &str, picture: &RgbaImage) -> std::io::Result<()> {
    let png = png(picture)?;
    std::fs::create_dir_all(dir)?;
    let id = icon.id();
    let copy = dir.join(format!("{} {name}", id).trim_end().to_string() + ".png");
    let part = dir.join(format!("{id}.{}.part", std::process::id()));
    let written = std::fs::write(&part, png).and_then(|()| std::fs::rename(&part, &copy));
    if written.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    written
}

/// Whether there is a copy to draw, as far as the folder was read.
pub fn known(icon: OwnIcon) -> bool {
    library().0.contains_key(&icon)
}

/// The name the picture was added with.
pub fn name(icon: OwnIcon) -> Option<SharedString> {
    let name = library().0.get(&icon)?.name.clone();
    Some(if name.is_empty() {
        tr!("Own icon").into()
    } else {
        // It can come from elsewhere: nothing hides in it.
        myxterm_sync::names::plain(&name, MAX_NAME).into()
    })
}

/// The picture for `side` device pixels, scaled once for each size: drawing it needs no scaling then.
pub fn drawn(icon: OwnIcon, side: u32) -> Option<Arc<RenderImage>> {
    let side = side.clamp(1, 4 * SIDE);
    let mut library = library();
    let own = library.0.get_mut(&icon)?;
    if let Some(image) = own.drawn.get(&side) {
        return Some(image.clone());
    }
    let mut picture = square(&own.picture, side);
    swap_red_and_blue(&mut picture);
    let image = Arc::new(RenderImage::new([image::Frame::new(picture)]));
    own.drawn.insert(side, image.clone());
    Some(image)
}

/// `items` (the default first, then the built-in icons) with the row that adds a picture as the second one, where it
/// is seen without scrolling, and the user's own icons at the end.
pub fn with_own(mut items: Vec<PickItem>) -> Vec<PickItem> {
    let row = |id: SharedString, label: SharedString, icon: crate::session_icons::Glyph| PickItem {
        id,
        label,
        detail: None,
        swatch: None,
        font: None,
        icon: Some(icon),
        words: None,
    };
    let mut add = row(
        ADD_ID.into(),
        tr!("Add your own\u{2026}").into(),
        "plus".into(),
    );
    add.words = Some("add own picture image file png jpg ico svg custom".into()); // l10n: not-ui search words
    items.insert(1.min(items.len()), add);
    let icons: Vec<OwnIcon> = library().0.keys().copied().collect();
    let mut own: Vec<(String, PickItem)> = icons
        .into_iter()
        .filter_map(|i| {
            let name = name(i)?;
            let mut item = row(i.id().into(), name.clone(), i.into());
            if library().0.get(&i).is_some_and(|o| o.received) {
                item.detail = Some(tr!("not added on this computer").into());
            }
            Some((name.to_lowercase(), item))
        })
        .collect();
    own.sort_by(|a, b| (&a.0, &a.1.id).cmp(&(&b.0, &b.1.id)));
    items.extend(own.into_iter().map(|(_, item)| item));
    items
}

/// The list "Icon": the built-in icons in `items`, and the user's own.
pub fn picker(items: Vec<PickItem>, current: String, cx: &mut App) -> Entity<ListPicker> {
    let name = tr!(ctx = "list name", "Icon");
    let picker = cx.new(|cx| {
        let items = with_own(items.clone());
        ListPicker::new(name, items, current.into(), true, cx)
    });
    let (list, loads) = (picker.downgrade(), load(cx));
    cx.spawn(async move |cx| {
        if loads.await {
            let _ = list.update(cx, |p, cx| p.set_items(with_own(items), cx));
        }
    })
    .detach();
    picker
}

/// The system's file dialog, then the chosen picture as an icon. `None`: nothing was chosen.
pub fn choose(cx: &mut App) -> Task<Option<Result<OwnIcon, String>>> {
    let chosen = cx.prompt_for_paths(gpui::PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: Some(tr!("Use as icon").into()),
    });
    let svg = cx.svg_renderer();
    cx.spawn(async move |cx| {
        let file = match chosen.await {
            Ok(Ok(Some(files))) => files.into_iter().next()?,
            Ok(Ok(None)) => return None,
            _ => return Some(Err(tr!("This system has no file picker.").into())),
        };
        let added = cx.background_spawn(async move { add_file(&file, &svg) });
        Some(added.await)
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use image::Rgba;

    const RED: Rgba<u8> = Rgba([200, 30, 40, 255]);

    fn svg() -> SvgRenderer {
        SvgRenderer::new(Arc::new(crate::assets::Assets))
    }

    /// A picture of one colour, in the format its name says.
    fn bytes(name: &str, w: u32, h: u32, colour: [u8; 4]) -> Vec<u8> {
        let picture = image::DynamicImage::ImageRgba8(RgbaImage::from_pixel(w, h, Rgba(colour)));
        let format = ImageFormat::from_path(name).expect("a format");
        let mut out = Cursor::new(Vec::new());
        match format {
            ImageFormat::Jpeg => picture.into_rgb8().write_to(&mut out, format),
            _ => picture.write_to(&mut out, format),
        }
        .expect("written");
        out.into_inner()
    }

    /// The same as a file. Only for tests in a throw-away profile.
    pub(crate) fn file(name: &str, w: u32, h: u32, colour: [u8; 4]) -> PathBuf {
        let dir = myxterm_sessions::data_dir()
            .expect("folder")
            .join("pictures");
        std::fs::create_dir_all(&dir).expect("folder");
        std::fs::write(dir.join(name), bytes(name, w, h, colour)).expect("write");
        dir.join(name)
    }

    /// As at a new start: nothing was read yet.
    pub(crate) fn forget() {
        *library() = Library::default();
    }

    fn near(a: Rgba<u8>, b: Rgba<u8>) -> bool {
        a.0.iter().zip(b.0).all(|(a, b)| a.abs_diff(b) <= 4)
    }

    #[test]
    fn every_format_is_read_by_its_content() {
        for name in ["a.png", "a.jpg", "a.ico", "a.bmp"] {
            let bytes = bytes(name, 100, 50, RED.0);
            let picture = picture(&bytes, &svg()).expect(name);
            assert_eq!(picture.dimensions(), (100, 50), "{name}");
            assert!(near(*picture.get_pixel(50, 25), RED), "{name}");
        }
        let drawing = r##"<?xml version="1.0"?>
            <svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 20">
            <rect width="10" height="10" fill="#c81e28"/></svg>"##;
        let picture = picture(drawing.as_bytes(), &svg()).expect("svg");
        assert_eq!(picture.dimensions(), (64, 128));
        assert!(near(*picture.get_pixel(32, 30), RED), "red and blue");
        assert_eq!(picture.get_pixel(32, 100).0[3], 0, "clear below");
    }

    #[test]
    fn what_is_no_picture_is_refused() {
        let png = bytes("cut.png", 40, 40, RED.0);
        let clear = bytes("clear.png", 40, 40, [0; 4]);
        // A PNG that says it is 60000 pixels wide.
        let mut wide = png.clone();
        wide[16..20].copy_from_slice(&60_000u32.to_be_bytes());
        let odd: [&[u8]; 9] = [
            b"",
            b"hello",
            &png[..png.len() / 2],
            &png[..8],
            &wide,
            &clear,
            b"<svg",
            br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"/>"#,
            b"\x1f\x8b<svg",
        ];
        for (i, bytes) in odd.into_iter().enumerate() {
            assert!(picture(bytes, &svg()).is_err(), "{i}");
        }
    }

    #[test]
    fn a_refused_file_is_refused_for_its_own_reason() {
        let why = |bytes: &[u8]| picture(bytes, &svg()).expect_err("refused");
        let png = bytes("a.png", 40, 40, RED.0);
        assert!(why(&png[..png.len() / 2]).contains("damaged"));
        assert!(why(&bytes("wide.bmp", 9000, 1, RED.0)).contains("8192"));
        assert!(why(&bytes("clear.png", 40, 40, [0; 4])).contains("nothing to see"));
        assert!(why(b"hello").contains("PNG"));
        // A very flat drawing is a picture.
        let flat = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 400 5">
            <rect width="400" height="5" fill="#c81e28"/></svg>"##;
        assert!(picture(flat, &svg()).is_ok());
    }

    /// The renderer opens the pictures that an SVG names by their path: none of those is taken.
    #[test]
    fn an_svg_is_refused_that_refers_to_a_file() {
        let of = |inside: &str| {
            let svg_text = format!(
                r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink"
                viewBox="0 0 10 10"><rect width="5" height="5" fill="#c81e28"/>{inside}</svg>"##
            );
            picture(svg_text.as_bytes(), &svg()).map(|_| ())
        };
        assert_eq!(of("<text>no href here</text>"), Ok(()));
        assert_eq!(
            of(r##"<g id="a"/><use href="#a"/><use xlink:href='#a'/>"##),
            Ok(())
        );
        for outside in [
            r#"<image href="/etc/logo.png"/>"#,
            r##"<image href="#/../../logo.png"/>"##,
            r##"<image href='#a"/../logo.png'/>"##,
            r##"<image href="#..\\logo.png"/>"##,
            r#"<image xlink:href = 'logo.png'/>"#,
            r#"<image href="&#47;etc/logo.png"/>"#,
            r#"<image href="https://192.0.2.1/logo.png"/>"#,
            r#"<use href="other.svg#a"/>"#,
        ] {
            let why = of(outside).expect_err(outside);
            assert!(why.contains("outside itself"), "{outside}: {why}");
        }
        let entity =
            br#"<!DOCTYPE svg [<!ENTITY x "a">]><svg xmlns="http://www.w3.org/2000/svg"/>"#;
        assert!(picture(entity, &svg()).is_err());
    }

    /// Each of these is a small file that the renderer would need hundreds of gigabytes or days for.
    #[test]
    fn an_svg_with_a_pattern_or_a_filter_is_refused() {
        let of = |inside: &str| {
            let text = format!(
                r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:s="http://www.w3.org/2000/svg"
                viewBox="0 0 10 10">{inside}<rect width="9" height="9" fill="url(#a)"/></svg>"##
            );
            picture_apart(text.as_bytes(), &svg()).map(|_| ())
        };
        let tile =
            r#"width="50000" height="50000" patternUnits="userSpaceOnUse"><path d="M0 0h9v9z"/>"#;
        for inside in [
            format!(r#"<pattern id="a" {tile}</pattern>"#),
            format!(r#"<s:pattern id="a" {tile}</s:pattern>"#),
            r#"<filter id="a"><feTurbulence numOctaves="4000000000"/></filter>"#.to_string(),
            "<filter\nid='a'><feTurbulence numOctaves='4000000000'/></filter>".to_string(),
        ] {
            let why = of(&inside).expect_err(&inside);
            assert!(why.contains("pattern or a filter"), "{inside}: {why}");
        }
        let plain = r##"<linearGradient id="a"><stop stop-color="#c81e28"/></linearGradient>
            <g id="filter" color-interpolation-filters="sRGB"/>"##;
        assert_eq!(of(plain), Ok(()));
        let long = format!("<svg><!--{}--></svg>", " ".repeat(MAX_SVG));
        let why = picture_apart(long.as_bytes(), &svg()).expect_err("too long");
        assert!(why.contains("1 MB"), "{why}");
    }

    /// As deep as the reader goes, and deeper: an answer and no stack overflow, also on a thread with a small stack as
    /// those of the background pool.
    #[test]
    fn a_deeply_nested_svg_does_not_end_the_program() {
        let ask = || {
            for tag in ["g", "svg"] {
                for depth in [1000, 100_000] {
                    let text = format!(
                        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10">{}<rect
                        width="9" height="9" fill="#c81e28"/>{}</svg>"##,
                        format!("<{tag}>").repeat(depth),
                        format!("</{tag}>").repeat(depth),
                    );
                    let read = picture_apart(text.as_bytes(), &svg());
                    assert_eq!(read.is_ok(), depth == 1000, "{depth} x {tag}: {read:?}");
                }
            }
        };
        let small = std::thread::Builder::new().stack_size(512 * 1024);
        small.spawn(ask).expect("a thread").join().expect("answers");
    }

    #[test]
    fn an_ico_can_hold_pngs_without_alpha() {
        let png = |side: u32| {
            let picture = image::RgbImage::from_pixel(side, side, image::Rgb([200, 30, 40]));
            let mut out = Cursor::new(Vec::new());
            picture.write_to(&mut out, ImageFormat::Png).expect("png");
            out.into_inner()
        };
        let pngs = [png(16), png(48)];
        let mut ico = vec![0, 0, 1, 0, 2, 0];
        let mut at = 6 + 2 * 16;
        for (side, png) in [16u8, 48].into_iter().zip(&pngs) {
            ico.extend([side, side, 0, 0, 1, 0, 24, 0]);
            ico.extend((png.len() as u32).to_le_bytes());
            ico.extend((at as u32).to_le_bytes());
            at += png.len();
        }
        ico.extend(pngs.concat());
        let picture = picture(&ico, &svg()).expect("read");
        assert_eq!(picture.dimensions(), (48, 48));
        assert_eq!(*picture.get_pixel(20, 20), RED);
        assert!(super::picture(&ico[..60], &svg()).is_err());
    }

    #[test]
    fn a_large_picture_is_averaged_first() {
        let half = |x: u32, _| if x < 3000 { RED } else { Rgba([0, 0, 0, 0]) };
        let picture = RgbaImage::from_fn(6000, 1500, half);
        let seen = seen(&picture);
        assert_eq!(seen.dimensions(), (1000, 250));
        let small = square(&picture, 64);
        assert_eq!(*small.get_pixel(10, 32), RED);
        assert_eq!(small.get_pixel(50, 32).0[3], 0);
        assert_eq!(small.get_pixel(10, 10).0[3], 0);
    }

    #[test]
    fn a_picture_keeps_its_shape_and_its_edge() {
        let wide = square(&RgbaImage::from_pixel(100, 50, RED), 20);
        assert_eq!(wide.dimensions(), (20, 20));
        assert_eq!(wide.get_pixel(10, 2).0[3], 0, "clear above");
        assert_eq!(*wide.get_pixel(10, 10), RED);
        assert_eq!(wide.get_pixel(10, 17).0[3], 0, "clear below");
        let line = square(&RgbaImage::from_pixel(4000, 1, RED), 16);
        assert_eq!(line.pixels().filter(|p| p.0[3] > 0).count(), 16);
        // Red beside clear black: what is half seen is still red, not dark.
        let half = RgbaImage::from_fn(64, 64, |x, _| if x < 31 { RED } else { Rgba([0; 4]) });
        for p in square(&half, 16).pixels().filter(|p| p.0[3] > 20) {
            assert!(p.0[0].abs_diff(RED.0[0]) <= 8, "{p:?}");
        }
    }

    /// #515: a backup file takes the pictures along that its sessions use, and only a picture that MyXterm could have
    /// written itself is kept from one.
    #[test]
    fn pictures_travel_in_a_backup_file() {
        let (from, to) = (
            tempfile::tempdir().expect("dir"),
            tempfile::tempdir().expect("dir"),
        );
        let picture = |c: u8| RgbaImage::from_pixel(SIDE, SIDE, Rgba([c, 0, 0, 255]));
        let [a, b] = [picture(1), picture(2)];
        write_copy(from.path(), number(&a), "Rack", &a).expect("write");
        write_copy(from.path(), number(&b), "Other", &b).expect("write");
        let sessions = format!("[[session]]\nicon = \"{}\"\n", number(&a).id());
        let icons = used(from.path(), &sessions);
        assert_eq!(icons.len(), 1, "only what is used");
        assert_eq!(icons[0].name, format!("{} Rack.png", number(&a).id()));

        let with = |name: String, png: Vec<u8>| myxterm_backup::Icon { name, png };
        let good = icons[0].png.clone();
        keep(
            to.path(),
            vec![
                // Another picture's number, no picture, no icon's name, and a way out of the folder.
                with(format!("{} Rack.png", number(&b).id()), good.clone()),
                with(format!("{}.png", number(&b).id()), b"no picture".to_vec()),
                with("notes.png".into(), good.clone()),
                with(format!("../{} Rack.png", number(&a).id()), good.clone()),
                with(format!("{} ../../Rack.png", number(&a).id()), good),
            ],
        );
        // Beside the pictures there is only the note of which ones came from elsewhere, and its lock.
        let pictures = || -> Vec<_> {
            (std::fs::read_dir(to.path()).expect("dir").flatten())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| !n.contains(RECEIVED))
                .collect()
        };
        let one = [format!("{} .. .. Rack.png", number(&a).id())];
        assert_eq!(pictures(), one);
        assert_eq!(received(to.path()).len(), 1);
        // One that is here stays as it is.
        keep(to.path(), used(from.path(), &sessions));
        assert_eq!(pictures(), one);
    }

    /// I5, I6: only a PNG crosses computers, and of it only the pixels.
    #[test]
    fn only_the_pixels_of_a_png_are_kept_from_elsewhere() {
        let dir = tempfile::tempdir().expect("dir");
        let p = RgbaImage::from_pixel(SIDE, SIDE, Rgba([9, 9, 9, 255]));
        let icon = number(&p);
        let written = |format| {
            let mut out = Cursor::new(Vec::new());
            image::DynamicImage::ImageRgba8(p.clone())
                .to_rgb8()
                .write_to(&mut out, format)
                .expect("encode");
            out.into_inner()
        };
        let svg = b"<svg xmlns='http://www.w3.org/2000/svg' width='64' height='64'/>".to_vec();
        for other in [written(ImageFormat::Jpeg), written(ImageFormat::Bmp), svg] {
            assert_eq!(keep_one(dir.path(), icon, "x", &other), Kept::Bad);
        }
        // Too large, no square, nothing to see: none of them is what adding a file makes.
        for (w, h, a) in [(SIDE + 1, SIDE + 1, 255), (SIDE, 1, 255), (SIDE, SIDE, 0)] {
            let odd = RgbaImage::from_pixel(w, h, Rgba([9, 9, 9, a]));
            let bytes = png(&odd).expect("png");
            let what = format!("{w} x {h}, {a}");
            assert_eq!(
                keep_one(dir.path(), number(&odd), "x", &bytes),
                Kept::Bad,
                "{what}"
            );
        }
        assert!(here::<Vec<_>>(dir.path()).is_empty());

        let mut bytes = png(&p).expect("png");
        bytes.extend_from_slice(b"SOMETHING ELSE");
        assert_eq!(keep_one(dir.path(), icon, "x", &bytes), Kept::Yes);
        let kept = std::fs::read(dir.path().join(format!("{} x.png", icon.id()))).expect("copy");
        assert!(!kept.windows(9).any(|w| w == b"SOMETHING"));
    }

    /// I11: what came from elsewhere goes a month after its last use; what the user added stays.
    #[test]
    fn unused_pictures_from_elsewhere_go() {
        let dir = tempfile::tempdir().expect("dir");
        let of = |c: u8| RgbaImage::from_pixel(SIDE, SIDE, Rgba([c, 0, 0, 255]));
        let [mine, used, unused] = [of(1), of(2), of(3)];
        write_copy(dir.path(), number(&mine), "Mine", &mine).expect("write");
        for p in [&used, &unused] {
            let bytes = png(p).expect("png");
            assert_eq!(keep_one(dir.path(), number(p), "x", &bytes), Kept::Yes);
        }
        let texts = [format!("icon = \"{}\"", number(&used).id())];
        let left = |day| {
            tidy_on(dir.path(), &texts, day);
            here::<BTreeSet<_>>(dir.path())
        };
        assert_eq!(left(100).len(), 3);
        assert_eq!(left(129).len(), 3);
        assert_eq!(left(130), BTreeSet::from([number(&mine), number(&used)]));
        assert_eq!(received(dir.path()).len(), 1);
        // Nobody knows what is in use: nothing goes.
        std::fs::create_dir(dir.path().join("sessions.toml")).expect("not a file");
        assert!(super::texts(dir.path(), &["sessions.toml"]).is_none());
        assert_eq!(super::texts(dir.path(), &["none.toml"]), Some(vec![]));
    }

    #[test]
    fn names_are_safe_and_come_back() {
        for (name, clean) in [
            ("Proxmox", "Proxmox"),
            ("  my   icon ", "my icon"),
            ("../../etc", ".. .. etc"),
            ("a:b*c?\u{7}\n", "a b c"),
            ("K\u{fc}che-1_(2)", "K\u{fc}che-1_(2)"),
            ("AT&T, Bu\u{308}ro!", "AT&T, Bu\u{308}ro!"),
            ("\u{939}\u{93f}\u{928}", "\u{939}\u{93f}\u{928}"),
            ("", ""),
        ] {
            assert_eq!(clean_name(name), clean);
        }
        assert_eq!(clean_name(&"x".repeat(500)).len(), MAX_NAME);
        let icon = OwnIcon(0xabc);
        let of = |s: &str| parse_file_name(s);
        assert_eq!(
            of("own-0000000000000abc my icon.png"),
            Some((icon, "my icon".into()))
        );
        assert_eq!(of("own-0000000000000abc.png"), Some((icon, "".into())));
        for other in ["icon.png", "own-abc.png", "own-0000000000000abc.12.part"] {
            assert_eq!(of(other), None, "{other}");
        }
    }

    #[test]
    fn copies_are_added_once_and_drawn() {
        crate::workspace::hosts_ui_tests::in_profile("own_icons::tests::copies_child");
    }

    #[test]
    #[ignore = "runs in a throw-away profile, started by copies_are_added_once_and_drawn"]
    fn copies_child() {
        let dir = folder().expect("folder");
        let copies = || -> Vec<String> {
            let mut names: Vec<String> = std::fs::read_dir(&dir)
                .into_iter()
                .flatten()
                .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            names
        };
        let source = file("Proxmox.png", 200, 200, RED.0);
        let icon = add_file(&source, &svg()).expect("added");
        assert_eq!(copies(), [format!("{} Proxmox.png", icon.id())]);
        // The same picture under another name is the same icon.
        let again = file("other.png", 200, 200, RED.0);
        assert_eq!(add_file(&again, &svg()), Ok(icon));
        assert_eq!(copies().len(), 1);
        // The original isn't needed any more, and a new start finds the copy.
        std::fs::remove_file(&source).expect("delete the original");
        forget();
        assert!(!known(icon), "a frame reads no file");
        assert!(read(&dir));
        assert!(!read(&dir), "nothing new");
        assert_eq!(name(icon).as_deref(), Some("Proxmox"));
        for side in [16, 28, 32, 64] {
            let image = drawn(icon, side).expect("drawn");
            assert_eq!(image.size(0).width.0, side as i32);
            let [b, g, r, a] = image.as_bytes(0).expect("pixels")[..4] else {
                panic!("four bytes")
            };
            assert!(near(Rgba([r, g, b, a]), RED), "{side}");
        }
        // Another MyXterm adds two.
        for colour in ["blue", "green"] {
            let rgba = [0, 255 * u8::from(colour == "green"), 200, 255];
            let picture = file(&format!("{colour}.png"), 16, 16, rgba);
            let icon = add_file(&picture, &svg()).expect(colour);
            library().0.remove(&icon);
            assert!(read(&dir) && known(icon));
        }
        // Files that aren't copies are left alone and never listed; a broken copy isn't drawn.
        std::fs::write(dir.join("notes.md"), "mine").expect("write");
        let broken = OwnIcon(7);
        std::fs::write(dir.join(format!("{}.png", broken.id())), "x").expect("write");
        assert!(!read(&dir) && !known(broken));
        let listed: Vec<String> = with_own(Vec::new())
            .into_iter()
            .map(|it| it.label.to_string())
            .collect();
        assert_eq!(listed, ["Add your own\u{2026}", "blue", "green", "Proxmox"]);
        // A copy that was deleted isn't drawn any more after a look into the folder.
        std::fs::remove_file(dir.join(format!("{} Proxmox.png", icon.id()))).expect("delete");
        assert!(read(&dir) && !known(icon));
        assert_eq!(copies().len(), 4);
        // Something that is no picture is refused with the reason, and leaves nothing behind.
        std::fs::write(&source, "text").expect("write");
        let why = add_file(&source, &svg()).expect_err("refused");
        assert!(why.contains("PNG"), "{why}");
        assert!(add_file(Path::new("/nothing/here.png"), &svg()).is_err());
        assert_eq!(copies().len(), 4);
    }
}
