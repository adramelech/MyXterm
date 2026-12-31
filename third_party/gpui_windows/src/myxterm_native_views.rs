// Written by the MyXterm project, see MYXTERM_PATCH.md.
//! Shows a page of another engine beneath a window's GPUI content (PROTO-008), as `gpui_macos` does with an `NSView`.
//!
//! While a page is on screen, the window's composition tree is a container with the page visuals, each clipped to its
//! element and lying on an opaque colour, and GPUI's own picture above them. With no page on screen the tree is upstream's.
//! The renderer leaves an opening only over a page that is in the tree.
//!
//! GPUI's focus decides which page has the keyboard; what decides about a page that took it by itself is Win32's focus.

use crate::*;
use gpui::*;
use gpui_util::ResultExt as _;
use std::{
    any::Any,
    cell::{Cell, RefCell},
    ffi::c_void,
    ptr::NonNull,
    rc::{Rc, Weak},
};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::{
            Direct2D::Common::D2D_RECT_F, Direct3D11::*, DirectComposition::*, Dxgi::Common::*,
            Gdi::ScreenToClient,
        },
        UI::{Controls::WM_MOUSELEAVE, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
    core::Result as WinResult,
};
use windows_numerics::Matrix3x2;

/// A page that draws into a visual and gets its input from the window. `NativeView::new` takes a pointer to an
/// `Rc<dyn CompositedView>`.
pub trait CompositedView {
    /// Where to draw from now on. Called again with a new visual after the graphics device was lost.
    fn set_visual(&self, visual: Option<&IDCompositionVisual>);
    /// The whole page in the window's client pixels. The visual already stands there.
    fn place(&self, bounds: RECT, scale: f32);
    fn show(&self, shown: bool);
    /// The window has moved on the screen.
    fn moved(&self);
    fn take_keyboard(&self);
    /// A `WM_MOUSE…` message, the point in the page's own pixels.
    fn mouse(&self, message: u32, wparam: WPARAM, at: POINT);
    fn cursor(&self) -> HCURSOR;
    /// Whether the app waits for the next key of a longer shortcut.
    fn app_waits_for_key(&self) -> bool;
    /// What the page tells the window through.
    fn connect(&self, host: Host);
}

/// The window, as a page sees it.
#[derive(Clone)]
pub struct Host {
    window: Weak<WindowsWindowInner>,
    id: NativeViewId,
}

impl Host {
    /// A key the page is about to get. True: it was the app's.
    pub fn key_before(&self, virtual_key: u32, lparam: isize) -> bool {
        self.window
            .upgrade()
            .is_some_and(|w| w.key_before_native_view(self.id, virtual_key, lparam))
    }
    /// The engine says that the page has the keyboard now.
    pub fn got_keyboard(&self) {
        if let Some(w) = self.window.upgrade() {
            w.native_view_got_keyboard(self.id);
        }
    }
    /// The page has connected its engine to the visual on its own, between two pictures of the window.
    pub fn connected(&self) {
        if let Some(w) = self.window.upgrade()
            && let Ok(renderer) = w.state.renderer.try_borrow()
        {
            renderer.commit_pages();
        }
    }
    pub fn cursor_changed(&self) {
        if let Some(w) = self.window.upgrade()
            && w.state.native_views.hovered.get() == Some(self.id)
        {
            w.show_native_view_cursor();
        }
    }
}

/// After the first key of a longer shortcut the window keeps the keyboard at most this long (GPUI forgets it after 1 s).
const KEY_WAIT_TIMER: usize = 0x4d58;
const KEY_WAIT_MS: u32 = 1_100;

#[derive(Default)]
pub(crate) struct NativeViews {
    views: RefCell<Vec<Attached>>,
    /// The page GPUI has focused.
    focused: Cell<Option<NativeViewId>>,
    hovered: Cell<Option<NativeViewId>>,
    /// The page that got a press and gets everything until the last button is up.
    pressed: Cell<Option<NativeViewId>>,
    /// The window has the keyboard for the next key of a shortcut although a page is focused.
    waiting: Cell<bool>,
    pub(crate) hit_test: Cell<Option<Box<dyn FnMut(Point<Pixels>) -> Option<NativeViewId>>>>,
    pub(crate) focused_callback: Cell<Option<Box<dyn FnMut(NativeViewId)>>>,
    pub(crate) key_before: Cell<Option<Box<dyn FnMut(KeyDownEvent) -> bool>>>,
    /// How often a page took the keyboard by itself and it was taken back.
    pub(crate) taken_back: Cell<u32>,
}

