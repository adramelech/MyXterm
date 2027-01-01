//! Settings → Terminal → Background image (APP-123): a picture of the user's behind the text of the terminals, and a
//! session's own instead of it (Edit session → Terminal).
//!
//! The picture is read, scaled and mixed into the scheme's background once, off the window's thread, and held so close
//! to that background that every text colour keeps its contrast whatever the picture shows ([`Room`]). A pane then draws
//! one textured quad per frame. Panes of production sessions, panes tinted by their environment or with a colour of
//! their own, and high contrast never have it: a picture must not make a PROD pane look like any other.

use gpui::{App, Bounds, Corners, Pixels, RenderImage, Window, point, px, size};
use myxterm_l10n::tr;
use myxterm_preview::{IMAGE_BYTES, Refused, Shown};
use myxterm_terminal::{Palette, contrast_ratio, relative_luminance};
use std::cell::Cell;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The longest side that is kept: more than a pane on a 5K display shows of a mixed-down picture.
const MAX_SIDE: u32 = 2560;
/// A tile smaller than this is repeated inside the picture first, so a one-pixel file can't ask for a million quads.
const MIN_TILE: u32 = 256;

/// Pictures held at once, the ones drawn last: about 15 MB each at most. With more different ones on the screen the
/// others have the plain background.
const MAX_HELD: usize = 9;
/// A picture asked for within this time is on the screen and isn't given up for another one.
const IN_USE: Duration = Duration::from_secs(2);

/// What Settings or a session stores. An empty `file`: no picture.
pub use myxterm_sessions::terminal::{
    Picture as Choice, PictureFit as Fit, PictureStrength as Strength,
};

/// Of the most the scheme leaves room for ([`most`]), in percent.
fn percent(s: Strength) -> u32 {
    match s {
        Strength::Faint => 50,
        Strength::Medium => 75,
        Strength::Strong => 100,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Problem {
    NotFound,
    Unreadable,
    TooLarge,
    NotAnImage,
    /// A session's picture that isn't on this computer (`Picture::is_local`).
    Elsewhere,
}

pub fn problem_text(p: Problem) -> &'static str {
    match p {
        Problem::NotFound => tr!("The image file isn't there. The plain background is used."),
        Problem::Unreadable => {
            tr!("The image file can't be read. The plain background is used.")
        }
        Problem::TooLarge => tr!("This image is too large: 16 MB and 40 megapixels at most."),
        Problem::NotAnImage => {
            tr!("This file isn't a PNG, JPEG, GIF, WebP or BMP image that can be shown.")
        }
        Problem::Elsewhere => {
            tr!("A session's own image must be a file on this computer, not on a network share.")
        }
    }
}

/// How far from the background a pixel may go, as a relative luminance: past it some text would lose its contrast.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Room {
    limit: f64,
    dark: bool,
}

impl Room {
    fn of(p: &Palette) -> Room {
        let bg = relative_luminance(p.background);
        let dark = bg < relative_luminance(p.foreground);
        let need = |c: u32, floor: f64| {
            let now = contrast_ratio(c, p.background);
            // Dim colours are dim on purpose; they keep at least 70 % of what they have.
            if now >= floor { floor } else { now * 0.7 }
        };
        let colours = (p.ansi.iter())
            .chain([&p.black_text, &p.link, &p.cursor, &p.mark_error])
            .map(|&c| (c, need(c, 3.0)))
            .chain([(p.foreground, need(p.foreground, 7.0))]);
        let mut limit = if dark { 1.0f64 } else { 0.0 };
        for (c, need) in colours {
            let l = relative_luminance(c);
            // A colour on the other side of the background (black on a dark one) isn't text a picture could hide more.
            if dark && l > bg {
                limit = limit.min((l + 0.05) / need - 0.05);
            } else if !dark && l < bg {
                limit = limit.max((l + 0.05) * need - 0.05);
            }
        }
        Room {
            limit: if dark { limit.max(bg) } else { limit.min(bg) },
            dark,
        }
    }

    fn holds(self, luminance: f64) -> bool {
        if self.dark {
            luminance <= self.limit
        } else {
            luminance >= self.limit
        }
    }
}

