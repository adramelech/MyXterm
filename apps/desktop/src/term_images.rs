//! Pictures that programs show in the terminal (TERM-116): from `myxterm_terminal::pictures` to the graphics card.

use crate::app_settings::TermPictures;
use crate::line_times::Cells;
use gpui::{App, Bounds, Context, Corners, Pixels, RenderImage, Window, point, px, size};
use myxterm_terminal::Snapshot;
use myxterm_terminal::pictures::{Picture, Shown};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Weak};

static WHERE: AtomicU8 = AtomicU8::new(0);

pub(crate) fn set(choice: TermPictures) {
    let i = TermPictures::ALL.iter().position(|c| *c == choice);
    WHERE.store(i.unwrap_or(0) as u8, Ordering::Relaxed);
}

/// Whether a pane shows pictures.
pub(crate) fn wanted(prod: bool) -> bool {
    let i = usize::from(WHERE.load(Ordering::Relaxed));
    TermPictures::ALL.get(i).is_some_and(|c| c.shows(prod))
}

/// The pictures of one pane that are on the graphics card, for as long as its session has them.
#[derive(Default)]
pub(crate) struct Ready {
    all: Vec<(Weak<Picture>, u64, Arc<RenderImage>)>,
    released: bool,
}

/// What this frame needs, for its paint.
pub(crate) type Frame = Vec<(u64, Arc<RenderImage>)>;

impl Ready {
    /// Brings the pictures in view to the card and drops those the session gave up.
    fn frame(&mut self, shown: &[Shown], cx: &mut App) -> Frame {
        self.all.retain(|(held, _, image)| {
            let stays = held.strong_count() > 0;
            if !stays {
                cx.drop_image(image.clone(), None);
            }
            stays
        });
        for s in shown {
            let id = s.picture.id;
            if self.all.iter().any(|a| a.1 == id) {
                continue;
            }
            let dots = s.picture.take_dots();
            // Gone to another view of the same session: nothing to draw.
            let Some(image) = image::RgbaImage::from_raw(s.picture.width, s.picture.height, dots)
            else {
                continue;
            };
            let image = Arc::new(RenderImage::new([image::Frame::new(image)]));
            self.all.push((Arc::downgrade(&s.picture), id, image));
        }
        (self.all.iter())
            .filter(|a| shown.iter().any(|s| s.picture.id == a.1))
            .map(|a| (a.1, a.2.clone()))
            .collect()
    }

    fn release(&mut self, cx: &mut App) {
        for (_, _, image) in self.all.drain(..) {
            cx.drop_image(image, None);
        }
    }
}

impl super::TerminalView {
    /// With a new session, when it turns PROD or no longer is, and before each frame for the setting: a pane in the back
    /// has to know, too.
    pub(super) fn apply_pictures(&mut self) {
        self.session.set_pictures(wanted(self.link.prod()));
    }

    pub(super) fn pictures_of(&mut self, snapshot: &Snapshot, cx: &mut Context<Self>) -> Frame {
        if snapshot.pictures.is_empty() && self.images.all.is_empty() {
            return Frame::new();
        }
        if !self.images.released {
            self.images.released = true;
            cx.on_release(|v, cx| v.images.release(cx)).detach();
        }
        self.images.frame(&snapshot.pictures, cx)
    }
}

/// Where a picture of `cells_of` cells lies whose row `first` is at (`col`, `row`) with `rows` rows there: these rows, and
/// the whole of it.
fn place(
    cells_of: (f32, f32),
    (col, row): (u16, u16),
    (first, rows): (u16, u16),
    cells: &Cells,
    right: Pixels,
) -> (Bounds<Pixels>, Bounds<Pixels>) {
    let there = point(
        cells.origin.x + cells.width * f32::from(col),
        cells.origin.y + cells.height * f32::from(row),
    );
    let whole = Bounds::new(
        point(there.x, there.y - cells.height * f32::from(first)),
        size(cells.width * cells_of.0, cells.height * cells_of.1),
    );
    let rows = Bounds::new(
        there,
        size(
            whole.size.width.min(right - there.x).max(px(0.0)),
            cells.height * f32::from(rows),
        ),
    );
    (rows, whole)
}

/// Beneath the text: what is written over a picture stays readable.
pub(crate) fn paint(frame: &Frame, snap: &Snapshot, cells: &Cells, window: &mut Window) {
    let right = cells.origin.x + cells.width * f32::from(snap.cols);
    for s in &snap.pictures {
        // One that came with a resize in this very frame is drawn in the next.
        let Some((_, image)) = frame.iter().find(|f| f.0 == s.picture.id) else {
            continue;
        };
        let (rows, whole) = place(s.size, (s.col, s.row), (s.first, s.rows), cells, right);
        let _ = window.paint_image(rows, whole, Corners::default(), image.clone(), 0, false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The part of a picture whose first rows are above the screen: the whole lies higher, only the rest is painted, and
    /// nothing right of the grid.
    #[test]
    fn a_picture_half_out_of_sight_keeps_its_place() {
        let cells = Cells {
            origin: point(px(8.0), px(30.0)),
            width: px(10.0),
            height: px(20.0),
        };
        let (rows, whole) = place((3.0, 5.0), (17, 0), (2, 3), &cells, px(208.0));
        assert_eq!(whole.origin, point(px(178.0), px(-10.0)));
        assert_eq!(whole.size, size(px(30.0), px(100.0)));
        assert_eq!(rows.origin, point(px(178.0), px(30.0)));
        assert_eq!(rows.size, size(px(30.0), px(60.0)));
        let (rows, _) = place((9.0, 5.0), (17, 0), (0, 5), &cells, px(208.0));
        assert_eq!(rows.size.width, px(30.0));
    }

    #[test]
    fn the_setting_reaches_the_panes() {
        set(TermPictures::Off);
        assert!(!wanted(false) && !wanted(true));
        set(TermPictures::Everywhere);
        assert!(wanted(false) && wanted(true));
        set(TermPictures::NotProd);
        assert!(wanted(false) && !wanted(true));
    }
}
