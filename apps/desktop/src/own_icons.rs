//! The user's own icons for sessions and folders (SESS-127). A picture file is read once, when the user adds it:
//! MyXterm keeps a small copy (at most 64 x 64, PNG) in the `icons` folder of its data folder, and only that copy is
//! ever drawn. The original may be moved or deleted, and a portable copy takes its icons along.
//!
//! A copy is named `own-<number> <name>.png`. The number is made from the pixels ([`OwnIcon`]), so adding the same
//! picture again gives the same icon, also after it was removed: sessions and folders keep the number.

use crate::list_picker::{ListPicker, PickItem, Removes};
use gpui::{App, AppContext, Entity, RenderImage, SharedString, SvgRenderer, Task};
use image::{ImageFormat, RgbaImage};
use myxterm_l10n::{tr, trn};
use myxterm_sessions::icon::OwnIcon;
use roxmltree::{Document, Node, NodeId, ParsingOptions};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::rc::Rc;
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
    picture: RgbaImage,
    /// The picture as it is drawn, by its size in device pixels.
    drawn: HashMap<u32, Arc<RenderImage>>,
}

impl Own {
    fn new(name: String, picture: RgbaImage) -> Own {
        Own {
            name: name.into(),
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

/// Held while the folder is read or a copy is deleted: what goes isn't taken in again.
static AT_WORK: Mutex<()> = Mutex::new(());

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
    let read = cx.background_spawn(async { folder().is_some_and(|dir| read(&dir)) });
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
    let _alone = AT_WORK.lock().unwrap_or_else(|p| p.into_inner());
    let known: HashSet<OwnIcon> = library().0.keys().copied().collect();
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
            new.push((icon, Own::new(name, picture)));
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
        _ => {
            if let Some(why) = unfit(bytes) {
                return Err(why);
            }
            svg_picture(bytes, svg).ok_or_else(damaged)?
        }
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

/// Why an SVG isn't drawn, if there is a reason. It is looked at as the renderer reads it: usvg's own parser with the same
/// options, so that both see the same names and values.
fn unfit(svg: &[u8]) -> Option<&'static str> {
    let damaged = || tr!("the file is damaged");
    let Ok(text) = std::str::from_utf8(svg) else {
        return Some(damaged());
    };
    // No icon needs one, and a short file could become a huge one.
    if text.contains("<!ENTITY") {
        return Some(tr!(
            "it has XML entities, as files from Adobe Illustrator often do. Save the drawing as a PNG and add that"
        ));
    }
    let options = ParsingOptions {
        allow_dtd: true,
        ..Default::default()
    };
    let Ok(doc) = Document::parse_with_options(text, options) else {
        return Some(damaged());
    };
    // The renderer takes the size of a pattern's tile and the number of a filter's steps as the file says them: a line of
    // text could ask for 400 GB, or for days.
    let dear = |n: Node| matches!(n.tag_name().name(), "pattern" | "filter");
    if let Some(why) = doc.descendants().find_map(refers_outside) {
        Some(why)
    } else if doc.descendants().any(dear) {
        Some(tr!(
            "it uses a pattern or a filter, which an icon can't have"
        ))
    } else if never_ends(&doc) {
        Some(tr!(
            "parts of it use each other in a circle or far too often. Save the drawing as a PNG and add that"
        ))
    } else {
        None
    }
}

/// What `n` refers to outside the drawing (`href="logo.png"`): the renderer would open the files that an `<image>` names,
/// `#/../logo.png` among them. For the others `#...` is a part of the drawing. Where a link (`<a>`) leads is left alone: the
/// renderer takes it for a group.
fn refers_outside(n: Node) -> Option<&'static str> {
    let element = n.tag_name().name();
    let sheet = n.pi().is_some_and(|pi| pi.target == "xml-stylesheet");
    if element == "a" || !(n.is_element() || sheet) {
        return None;
    }
    let mut to = (n.attributes().filter(|a| a.name() == "href"))
        .map(|a| a.value())
        .filter(|to| {
            let inside = to.trim_start().starts_with('#') && element != "image";
            !to.is_empty() && !inside
        });
    let to = match sheet {
        true => "",
        false => to.next()?.trim_start(),
    };
    let begins = |with: &str| {
        to.get(..with.len())
            .is_some_and(|t| t.eq_ignore_ascii_case(with))
    };
    Some(if begins("data:") {
        tr!("it has another picture embedded in it. Save the drawing as a PNG and add that")
    } else if ["http:", "https:", "//"].into_iter().any(begins) {
        tr!("it needs something from a web address. Save the drawing as a PNG and add that")
    } else {
        tr!(
            "it needs another file, for example a picture beside it. Save the drawing as a PNG and add that"
        )
    })
}

/// Whether a part of the drawing leads back to itself, by what it contains and what it refers to, or is drawn more than
/// 200,000 times: twenty masks that use the next one twice are enough for that. The renderer finds only short circles, and
/// follows the rest until the memory is full. The rules of a style sheet count for every element that has one of their
/// names, which can be a few too many.
fn never_ends(doc: &Document) -> bool {
    const MOST: usize = 200_000;
    #[derive(Clone, Copy, PartialEq, Eq, Hash)]
    enum Part<'a> {
        Element(NodeId),
        /// What a `href` leads to.
        Id(&'a str),
        /// What a `url()` leads to: not to a shape, which can have the same id.
        Url(&'a str),
        /// A name in the selector of a style: an element (' '), a class ('.') or an id ('#').
        Style(char, &'a str),
        /// A rule of a style sheet, by its place in the memory.
        Rule(*const u8),
    }
    const ALL: Part = Part::Style('*', "");
    let styles = doc.descendants().filter(|n| n.tag_name().name() == "style");
    let sheets: Vec<String> = styles
        .filter_map(|n| Some(without_comments(n.text()?)))
        .collect();
    let mut leads: HashMap<Part, Vec<Part>> = HashMap::new();
    let mut add = |from, to| leads.entry(from).or_default().push(to);
    // Animations aren't drawn, and may name the part that they are in.
    let drawn = |n: &Node| {
        let name = n.tag_name().name();
        n.is_element() && name != "set" && !name.starts_with("animate")
    };
    for n in doc.descendants().filter(drawn) {
        let (me, element) = (Part::Element(n.id()), n.tag_name().name());
        add(me, ALL);
        add(me, Part::Style(' ', element));
        for child in n.children().filter(drawn) {
            add(me, Part::Element(child.id()));
        }
        for a in n.attributes() {
            let value = a.value();
            if takes_over(a.name(), value) || a.name() == "style" && rules_take_over(value) {
                return true;
            }
            match a.name() {
                "id" => {
                    add(Part::Id(value), me);
                    add(me, Part::Style('#', value));
                    if matches!(
                        element,
                        "linearGradient" | "radialGradient" | "clipPath" | "mask" | "marker"
                    ) {
                        add(Part::Url(value), me);
                    }
                }
                "class" => {
                    let classes = value.split_ascii_whitespace();
                    classes.for_each(|c| add(me, Part::Style('.', c)));
                }
                "href" if element == "a" => {}
                "href" => {
                    if let Some(id) = value.trim_start().strip_prefix('#') {
                        add(me, Part::Id(id.split(' ').next().unwrap_or(id)));
                    }
                }
                _ => urls(value).for_each(|id| add(me, Part::Url(id))),
            }
        }
    }
    for rule in sheets.iter().flat_map(|sheet| sheet.split('}')) {
        if rules_take_over(rule) {
            return true;
        }
        let its = Part::Rule(rule.as_ptr());
        urls(rule).for_each(|id| add(its, Part::Url(id)));
        let selector = rule.rsplit_once('{').map_or("*", |(s, _)| s);
        // For every element, as far as this can tell.
        if selector.contains(['*', '[', '\\']) {
            add(ALL, its);
            continue;
        }
        // Every character that isn't ASCII belongs to a name.
        let end = |c: char| c.is_ascii() && !(c.is_ascii_alphanumeric() || "-_".contains(c));
        let mut kind = ' ';
        for name in selector.split_inclusive(end) {
            let next = name.chars().next_back().filter(|c| end(*c));
            add(Part::Style(kind, name.trim_end_matches(end)), its);
            kind = next.filter(|c| ".#".contains(*c)).unwrap_or(' ');
        }
    }
    // Takes away what nothing leads to, again and again, and counts the ways to the rest: a circle stays.
    let mut to: HashMap<Part, (usize, usize)> = HashMap::new();
    for part in leads.values().flatten() {
        to.entry(*part).or_default().0 += 1;
    }
    let mut free: Vec<Part> = leads
        .keys()
        .filter(|p| !to.contains_key(p))
        .copied()
        .collect();
    while let Some(part) = free.pop() {
        let ways = to.get(&part).map_or(1, |(_, ways)| *ways);
        if ways > MOST {
            return true;
        }
        for next in leads.remove(&part).into_iter().flatten() {
            let (left, sum) = to.entry(next).or_default();
            (*left, *sum) = (*left - 1, sum.saturating_add(ways));
            if *left == 0 {
                free.push(next);
            }
        }
    }
    !leads.is_empty()
}

/// Whether a clip path, a mask or a marker is taken from the element around this one. No drawing program writes that.
fn takes_over(name: &str, value: &str) -> bool {
    let name = name.trim();
    let its = matches!(name, "clip-path" | "mask") || name.starts_with("marker");
    its && value.trim_start().starts_with("inherit")
}

/// The same for the declarations of a style.
fn rules_take_over(style: &str) -> bool {
    style
        .split(['{', ';'])
        .filter_map(|d| d.split_once(':'))
        .any(|(name, value)| takes_over(name, value))
}

fn without_comments(css: &str) -> String {
    let mut parts = css.split("/*");
    let first = parts.next().unwrap_or_default();
    let rest = parts.filter_map(|p| Some(p.split_once("*/")?.1));
    first.to_string() + &rest.collect::<String>()
}

/// The ids in the `url(#id)`s of an attribute or a style, as the renderer takes them: in quotes also with spaces.
fn urls(text: &str) -> impl Iterator<Item = &str> {
    text.match_indices("url(").filter_map(|(i, url)| {
        let t = text[i + url.len()..].trim_start();
        let quote = t.chars().next().filter(|c| "'\"".contains(*c));
        let id = t.trim_start_matches(['\'', '"']).trim_start();
        let id = id.strip_prefix('#')?;
        match quote {
            Some(quote) => id.split(quote).next().map(str::trim_end),
            None => id.split([' ', ')']).next(),
        }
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
        return Ok(icon);
    }
    if count >= MAX_ICONS {
        return Err(failed(tr!("there are 1000 icons already").into()));
    }
    write_copy(&dir, icon, &name, &picture).map_err(unreadable)?;
    library().0.insert(icon, Own::new(name, picture));
    Ok(icon)
}

/// Writes the copy in one step: a half written file never has an icon's name.
fn write_copy(dir: &Path, icon: OwnIcon, name: &str, picture: &RgbaImage) -> std::io::Result<()> {
    let mut png = Cursor::new(Vec::new());
    picture
        .write_to(&mut png, ImageFormat::Png)
        .map_err(std::io::Error::other)?;
    std::fs::create_dir_all(dir)?;
    let id = icon.id();
    let copy = dir.join(format!("{} {name}", id).trim_end().to_string() + ".png");
    let part = dir.join(format!("{id}.{}.part", std::process::id()));
    let written =
        std::fs::write(&part, png.into_inner()).and_then(|()| std::fs::rename(&part, &copy));
    if written.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    written
}

/// Deletes MyXterm's copy of `icon`. The picture it was made from isn't touched. Blocking.
fn remove(icon: OwnIcon) -> Result<(), String> {
    let _alone = AT_WORK.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(dir) = folder() {
        delete_copies(&dir, icon).map_err(|e| tr!("Can't remove the icon: {why}.", why = e))?;
    }
    library().0.remove(&icon);
    Ok(())
}

/// Deletes what [`read`] takes for `icon` in `dir`, by the number in the file's name (two files can have it), and only plain
/// files: no link and no folder. What is gone already, perhaps by another MyXterm, is fine.
fn delete_copies(dir: &Path, icon: OwnIcon) -> std::io::Result<()> {
    let gone_is_fine = |done: std::io::Result<()>| match done {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        done => done,
    };
    let delete = |e: std::fs::DirEntry| {
        let name = e.file_name();
        let its = name.to_str().and_then(parse_file_name);
        if its.is_some_and(|(i, _)| i == icon) && e.file_type()?.is_file() {
            std::fs::remove_file(e.path())?;
        }
        Ok(())
    };
    gone_is_fine(
        std::fs::read_dir(dir)
            .and_then(|mut files| files.try_for_each(|e| gone_is_fine(e.and_then(delete)))),
    )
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
        name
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
            Some((name.to_lowercase(), row(i.id().into(), name, i.into())))
        })
        .collect();
    own.sort_by(|a, b| (&a.0, &a.1.id).cmp(&(&b.0, &b.1.id)));
    items.extend(own.into_iter().map(|(_, item)| item));
    items
}

/// How many sessions and how many folders have an icon.
pub type Uses = Rc<dyn Fn(OwnIcon, &App) -> (usize, usize)>;

/// Tells the user why something failed when the list is closed already.
pub type Failed = Rc<dyn Fn(String, &mut App)>;

/// What is asked before `icon` goes: who has it, and what they show then.
fn question(icon: OwnIcon, (sessions, folders): (usize, usize)) -> SharedString {
    let mut uses = Vec::new();
    if sessions > 0 {
        uses.push(trn!(
            ctx = "count of sessions",
            n = sessions,
            one = "{n} session",
            other = "{n} sessions"
        ));
    }
    if folders > 0 {
        uses.push(trn!(
            ctx = "count of folders",
            n = folders,
            one = "{n} folder",
            other = "{n} folders"
        ));
    }
    let used = if uses.is_empty() {
        tr!("No session or folder has it.").to_string()
    } else {
        tr!(
            "In use: {uses}. The usual icon takes its place there.",
            uses = uses.join(", ")
        )
    };
    let name = name(icon).unwrap_or_default();
    let ask = tr!("Remove \u{201c}{name}\u{201d} from the list?", name = name);
    let back = tr!("To have it back, add the same picture again.");
    format!("{ask} {used} {back}").into()
}

/// The list "Icon": the built-in icons in `items`, and the user's own.
pub fn picker(
    items: Vec<PickItem>,
    current: String,
    uses: Uses,
    cx: &mut App,
) -> Entity<ListPicker> {
    let name = tr!(ctx = "list name", "Icon");
    let picker = cx.new(|cx| {
        let items = with_own(items.clone());
        let mut picker = ListPicker::new(name, items, current.into(), true, cx);
        picker.set_removes(Removes {
            can: |id| OwnIcon::parse(id).is_some(),
            ask: Rc::new(move |id, cx| {
                let icon = OwnIcon::parse(id);
                icon.map_or_else(Default::default, |i| question(i, uses(i, cx)))
            }),
        });
        picker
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

/// Removes the own icon `id`, in the background, and then its row from the list. If that didn't work the list says why, or
/// `failed` does when it is closed by then.
pub fn remove_from(picker: &Entity<ListPicker>, id: &str, failed: Failed, cx: &mut App) {
    let Some(icon) = OwnIcon::parse(id) else {
        return;
    };
    let list = picker.downgrade();
    let removed = cx.background_spawn(async move { remove(icon) });
    cx.spawn(async move |cx| {
        let removed = removed.await;
        cx.update(|cx| {
            match (removed, list.upgrade()) {
                (Ok(()), list) => {
                    list.inspect(|p| p.update(cx, |p, cx| p.drop_row(&icon.id(), cx)));
                }
                (Err(why), Some(list)) => {
                    list.update(cx, |p, cx| p.set_status(Some(why.into()), cx));
                }
                (Err(why), None) => failed(why, cx),
            }
            cx.refresh_windows();
        });
    })
    .detach();
}

/// The system's file dialog, then the chosen picture as an icon. `None`: nothing was chosen.
pub fn choose(cx: &mut App) -> Task<Option<Result<OwnIcon, String>>> {
    let chosen = crate::system_dialog::open_paths(
        gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(tr!("Use as icon").into()),
        },
        cx,
    );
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

    /// The renderer opens the pictures that an SVG names by their path: none of those is taken, and the reason says what it
    /// was.
    #[test]
    fn an_svg_is_refused_that_refers_to_a_file() {
        let of = |inside: &str| {
            let svg_text = format!(
                r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink"
                xmlns:s="http://www.w3.org/2000/svg" xmlns:i="http://ns.adobe.com/AdobeIllustrator/10.0/"
                viewBox="0 0 10 10"><rect width="5" height="5" fill="#c81e28"/>{inside}</svg>"##
            );
            picture(svg_text.as_bytes(), &svg()).map(|_| ())
        };
        assert_eq!(of("<text>no href here</text>"), Ok(()));
        assert_eq!(
            of(r##"<g id="a"/><use href="#a"/><use xlink:href='#a'/>"##),
            Ok(())
        );
        // Names in every script are parts of the drawing, and an empty one leads nowhere.
        for inner in [
            r##"<g id="Fläche"/><use href="#Fläche"/>"##,
            r##"<g id="Фон 1"/><use xlink:href=" #Фон 1"/>"##,
            r##"<use href="#(1)"/>"##,
            r#"<use href=""/>"#,
            r#"<image width="9" height="9" href=""/>"#,
        ] {
            assert_eq!(of(inner), Ok(()), "{inner}");
        }
        let (file, web, inside) = ("another file", "a web address", "embedded");
        for (outside, what) in [
            (r#"<image href="/etc/logo.png"/>"#, file),
            (r##"<image href="#/../../logo.png"/>"##, file),
            (r##"<image href="#logo"/>"##, file),
            (r#"<?xml-stylesheet href="style.css"?>"#, file),
            (r##"<image href='#a"/../logo.png'/>"##, file),
            (r##"<image href="#..\\logo.png"/>"##, file),
            (r#"<image xlink:href = 'logo.png'/>"#, file),
            (r#"<image href="&#47;etc/logo.png"/>"#, file),
            (r#"<use href="other.svg#a"/>"#, file),
            (r#"<image href="https://192.0.2.1/logo.png"/>"#, web),
            (r#"<image href=" HTTP://192.0.2.1/logo.png"/>"#, web),
            (r#"<image href="//192.0.2.1/logo.png"/>"#, web),
            (r#"<image href="data:image/png;base64,AAAA"/>"#, inside),
        ] {
            let why = of(outside).expect_err(outside);
            assert!(why.contains(what), "{outside}: {why}");
            assert!(why.contains("PNG"), "what helps: {why}");
        }
        let entity =
            br#"<!DOCTYPE svg [<!ENTITY x "a">]><svg xmlns="http://www.w3.org/2000/svg"/>"#;
        let why = picture(entity, &svg()).expect_err("an entity");
        assert!(why.contains("Illustrator") && why.contains("PNG"), "{why}");
    }

    /// The renderer takes an `<a>` for a group and never looks at where it leads. What else is in it, or looks like it, is
    /// refused as everywhere.
    #[test]
    fn a_link_in_an_svg_is_no_reason_to_refuse_it() {
        let dir = std::env::temp_dir().join(format!("myxterm-svg-link-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("folder");
        std::fs::write(dir.join("logo.png"), bytes("logo.png", 8, 8, RED.0)).expect("write");
        let logo = dir.join("logo.png").to_string_lossy().replace('\\', "/");
        let of = |inside: &str| {
            let text = format!(
                r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink"
                xmlns:s="http://www.w3.org/2000/svg" viewBox="0 0 10 10">{}</svg>"##,
                inside.replace("LOGO", &logo)
            );
            picture(text.as_bytes(), &svg()).map(|_| ())
        };
        let square = r##"<rect width="9" height="9" fill="#c81e28"/>"##;
        for link in [
            r#"<a href="https://192.0.2.1/">"#,
            r#"<a target="_blank" xlink:href='https://192.0.2.1/?a=1'>"#,
            r#"<a href="LOGO">"#,
        ] {
            assert_eq!(of(&format!("{link}{square}</a>")), Ok(()), "{link}");
        }
        let s = r#"<s:a href="https://192.0.2.1/">"#;
        assert_eq!(of(&format!("{s}{square}</s:a>")), Ok(()));
        for odd in [
            r#"<a href="https://192.0.2.1/"><image width="9" height="9" href="LOGO"/></a>"#,
            r#"<animate href="LOGO"/>"#,
            r#"<image width="9" height="9" id="<a " href="LOGO"/>"#,
            r#"<image width="9" height="9" id='<a x="' href="LOGO"/>"#,
            r#"<image <a href="LOGO"/>"#,
            r#"<image <!--<a --> width="9" height="9" href="LOGO"/>"#,
            r#"<image width="9" height="9" id="&lt;a " href="LOGO"/>"#,
            // Names that XML reads in another way than one would think: U+1680 is a space and a letter of a name.
            "<a\u{1680}:image xmlns:a\u{1680}=\"http://www.w3.org/2000/svg\" width=\"9\" height=\"9\" href=\"LOGO\"/>",
            "<\u{1680}a:image xmlns:\u{1680}a=\"http://www.w3.org/2000/svg\" width=\"9\" height=\"9\" href=\"LOGO\"/>",
            "<a\u{1680}image width=\"9\" height=\"9\" href=\"LOGO\"/>",
            "<a\u{b}:image xmlns:a=\"http://www.w3.org/2000/svg\" width=\"9\" height=\"9\" href=\"LOGO\"/>",
            "<image\u{85}width=\"9\" height=\"9\" href=\"LOGO\"/>",
            r#"<s:a:image width="9" height="9" href="LOGO"/>"#,
            r#"<a:image xmlns:a="http://www.w3.org/2000/svg" width="9" height="9" href="LOGO"/>"#,
            r#"<image xmlns:a="http://www.w3.org/1999/xlink" width="9" height="9" a:href="LOGO"/>"#,
        ] {
            assert!(of(&format!("{odd}{square}")).is_err(), "{odd}");
        }
        std::fs::remove_dir_all(&dir).expect("remove");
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
            format!(
                "<a\u{1680}:pattern xmlns:a\u{1680}='http://www.w3.org/2000/svg' id='a' {tile}</a\u{1680}:pattern>"
            ),
            "<a\u{1680}:filter xmlns:a\u{1680}='http://www.w3.org/2000/svg' id='a'/>".to_string(),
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

    /// The renderer follows a circle of gradients for ever, and one of clip paths or masks until the program ends. Drawings
    /// as Illustrator, Sketch and Figma write them have none.
    #[test]
    fn an_svg_that_never_ends_is_refused() {
        let of = |inside: &str| {
            let text = format!(
                r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink"
                id="Layer_1" viewBox="0 0 10 10">{}</svg>"##,
                inside.replace("RECT", r##"rect width="9" height="9" fill="#c81e28""##)
            );
            picture_apart(text.as_bytes(), &svg()).map(|_| ())
        };
        let shape = "<RECT/>";
        for circle in [
            // The one that is used is no part of the circle.
            r##"<linearGradient id="g" href="#x"/><linearGradient id="x" href="#y"/>
                <linearGradient id="y" href="#x"/><rect width="9" height="9" fill="url(#g)"/>"##,
            r##"<radialGradient id="x" xlink:href=" #x"/>"##,
            r##"<clipPath id="a" clip-path="url(#b)"><RECT/></clipPath><clipPath id="b"
                clip-path="url( '#c' )"><RECT/></clipPath><clipPath id="c" clip-path='url("#a")'><RECT/></clipPath>
                <RECT clip-path="url(#a)"/>"##,
            r##"<mask id="a"><RECT mask="url(#b)"/></mask><mask id="b"><g><RECT style="mask:url(#c)"/></g></mask>
                <mask id="c"><RECT mask="url(#a)"/></mask><RECT mask="url(#a)"/>"##,
            r##"<style>/* a comment */ .p{clip-path:url(#b)} .q,.s{clip-path:url(#c)} #c{clip-path:url(#a)}</style>
                <clipPath id="a" class="n p"><RECT/></clipPath><clipPath id="b" class="q"><RECT/></clipPath>
                <clipPath id="c"><RECT/></clipPath><RECT clip-path="url(#a)"/>"##,
            // Odd names: with a space and a bracket in quotes, with a line's end, and with a space for Rust only.
            r##"<clipPath id="a (1)" clip-path="url('#b')"><RECT/></clipPath><clipPath id="b"
                clip-path="url(&quot;#c&#10;&quot;)"><RECT/></clipPath><clipPath id="c" clip-path="url( '#a (1) ')">
                <RECT/></clipPath><RECT clip-path="url('#a (1)')"/>"##,
            "<style>.a\u{1680}b{clip-path:url(#a)}</style><clipPath id='a' class='a\u{1680}b'><RECT/></clipPath>",
            "<style>#a\u{1680}b{clip-path:url(#a\u{1680}b)}</style><clipPath id='a\u{1680}b'><RECT/></clipPath>",
            // What is taken from the element around it would not be seen here.
            r##"<mask id="a"><RECT mask="inherit"/></mask>"##,
            r##"<g style="fill:none; clip-path : inherit"/>"##,
            r##"<style>.p{marker-end:inherit}</style>"##,
            r##"<clipPath id="url(#b" clip-path="url('#url(#b')"><RECT/></clipPath>"##,
            r##"<style>*{clip-path:url(#a)}</style><clipPath id="a"><RECT/></clipPath>"##,
            r##"<style>.p{fill:none;/*}*/clip-path:url(#a)}</style><clipPath id="a" class="p"><RECT/></clipPath>"##,
        ] {
            let why = of(&format!("{circle}{shape}")).expect_err(circle);
            assert!(
                why.contains("in a circle") && why.contains("PNG"),
                "{circle}: {why}"
            );
        }
        // No circle, but each mask is drawn twice for each one before it. Few of them are a drawing.
        let masks = |n: usize| {
            let one = |i| {
                let next = format!(r##"<RECT mask="url(#m{})"/>"##, i + 1);
                format!(r##"<mask id="m{i}">{next}{next}</mask>"##)
            };
            let all: String = (0..n).map(one).collect();
            of(&format!(
                r##"{all}<mask id="m{n}">{shape}</mask><RECT mask="url(#m0)"/>{shape}"##
            ))
        };
        assert_eq!(masks(6), Ok(()));
        assert!(masks(40).expect_err("too many").contains("far too often"));
        // The check itself has an end, too: a rule with as many names as references.
        let (names, urls) = (".a,".repeat(100_000), "url(#b)".repeat(80_000));
        let start = std::time::Instant::now();
        let rule = format!("<style>{names}b{{fill:{urls}}}</style>{shape}");
        assert!(of(&rule).is_err(), "it counts as too often");
        assert!(start.elapsed().as_secs() < 20, "{:?}", start.elapsed());
        for drawing in [
            // A shape and its gradient have one id, and names of elements, classes and ids are the same.
            r##"<linearGradient id="a"><stop stop-color="#c81e28"/></linearGradient>
                <path id="a" d="M0 0h9v9z" fill="url(#a)"/>"##,
            r##"<style>.a{fill:url(#a)} #b{fill:url(#c)} stop{stroke:url(#d)}</style><linearGradient id="a"/>
                <linearGradient id="c" class="b"/><linearGradient id="d" class="stop"/><RECT class="a" id="b"/>"##,
            r##"<style>/** All of it * by hand */ .p{fill:url(#g)}</style>
                <linearGradient id="g"><stop stop-color="#c81e28"/></linearGradient><RECT class="p"/>"##,
            r##"<style>/* Generator */ .cls-1{fill:none;}.cls-10{clip-path:url(#clip-path);}
                .cls-2{fill:url(#linear-gradient);}</style><defs><clipPath id="clip-path"><RECT class="cls-1"/></clipPath>
                <linearGradient id="linear-gradient"><stop stop-color="#c81e28"/></linearGradient>
                <linearGradient id="linear-gradient-2" xlink:href="#linear-gradient"/></defs>
                <g class="cls-10"><RECT class="cls-2"/></g>"##,
            r##"<defs><RECT id="SVGID_1_"/></defs><clipPath id="SVGID_2_"><use xlink:href="#SVGID_1_"/></clipPath>
                <g style="clip-path:url(#SVGID_2_);"><RECT/></g>"##,
            r##"<g clip-path="url(#clip0)" mask="url(#m)"><RECT/></g><mask id="m"><rect width="9" height="9" fill="url(#p)"/></mask><defs>
                <linearGradient id="p"><stop stop-color="#fff"/></linearGradient><clipPath id="clip0"><RECT/>
                </clipPath></defs>"##,
            r##"<rect width="9" height="9" id="r"><animate xlink:href="#r" attributeName="x"/></rect>"##,
            r##"<a id="top" href="#top"><RECT/></a>"##,
        ] {
            assert_eq!(of(&format!("{drawing}{shape}")), Ok(()), "{drawing}");
        }
    }

    /// The check reads an SVG with the parser that the renderer has. Another version could read a name in another way.
    #[test]
    fn the_check_and_the_renderer_have_one_parser() {
        let lock = include_str!("../../../Cargo.lock").replace("\r\n", "\n");
        let parser = |of: &str| -> Vec<String> {
            let of = format!("name = \"{of}\"\n");
            let packages = lock.split("[[package]]\n").filter(|p| p.starts_with(&of));
            packages
                .flat_map(str::lines)
                .filter(|l| l.trim_start().starts_with("\"roxmltree"))
                .map(str::to_string)
                .collect()
        };
        let (ours, renderer) = (parser("myxterm-desktop"), parser("usvg"));
        assert!(
            ours.len() == 1 && ours == renderer,
            "set roxmltree in apps/desktop/Cargo.toml to the version usvg uses: {ours:?}, usvg {renderer:?}"
        );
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
        // Windows and macOS don't tell the last one from the first above: it can't be tried with files there.
        for other in [
            "icon.png",
            "own-abc.png",
            "own-0000000000000abc.12.part",
            "OWN-0000000000000ABC my icon.png",
        ] {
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
        // Removed: only its own copies go, also a second one under another name (another MyXterm added it at the same time).
        let id = icon.id();
        let second = dir.join(format!("{id} other.png"));
        std::fs::copy(dir.join(format!("{id} Proxmox.png")), &second).expect("copy");
        let others = [
            "notes.md".to_string(),
            format!("{id}.12.part"),
            format!("{id}x.png"),
            format!("{id} Proxmox.png.bak"),
            format!("x{id}.png"),
        ];
        for name in &others {
            std::fs::write(dir.join(name), "mine").expect("write");
        }
        std::fs::create_dir(dir.join(format!("{id} folder.png"))).expect("folder");
        let kept = dir.with_file_name("kept.png");
        std::fs::write(&kept, "outside").expect("write");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&kept, dir.join(format!("{id} link.png"))).expect("link");
        let before = copies();
        assert_eq!(remove(icon), Ok(()));
        assert!(!known(icon) && drawn(icon, 16).is_none());
        let gone: Vec<String> = [" Proxmox.png", " other.png"]
            .map(|n| id.clone() + n)
            .into();
        let mut left = before;
        left.retain(|name| !gone.contains(name));
        assert_eq!(copies(), left);
        assert_eq!(std::fs::read(&kept).expect("kept"), b"outside");
        assert!(!read(&dir) && !known(icon), "it doesn't come back");
        assert_eq!(remove(icon), Ok(()), "gone already");
        // The same picture brings the same icon back.
        assert_eq!(add_file(&again, &svg()), Ok(icon));
        for name in &others {
            std::fs::remove_file(dir.join(name)).expect("remove");
        }
        std::fs::remove_dir(dir.join(format!("{id} folder.png"))).expect("remove");
        #[cfg(unix)]
        std::fs::remove_file(dir.join(format!("{id} link.png"))).expect("remove");
        std::fs::write(dir.join("notes.md"), "mine").expect("write");
        std::fs::rename(
            dir.join(format!("{id} other.png")),
            dir.join(format!("{id} Proxmox.png")),
        )
        .expect("as before");
        // A folder that lets nothing be deleted: the reason, and the icon stays.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |m| std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(m));
            mode(0o500).expect("locked");
            // Nothing is locked for root.
            if std::fs::write(dir.join("probe"), "").is_err() {
                let why = remove(icon).expect_err("locked");
                assert!(why.starts_with("Can't remove the icon"), "{why}");
                assert!(known(icon));
            }
            mode(0o700).expect("open again");
            let _ = std::fs::remove_file(dir.join("probe"));
        }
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
        // Without the folder there is nothing to remove.
        std::fs::remove_dir_all(&dir).expect("remove");
        assert_eq!(remove(icon), Ok(()));
    }

    #[test]
    fn the_question_says_who_has_the_icon() {
        let of = |sessions, folders| question(OwnIcon(1), (sessions, folders)).to_string();
        assert!(of(0, 0).contains("No session or folder has it."));
        assert!(of(1, 0).contains("In use: 1 session. The usual icon"));
        assert!(of(0, 2).contains("In use: 2 folders. The usual icon"));
        assert!(of(3, 1).contains("In use: 3 sessions, 1 folder. The usual icon"));
        assert!(of(3, 1).ends_with("add the same picture again."));
    }
}