/// How much of the picture may be mixed in, 0 to 1: white (black on a light background) at this share is as far as
/// [`Room`] goes, and no other colour goes further. One share for the whole picture, so its light and dark stay apart.
fn most(palette: &Palette) -> f32 {
    let room = Room::of(palette);
    let bg = channels(palette.background);
    let far = if room.dark { 255.0 } else { 0.0 };
    let holds = |k: f32| {
        let at = bg.map(|b| (b + (far - b) * k).round() as u32);
        room.holds(relative_luminance(at[2] << 16 | at[1] << 8 | at[0]))
    };
    (0..=200)
        .rev()
        .map(|i| i as f32 / 200.0)
        .find(|&k| holds(k))
        .unwrap_or(0.0)
}

/// Blue, green, red.
fn channels(rgb: u32) -> [f32; 3] {
    [rgb & 0xff, (rgb >> 8) & 0xff, (rgb >> 16) & 0xff].map(|c| c as f32)
}

/// `bgra` mixed into the palette's background at `strength`, opaque.
fn mix_down(bgra: &mut [u8], palette: &Palette, strength: Strength) {
    let bg = channels(palette.background);
    let most = most(palette) * percent(strength) as f32 / 100.0;
    for px in bgra.as_chunks_mut::<4>().0 {
        let k = most * f32::from(px[3]) / 255.0;
        for (c, b) in px.iter_mut().zip(bg) {
            *c = (b + (f32::from(*c) - b) * k).round() as u8;
        }
        px[3] = 255;
    }
}

/// The picture as it is in the file, scaled down.
struct Source {
    width: u32,
    height: u32,
    bgra: Vec<u8>,
}

fn load(file: &str) -> Result<Source, Problem> {
    use std::io::Read;
    let path = std::path::Path::new(file);
    let meta = std::fs::metadata(path).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => Problem::NotFound,
        _ => Problem::Unreadable,
    })?;
    if !meta.is_file() {
        return Err(Problem::Unreadable);
    }
    if meta.len() > IMAGE_BYTES {
        return Err(Problem::TooLarge);
    }
    let mut data = Vec::new();
    std::fs::File::open(path)
        .and_then(|f| f.take(IMAGE_BYTES + 1).read_to_end(&mut data))
        .map_err(|_| Problem::Unreadable)?;
    let whole = data.len() as u64 <= IMAGE_BYTES;
    match myxterm_preview::show("", &data, whole) {
        Shown::Picture(p) => {
            let (width, height) = (p.shown_width, p.shown_height);
            let i = image::RgbaImage::from_raw(width, height, p.bgra).ok_or(Problem::NotAnImage)?;
            let long = width.max(height);
            if long <= MAX_SIDE {
                return Ok(Source {
                    width,
                    height,
                    bgra: i.into_raw(),
                });
            }
            let scaled = |v: u32| (v * MAX_SIDE / long).max(1);
            let i = image::imageops::thumbnail(&i, scaled(width), scaled(height));
            Ok(Source {
                width: i.width(),
                height: i.height(),
                bgra: i.into_raw(),
            })
        }
        Shown::BadPicture(Refused::TooLarge) => Err(Problem::TooLarge),
        _ => Err(Problem::NotAnImage),
    }
}

/// `s` ready to draw over `palette`, and its size; a small tile repeated until it is worth a quad.
fn make(s: Source, palette: &Palette, choice: &Choice) -> Option<(image::RgbaImage, (u32, u32))> {
    let mut bgra = s.bgra;
    mix_down(&mut bgra, palette, choice.strength);
    let one = image::RgbaImage::from_raw(s.width, s.height, bgra)?;
    if choice.fit != Fit::Tile || (s.width >= MIN_TILE && s.height >= MIN_TILE) {
        return Some((one, (s.width, s.height)));
    }
    let (w, h) = (
        s.width * MIN_TILE.div_ceil(s.width),
        s.height * MIN_TILE.div_ceil(s.height),
    );
    let all = image::RgbaImage::from_fn(w, h, |x, y| *one.get_pixel(x % s.width, y % s.height));
    Some((all, (w, h)))
}

/// What the ready picture was made for; another one is made when this no longer fits.
#[derive(Clone, Copy, PartialEq)]
struct MadeFor {
    theme: crate::theme::Theme,
    scheme: Option<myxterm_terminal::Scheme>,
    colors: Option<myxterm_terminal::ColorOverrides>,
}

/// A picture ready to draw.
#[derive(Clone)]
pub struct Ready {
    image: Arc<RenderImage>,
    size: (u32, u32),
    fit: Fit,
}