struct Attached {
    id: NativeViewId,
    view: Rc<dyn CompositedView>,
    placement: Option<Placement>,
}

/// One page of a scene, in the window's client pixels.
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct Placement {
    pub(crate) id: NativeViewId,
    bounds: [i32; 4],
    clip: [i32; 4],
    /// Opaque BGRA.
    background: [u8; 4],
}

fn rect(b: Bounds<ScaledPixels>) -> [i32; 4] {
    let r = |p: ScaledPixels| p.0.round() as i32;
    [
        r(b.origin.x),
        r(b.origin.y),
        r(b.origin.x + b.size.width),
        r(b.origin.y + b.size.height),
    ]
}

impl Placement {
    fn new(p: &PaintNativeView) -> Option<Self> {
        let clip = p.bounds.intersect(&p.content_mask.bounds);
        if clip.is_empty() {
            return None;
        }
        let c = Rgba::from(p.background);
        // Never see-through: without a colour, a dark one.
        let c = if c.a > 0. { c } else { rgb(0x1e1e1e) };
        let byte = |v: f32| (v.clamp(0., 1.) * 255.).round() as u8;
        Some(Self {
            id: p.id,
            bounds: rect(p.bounds),
            clip: rect(clip),
            background: [byte(c.b), byte(c.g), byte(c.r), 255],
        })
    }
}

/// The visuals of one page: a clip, in it the colour and above it the page.
struct PageVisual {
    placement: Placement,
    holder: IDCompositionVisual,
    colour: IDCompositionVisual,
    page: IDCompositionVisual,
    in_tree: bool,
}

/// The pages of a window's composition tree. It lives and dies with the renderer's composition device.
#[derive(Default)]
pub(crate) struct PageTree {
    root: Option<IDCompositionVisual>,
    pages: Vec<PageVisual>,
}

impl PageTree {
    pub(crate) fn shows(&self, id: NativeViewId) -> bool {
        self.pages.iter().any(|p| p.in_tree && p.placement.id == id)
    }

    /// Brings the tree to `shown`, from back to front, and returns the visuals made for pages that have none yet. The
    /// caller commits.
    pub(crate) fn arrange(
        &mut self,
        device: &IDCompositionDevice,
        target: &IDCompositionTarget,
        gpui: &IDCompositionVisual,
        context: &ID3D11DeviceContext,
        shown: &[Placement],
    ) -> WinResult<Vec<(NativeViewId, IDCompositionVisual)>> {
        let mut made = Vec::new();
        let now: Vec<_> = self
            .pages
            .iter()
            .filter(|p| p.in_tree)
            .map(|p| p.placement.id)
            .collect();
        for s in shown {
            let at = match self.pages.iter().position(|p| p.placement.id == s.id) {
                Some(at) => at,
                None => {
                    let page = PageVisual::new(device, *s)?;
                    page.place(device, context, None)?;
                    made.push((s.id, page.page.clone()));
                    self.pages.push(page);
                    self.pages.len() - 1
                }
            };
            let page = &mut self.pages[at];
            if page.placement != *s {
                let before = std::mem::replace(&mut page.placement, *s);
                page.place(device, context, Some(before))?;
            }
        }
        if now.iter().copied().eq(shown.iter().map(|s| s.id)) {
            return Ok(made);
        }
        unsafe {
            if shown.is_empty() {
                if let Some(root) = self.root.take() {
                    root.RemoveAllVisuals()?;
                }
                target.SetRoot(gpui)?;
            } else {
                let root = match &self.root {
                    Some(root) => root.clone(),
                    None => {
                        let root = device.CreateVisual()?;
                        // The picture above can only join the container once it isn't the root any more.
                        target.SetRoot(&root)?;
                        self.root = Some(root.clone());
                        root
                    }
                };
                root.RemoveAllVisuals()?;
                for s in shown {
                    if let Some(p) = self.pages.iter().find(|p| p.placement.id == s.id) {
                        root.AddVisual(&p.holder, false, None)?;
                    }
                }
                root.AddVisual(gpui, false, None)?;
            }
        }
        for p in &mut self.pages {
            p.in_tree = shown.iter().any(|s| s.id == p.placement.id);
        }
        Ok(made)
    }

    pub(crate) fn is_up(&self) -> bool {
        self.root.is_some()
    }

    pub(crate) fn forget(&mut self, id: NativeViewId) {
        self.pages.retain(|p| p.placement.id != id);
    }
}