/// One picture: ready, being made, or why it can't be.
struct Slot {
    choice: Choice,
    ready: Option<(MadeFor, Ready)>,
    problem: Option<Problem>,
    /// What the running job makes; a second pane that asks doesn't start another.
    job: Option<(MadeFor, gpui::Task<()>)>,
    /// When something that is drawn last asked for it.
    asked: Cell<Instant>,
}

/// The pictures of this process, shared by all windows and panes.
#[derive(Default)]
pub struct TermPicture {
    /// The one from Settings, for every session without its own.
    common: Choice,
    /// The one from Settings before, drawn until the new one is there.
    before: Option<Choice>,
    slots: Vec<Slot>,
}

impl TermPicture {
    fn slot(&self, choice: &Choice) -> Option<&Slot> {
        self.slots.iter().find(|s| s.choice == *choice)
    }

    fn slot_mut(&mut self, choice: &Choice) -> Option<&mut Slot> {
        self.slots.iter_mut().find(|s| s.choice == *choice)
    }

    fn take(&mut self, choice: &Choice) -> Option<Slot> {
        let i = self.slots.iter().position(|s| s.choice == *choice)?;
        Some(self.slots.swap_remove(i))
    }

    /// The slot to give up for another picture: the one not asked for the longest, never one on the screen.
    fn oldest(&self) -> Option<Choice> {
        (self.slots.iter())
            .filter(|s| s.asked.get().elapsed() >= IN_USE)
            .min_by_key(|s| s.asked.get())
            .map(|s| s.choice.clone())
    }
}

impl gpui::Global for TermPicture {}

/// Lets go of `slot`'s picture and has every window draw without it.
fn drop_slot(slot: Option<Slot>, cx: &mut App) {
    if let Some((_, r)) = slot.and_then(|s| s.ready) {
        cx.drop_image(r.image, None);
        cx.refresh_windows();
    }
}

/// Takes a new choice (Settings, start): the file is read in the background and the panes repaint once it is there.
pub fn set(choice: Choice, cx: &mut App) {
    let t = cx.default_global::<TermPicture>();
    if t.common == choice && t.slot(&choice).is_none_or(|s| s.problem.is_none()) {
        return;
    }
    let shown = [
        Some(std::mem::replace(&mut t.common, choice.clone())),
        t.before.take(),
    ];
    let mut gone = Vec::new();
    // One that couldn't be shown is tried again.
    if t.slot(&choice).is_some_and(|s| s.problem.is_some()) {
        gone.push(t.take(&choice));
    }
    // What is drawn now stays until the new one is there.
    let wait = !choice.file.is_empty() && t.slot(&choice).is_none_or(|s| s.ready.is_none());
    for c in shown.into_iter().flatten().filter(|c| *c != choice) {
        if wait && t.before.is_none() && t.slot(&c).is_some_and(|s| s.ready.is_some()) {
            t.before = Some(c);
        } else {
            gone.push(t.take(&c));
        }
    }
    for slot in gone {
        drop_slot(slot, cx);
    }
    start(choice, cx);
    cx.refresh_windows();
}

/// Why the picture chosen in Settings isn't shown.
pub fn problem(cx: &App) -> Option<Problem> {
    let t = cx.try_global::<TermPicture>()?;
    t.slot(&t.common)?.problem
}

/// Why a session's own picture isn't shown.
pub fn own_problem(choice: &Choice, cx: &App) -> Option<Problem> {
    if choice.file.is_empty() {
        return None;
    }
    if !choice.is_local(cfg!(windows)) {
        return Some(Problem::Elsewhere);
    }
    cx.try_global::<TermPicture>()?.slot(choice)?.problem
}

/// The file may be there now (a session opened or was edited): one that couldn't be shown is tried again.
pub fn retry(choice: &Choice, cx: &mut App) {
    let failed = |t: &TermPicture| t.slot(choice).is_some_and(|s| s.problem.is_some());
    if cx.try_global::<TermPicture>().is_some_and(failed) {
        cx.default_global::<TermPicture>().take(choice);
    }
}

fn made_for(cx: &App) -> MadeFor {
    let look = crate::theme::terminal_look(cx);
    MadeFor {
        theme: crate::theme::theme(),
        scheme: look.scheme,
        colors: look.colors,
    }
}