impl PageVisual {
    fn new(device: &IDCompositionDevice, placement: Placement) -> WinResult<Self> {
        unsafe {
            let holder = device.CreateVisual()?;
            let colour = device.CreateVisual()?;
            let page = device.CreateVisual()?;
            colour.SetBitmapInterpolationMode(
                DCOMPOSITION_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
            )?;
            // `insertabove: false` without a reference puts a visual above its siblings.
            holder.AddVisual(&colour, false, None)?;
            holder.AddVisual(&page, false, None)?;
            Ok(Self {
                placement,
                holder,
                colour,
                page,
                in_tree: false,
            })
        }
    }

    fn place(
        &self,
        device: &IDCompositionDevice,
        context: &ID3D11DeviceContext,
        before: Option<Placement>,
    ) -> WinResult<()> {
        let p = &self.placement;
        let [left, top, right, bottom] = p.clip.map(|v| v as f32);
        unsafe {
            self.holder.SetClip2(&D2D_RECT_F {
                left,
                top,
                right,
                bottom,
            })?;
            self.colour.SetTransform2(&Matrix3x2 {
                M11: right - left,
                M12: 0.,
                M21: 0.,
                M22: bottom - top,
                M31: left,
                M32: top,
            })?;
            self.page.SetOffsetX2(p.bounds[0] as f32)?;
            self.page.SetOffsetY2(p.bounds[1] as f32)?;
            if before.is_none_or(|b| b.background != p.background) {
                let surface = device.CreateSurface(
                    1,
                    1,
                    DXGI_FORMAT_B8G8R8A8_UNORM,
                    DXGI_ALPHA_MODE_IGNORE,
                )?;
                let mut at = POINT::default();
                let texture: ID3D11Texture2D = surface.BeginDraw(None, &mut at)?;
                let (x, y) = (at.x as u32, at.y as u32);
                let one = D3D11_BOX {
                    left: x,
                    top: y,
                    front: 0,
                    right: x + 1,
                    bottom: y + 1,
                    back: 1,
                };
                context.UpdateSubresource(
                    &texture,
                    0,
                    Some(&one),
                    p.background.as_ptr().cast(),
                    4,
                    4,
                );
                surface.EndDraw()?;
                self.colour.SetContent(&surface)?;
            }
        }
        Ok(())
    }
}

struct Attachment {
    window: Weak<WindowsWindowInner>,
    id: NativeViewId,
}

impl Drop for Attachment {
    fn drop(&mut self) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let views = &window.state.native_views;
        let gone = {
            let mut all = views.views.borrow_mut();
            all.iter()
                .position(|v| v.id == self.id)
                .map(|ix| all.remove(ix))
        };
        for cell in [&views.focused, &views.hovered, &views.pressed] {
            if cell.get() == Some(self.id) {
                cell.set(None);
            }
        }
        if let Ok(mut renderer) = window.state.renderer.try_borrow_mut() {
            renderer.forget_page(self.id);
        }
        if let Some(gone) = gone {
            gone.view.show(false);
            gone.view.set_visual(None);
        }
        window.settle_keyboard();
    }
}

impl WindowsWindowInner {
    /// # Safety
    /// `view` points to an `Rc<dyn CompositedView>`.
    pub(crate) unsafe fn attach_page(
        self: &Rc<Self>,
        id: NativeViewId,
        view: NonNull<c_void>,
    ) -> Option<Box<dyn Any>> {
        if !self.state.renderer.borrow().can_show_pages() {
            return None;
        }
        // SAFETY: the caller's promise.
        let view = unsafe { view.cast::<Rc<dyn CompositedView>>().as_ref() }.clone();
        view.connect(Host {
            window: Rc::downgrade(self),
            id,
        });
        self.state.native_views.views.borrow_mut().push(Attached {
            id,
            view,
            placement: None,
        });
        Some(Box::new(Attachment {
            window: Rc::downgrade(self),
            id,
        }))
    }

    fn native_view(&self, id: NativeViewId) -> Option<Rc<dyn CompositedView>> {
        let views = self.state.native_views.views.borrow();
        views.iter().find(|v| v.id == id).map(|v| v.view.clone())
    }

    fn shown_native_view(&self, id: NativeViewId) -> Option<(Rc<dyn CompositedView>, Placement)> {
        let views = self.state.native_views.views.borrow();
        let v = views.iter().find(|v| v.id == id)?;
        Some((v.view.clone(), v.placement?))
    }

    /// Before a scene is drawn: the pages stand where it has them. The engine is called with nothing borrowed, because
    /// its calls can let messages in.
    pub(crate) fn arrange_pages(&self, scene: &Scene) {
        // After the last page is gone the tree is taken down once more.
        if self.state.native_views.views.borrow().is_empty()
            && !self.state.renderer.borrow().has_page_tree()
        {
            return;
        }
        let shown: Vec<Placement> = {
            let views = self.state.native_views.views.borrow();
            scene
                .native_views
                .iter()
                .filter(|p| views.iter().any(|v| v.id == p.id))
                .filter_map(Placement::new)
                .collect()
        };
        let made = match self.state.renderer.borrow_mut().arrange_pages(&shown) {
            Ok(made) => made,
            Err(e) => {
                log::error!("pages in the composition tree: {e}");
                Vec::new()
            }
        };
        for (id, visual) in &made {
            if let Some(v) = self.native_view(*id) {
                v.set_visual(Some(visual));
            }
        }
        let changed: Vec<_> = {
            let mut views = self.state.native_views.views.borrow_mut();
            views
                .iter_mut()
                .filter_map(|v| {
                    let to = shown.iter().find(|s| s.id == v.id).copied();
                    let from = std::mem::replace(&mut v.placement, to);
                    (from != to).then(|| (v.view.clone(), from, to))
                })
                .collect()
        };
        let scale = self.state.scale_factor.get();
        let settle = !changed.is_empty();
        for (view, from, to) in changed {
            if let Some(to) = to
                && from.is_none_or(|f| f.bounds != to.bounds)
            {
                let [left, top, right, bottom] = to.bounds;
                view.place(
                    RECT {
                        left,
                        top,
                        right,
                        bottom,
                    },
                    scale,
                );
            }
            if from.is_some() != to.is_some() {
                view.show(to.is_some());
            }
        }
        if settle {
            self.settle_keyboard();
        }
    }

    pub(crate) fn set_focused_page(&self, id: Option<NativeViewId>) {
        let views = &self.state.native_views;
        if views.focused.replace(id) != id {
            views.waiting.set(false);
        }
        self.settle_keyboard();
    }