/// Makes the picture for the look of now, unless there is none to show or no room for it.
fn start(choice: Choice, cx: &mut App) {
    let want = made_for(cx);
    let look = crate::theme::terminal_look(cx);
    let allowed =
        crate::env_tint::allowed(want.theme, look.scheme_for(want.theme).is_high_contrast());
    let palette = look.palette_for(want.theme);
    if choice.file.is_empty() || !allowed {
        return;
    }
    let t = cx.default_global::<TermPicture>();
    let mut given_up = None;
    match t.slot(&choice) {
        Some(s) if s.problem.is_some() || s.job.as_ref().is_some_and(|(f, _)| *f == want) => return,
        Some(s) if s.job.is_none() && s.ready.as_ref().is_some_and(|(f, _)| *f == want) => return,
        Some(_) => {}
        None => {
            if t.slots.len() >= MAX_HELD {
                let Some(old) = t.oldest() else { return };
                given_up = t.take(&old);
            }
            t.slots.push(Slot {
                choice: choice.clone(),
                ready: None,
                problem: None,
                job: None,
                asked: Cell::new(Instant::now()),
            });
        }
    }
    let work = cx.background_executor().spawn({
        let choice = choice.clone();
        async move { make(load(&choice.file)?, &palette, &choice).ok_or(Problem::NotAnImage) }
    });
    let made_from = choice.clone();
    let job = cx.spawn(async move |cx| {
        let done = work.await;
        cx.update(|cx| {
            let t = cx.default_global::<TermPicture>();
            let Some(s) = t.slot_mut(&choice) else {
                return;
            };
            s.job = None;
            let old = s.ready.take();
            match done {
                Ok((image, size)) => {
                    let ready = Ready {
                        image: Arc::new(RenderImage::new([image::Frame::new(image)])),
                        size,
                        fit: choice.fit,
                    };
                    s.ready = Some((want, ready));
                }
                Err(p) => s.problem = Some(p),
            }
            let before = match t.common == choice {
                true => t.before.take().and_then(|b| t.take(&b)),
                false => None,
            };
            if let Some((_, r)) = old {
                cx.drop_image(r.image, None);
            }
            drop_slot(before, cx);
            cx.refresh_windows();
        });
    });
    if let Some(s) = cx.default_global::<TermPicture>().slot_mut(&made_from) {
        s.job = Some((want, job));
    }
    drop_slot(given_up, cx);
}

enum Found {
    Ready(Ready),
    /// Being made, or it can't be.
    Not,
    /// Never asked for, or the theme or the scheme changed since: never drawn over another background than its own.
    Start,
}

/// Asked in every frame, so nothing here allocates.
fn find(t: &TermPicture, choice: &Choice, want: MadeFor) -> Found {
    let Some(s) = t.slot(choice) else {
        return Found::Start;
    };
    s.asked.set(Instant::now());
    match &s.ready {
        Some((f, r)) if *f == want => Found::Ready(r.clone()),
        _ if s.problem.is_some() || s.job.as_ref().is_some_and(|(f, _)| *f == want) => Found::Not,
        _ => Found::Start,
    }
}

/// A session's own picture, or `None` while it is made (the windows repaint then) or can't be.
pub fn own(choice: &Choice, cx: &mut App) -> Option<Ready> {
    if !choice.is_local(cfg!(windows)) {
        return None;
    }
    let want = made_for(cx);
    let found = cx
        .try_global::<TermPicture>()
        .map_or(Found::Start, |t| find(t, choice, want));
    match found {
        Found::Ready(r) => return Some(r),
        Found::Not => {}
        Found::Start => {
            let choice = choice.clone();
            cx.defer(move |cx| start(choice, cx));
        }
    }
    None
}

/// The picture for a pane, if it may have one. `plain`: the pane shows the scheme's own background, and isn't
/// production's. `session`: what its session says; without it, the picture from Settings.
pub fn for_pane(plain: bool, session: Option<&Choice>, cx: &mut App) -> Option<Ready> {
    if !plain {
        return None;
    }
    if let Some(choice) = session {
        return own(choice, cx);
    }
    let want = made_for(cx);
    let t = cx.try_global::<TermPicture>()?;
    if t.common.file.is_empty() {
        return None;
    }
    match find(t, &t.common, want) {
        Found::Ready(r) => Some(r),
        Found::Not => match find(t, t.before.as_ref()?, want) {
            Found::Ready(r) => Some(r),
            _ => None,
        },
        Found::Start => {
            let choice = t.common.clone();
            cx.defer(move |cx| start(choice, cx));
            None
        }
    }
}

#[cfg(test)]
pub fn is_ready(cx: &App) -> bool {
    cx.try_global::<TermPicture>()
        .is_some_and(|t| t.slots.iter().any(|s| s.ready.is_some()))
}