    /// Whether Win32's focus is in a page of this window: the engine's own input window below ours.
    fn page_has_keyboard(&self) -> bool {
        let mut info = GUITHREADINFO {
            cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        unsafe {
            GetGUIThreadInfo(0, &mut info).is_ok()
                && !info.hwndFocus.is_invalid()
                && info.hwndFocus != self.hwnd
                && IsChild(self.hwnd, info.hwndFocus).as_bool()
        }
    }

    /// Gives the keyboard to the page GPUI has focused, or back to the window. Never activates a window.
    pub(crate) fn settle_keyboard(&self) {
        let hwnd = self.hwnd;
        if unsafe { GetForegroundWindow() } != hwnd {
            return;
        }
        let views = &self.state.native_views;
        let page = views
            .focused
            .get()
            .filter(|_| !views.waiting.get())
            .and_then(|id| self.shown_native_view(id));
        match page {
            Some((view, _)) => {
                if !self.page_has_keyboard() {
                    view.take_keyboard();
                }
            }
            None => {
                if self.page_has_keyboard() {
                    unsafe { SetFocus(Some(hwnd)).log_err() };
                }
            }
        }
    }

    fn native_view_got_keyboard(&self, id: NativeViewId) {
        let views = &self.state.native_views;
        if views.focused.get() != Some(id) || views.waiting.get() {
            views.taken_back.set(views.taken_back.get() + 1);
            self.settle_keyboard();
        }
    }

    fn key_before_native_view(&self, id: NativeViewId, virtual_key: u32, lparam: isize) -> bool {
        let views = &self.state.native_views;
        if views.focused.get() != Some(id) {
            return true;
        }
        let used = self.offer_key(WPARAM(virtual_key as usize), LPARAM(lparam));
        if used {
            self.wait_for_next_key(id);
        }
        used
    }

    fn offer_key(&self, wparam: WPARAM, lparam: LPARAM) -> bool {
        let Some(event) = self.key_down_event(wparam, lparam) else {
            return false;
        };
        let views = &self.state.native_views;
        let Some(mut callback) = views.key_before.take() else {
            return false;
        };
        let used = callback(event);
        views.key_before.set(Some(callback));
        used
    }

    /// After a key that was the app's: is it waiting for the rest of a shortcut?
    fn wait_for_next_key(&self, id: NativeViewId) {
        let views = &self.state.native_views;
        let waits = views.focused.get() == Some(id)
            && self.native_view(id).is_some_and(|v| v.app_waits_for_key());
        views.waiting.set(waits);
        unsafe {
            if waits {
                SetTimer(Some(self.hwnd), KEY_WAIT_TIMER, KEY_WAIT_MS, None);
            } else {
                KillTimer(Some(self.hwnd), KEY_WAIT_TIMER).ok();
            }
        }
        self.settle_keyboard();
    }

    /// A key that came to the window while a page is focused and the app waits for it.
    pub(crate) fn waited_for_key(&self, wparam: WPARAM, lparam: LPARAM) -> Option<isize> {
        let views = &self.state.native_views;
        let id = views.focused.get().filter(|_| views.waiting.get())?;
        if let VK_SHIFT | VK_CONTROL | VK_MENU | VK_LWIN | VK_RWIN = VIRTUAL_KEY(wparam.0 as u16) {
            return None;
        }
        self.offer_key(wparam, lparam);
        self.wait_for_next_key(id);
        Some(0)
    }

    pub(crate) fn key_wait_is_over(&self, wparam: WPARAM) -> Option<isize> {
        if wparam.0 != KEY_WAIT_TIMER {
            return None;
        }
        unsafe { KillTimer(Some(self.hwnd), KEY_WAIT_TIMER).ok() };
        self.state.native_views.waiting.set(false);
        self.settle_keyboard();
        Some(0)
    }

    fn page_at(&self, at: POINT) -> Option<NativeViewId> {
        let views = &self.state.native_views;
        let mut callback = views.hit_test.take()?;
        let scale = self.state.scale_factor.get();
        let id = callback(logical_point(at.x as f32, at.y as f32, scale));
        views.hit_test.set(Some(callback));
        id
    }

    /// Mouse messages over a page go to the page. The window hears of them too: a press closes its menus, a move ends its
    /// hover states.
    pub(crate) fn mouse_for_page(&self, message: u32, wparam: WPARAM, lparam: LPARAM) {
        let views = &self.state.native_views;
        if views.views.borrow().is_empty() {
            return;
        }
        if message == WM_MOUSELEAVE {
            self.leave_page(None);
            return;
        }
        if !(WM_MOUSEFIRST..=WM_MOUSELAST).contains(&message) {
            return;
        }
        let mut at = POINT {
            x: lparam.signed_loword().into(),
            y: lparam.signed_hiword().into(),
        };
        if let WM_MOUSEWHEEL | WM_MOUSEHWHEEL = message {
            unsafe { ScreenToClient(self.hwnd, &mut at).ok().log_err() };
        }
        let id = views.pressed.get().or_else(|| self.page_at(at));
        self.leave_page(id);
        let Some(id) = id else {
            return;
        };
        let Some((view, place)) = self.shown_native_view(id) else {
            return;
        };
        let down = matches!(
            message,
            WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN
        );
        if down {
            views.pressed.set(Some(id));
            if let Some(mut callback) = views.focused_callback.take() {
                callback(id);
                views.focused_callback.set(Some(callback));
            }
        } else if let WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP | WM_XBUTTONUP = message
            && wparam.0 & 0x73 == 0
        {
            views.pressed.set(None);
        }
        view.mouse(
            message,
            wparam,
            POINT {
                x: at.x - place.bounds[0],
                y: at.y - place.bounds[1],
            },
        );
    }

    fn leave_page(&self, to: Option<NativeViewId>) {
        let before = self.state.native_views.hovered.replace(to);
        if before != to
            && let Some(view) = before.and_then(|id| self.native_view(id))
        {
            view.mouse(WM_MOUSELEAVE, WPARAM(0), POINT::default());
        }
    }

    /// The cursor the page asks for, if the pointer is over one.
    pub(crate) fn show_native_view_cursor(&self) -> bool {
        let Some(view) =
            (self.state.native_views.hovered.get()).and_then(|id| self.native_view(id))
        else {
            return false;
        };
        unsafe { SetCursor(Some(view.cursor())) };
        true
    }

    pub(crate) fn pages_moved(&self) {
        let views: Vec<_> = self
            .state
            .native_views
            .views
            .borrow()
            .iter()
            .map(|v| v.view.clone())
            .collect();
        for v in views {
            v.moved();
        }
    }
}

/// For the spike: how often a page took the keyboard by itself.
pub fn keyboard_taken_back(hwnd: isize) -> u32 {
    window_from_hwnd(HWND(hwnd as _)).map_or(0, |w| w.state.native_views.taken_back.get())
}

/// For the spike: the graphics device of every window is made anew, as after a lost one.
pub fn lose_device(hwnd: isize) {
    if let Some(w) = window_from_hwnd(HWND(hwnd as _)) {
        w.state
            .invalidate_devices
            .store(true, std::sync::atomic::Ordering::Release);
    }
}