/// Where the pictures go in a pane of `w` × `h`: position and size each, within the pane's own coordinates.
fn places(fit: Fit, (iw, ih): (f32, f32), (w, h): (f32, f32)) -> Vec<(f32, f32, f32, f32)> {
    if iw <= 0.0 || ih <= 0.0 || w <= 0.0 || h <= 0.0 {
        return Vec::new();
    }
    let scaled = |k: f32| {
        let (sw, sh) = (iw * k, ih * k);
        vec![((w - sw) / 2.0, (h - sh) / 2.0, sw, sh)]
    };
    match fit {
        Fit::Cover => scaled((w / iw).max(h / ih)),
        Fit::Contain => scaled((w / iw).min(h / ih)),
        Fit::Tile => {
            let (nx, ny) = ((w / iw).ceil() as usize, (h / ih).ceil() as usize);
            (0..ny)
                .flat_map(|y| (0..nx).map(move |x| (x as f32 * iw, y as f32 * ih, iw, ih)))
                .collect()
        }
    }
}

pub fn paint(r: &Ready, bounds: Bounds<Pixels>, window: &mut Window) {
    let scale = window.scale_factor();
    let (iw, ih) = (r.size.0 as f32 / scale, r.size.1 as f32 / scale);
    let room = (f32::from(bounds.size.width), f32::from(bounds.size.height));
    for (x, y, w, h) in places(r.fit, (iw, ih), room) {
        let at = Bounds::new(
            point(bounds.origin.x + px(x), bounds.origin.y + px(y)),
            size(px(w), px(h)),
        );
        let _ = window.paint_image(bounds, at, Corners::default(), r.image.clone(), 0, false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use myxterm_terminal::Scheme;

    fn schemes() -> impl Iterator<Item = (Scheme, Palette)> {
        Scheme::ALL.iter().map(|s| (*s, s.palette()))
    }

    /// Whatever the picture shows, at full strength: the text keeps its contrast on every pixel of it.
    #[test]
    fn no_pixel_takes_the_texts_contrast() {
        for (scheme, p) in schemes().filter(|(s, _)| !s.is_high_contrast()) {
            let mut bgra = Vec::new();
            for r in (0..=255u8).step_by(51) {
                for g in (0..=255u8).step_by(51) {
                    for b in (0..=255u8).step_by(51) {
                        bgra.extend([b, g, r, 255]);
                    }
                }
            }
            mix_down(&mut bgra, &p, Strength::Strong);
            let mut moved = false;
            for px in bgra.as_chunks::<4>().0 {
                assert_eq!(px[3], 255);
                let c = u32::from(px[2]) << 16 | u32::from(px[1]) << 8 | u32::from(px[0]);
                moved |= c != p.background;
                let before = contrast_ratio(p.foreground, p.background);
                let now = contrast_ratio(p.foreground, c);
                assert!(
                    now >= before.min(7.0) * 0.99,
                    "{scheme:?} {c:06x}: {now:.2}"
                );
                for a in p.ansi {
                    let (before, now) = (contrast_ratio(a, p.background), contrast_ratio(a, c));
                    let dark = relative_luminance(p.background) < relative_luminance(p.foreground);
                    let text = (relative_luminance(a) > relative_luminance(p.background)) == dark;
                    assert!(
                        !text || now >= (before * 0.69).min(2.99),
                        "{scheme:?} {a:06x} on {c:06x}: {before:.2} -> {now:.2}"
                    );
                }
            }
            println!("{scheme:?}: {:.3} of the picture", most(&p));
            assert!(moved && most(&p) >= 0.05, "{scheme:?} has no room");
        }
    }

    #[test]
    fn a_picture_fills_fits_or_repeats() {
        let one = |fit| places(fit, (100.0, 50.0), (200.0, 200.0));
        assert_eq!(one(Fit::Cover), [(-100.0, 0.0, 400.0, 200.0)]);
        assert_eq!(one(Fit::Contain), [(0.0, 50.0, 200.0, 100.0)]);
        assert_eq!(one(Fit::Tile).len(), 8);
        assert!(places(Fit::Tile, (0.0, 0.0), (10.0, 10.0)).is_empty());
        let dot = Source {
            width: 1,
            height: 3,
            bgra: vec![9; 12],
        };
        let c = Choice {
            fit: Fit::Tile,
            ..Choice::default()
        };
        let (_, size) = make(dot, &Palette::default(), &c).expect("made");
        assert_eq!(size, (256, 258), "a tiny tile is repeated in the picture");
    }

    #[test]
    fn a_file_that_is_no_picture_says_so() {
        let d = std::env::temp_dir().join(format!("myxterm-picture-{}", std::process::id()));
        std::fs::create_dir_all(&d).expect("dir");
        let at = |n: &str| d.join(n).to_string_lossy().into_owned();
        assert_eq!(load(&at("none.png")).err(), Some(Problem::NotFound));
        assert_eq!(load(&at("")).err(), Some(Problem::Unreadable));
        std::fs::write(d.join("text.png"), "hello").expect("write");
        assert_eq!(load(&at("text.png")).err(), Some(Problem::NotAnImage));
        let f = std::fs::File::create(d.join("big.png")).expect("create");
        f.set_len(IMAGE_BYTES + 1).expect("sparse");
        assert_eq!(load(&at("big.png")).err(), Some(Problem::TooLarge));
        let _ = std::fs::remove_dir_all(d);
    }

    fn slot(file: usize, ago: u64) -> Slot {
        Slot {
            choice: Choice {
                file: format!("/{file}"),
                ..Choice::default()
            },
            ready: None,
            problem: None,
            job: None,
            asked: Cell::new(Instant::now() - Duration::from_secs(ago)),
        }
    }

    #[test]
    fn only_a_picture_off_the_screen_is_given_up() {
        let mut t = TermPicture {
            slots: vec![slot(1, 0), slot(2, 30), slot(3, 60), slot(4, 1)],
            ..TermPicture::default()
        };
        let first = t.oldest().expect("one is free");
        assert_eq!(first.file, "/3");
        t.take(&first);
        t.take(&t.oldest().expect("another"));
        assert_eq!(t.oldest(), None, "the rest is drawn");
    }

    /// Two sessions with pictures of their own beside the one from Settings; a session without one; one elsewhere.
    #[gpui::test]
    fn a_session_has_its_own_picture(cx: &mut gpui::TestAppContext) {
        cx.executor().allow_parking();
        let dir = std::env::temp_dir().join(format!("myxterm-own-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("folder");
        let file = |name: &str, side: u32| {
            let path = dir.join(name);
            image::RgbaImage::from_pixel(side, side, image::Rgba([9, 9, 200, 255]))
                .save(&path)
                .expect("write");
            Choice {
                file: path.display().to_string(),
                ..Choice::default()
            }
        };
        let (all, a, b) = (file("all.png", 3), file("a.png", 4), file("b.png", 5));
        let side = |session: Option<&Choice>, cx: &mut gpui::TestAppContext| {
            cx.update(|cx| for_pane(true, session, cx));
            cx.run_until_parked();
            cx.update(|cx| for_pane(true, session, cx).map(|r| r.size.0))
        };
        cx.update(|cx| set(all.clone(), cx));
        if !crate::env_tint::allowed(crate::theme::theme(), false) {
            return;
        }
        assert_eq!(side(None, cx), Some(3));
        assert_eq!(side(Some(&a), cx), Some(4));
        assert_eq!(side(Some(&b), cx), Some(5));
        assert_eq!(side(Some(&Choice::default()), cx), None, "none here");
        assert!(
            cx.update(|cx| for_pane(false, Some(&a), cx).is_none()),
            "production"
        );
        let far = Choice {
            file: "//server/share/a.png".into(),
            ..Choice::default()
        };
        assert_eq!(side(Some(&far), cx), None);
        let gone = Choice {
            file: dir.join("gone.png").display().to_string(),
            ..Choice::default()
        };
        assert_eq!(side(Some(&gone), cx), None);
        cx.update(|cx| {
            assert_eq!(own_problem(&far, cx), Some(Problem::Elsewhere));
            assert_eq!(own_problem(&gone, cx), Some(Problem::NotFound));
            assert_eq!(own_problem(&a, cx), None);
        });
        // It is there later: tried again once a session with it is opened.
        std::fs::copy(&b.file, &gone.file).expect("copy");
        cx.update(|cx| retry(&gone, cx));
        assert_eq!(side(Some(&gone), cx), Some(5));
        // Taking away the one from Settings leaves the sessions theirs.
        cx.update(|cx| set(Choice::default(), cx));
        assert_eq!(side(None, cx), None);
        assert_eq!(side(Some(&a), cx), Some(4));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
