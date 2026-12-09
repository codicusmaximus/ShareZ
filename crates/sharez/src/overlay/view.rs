//! The overlay's drawing: the frozen frame, dimming, the selection border and the magnifier.
//! Looks follow ShareX's region capture (dim 20 %, a two-tone dashed border, a 150 px circular
//! magnifier of 15×15 pixels with a grid, and small info panels).

use std::{cell::RefCell, rc::Rc};

use gtk::{gdk, glib, graphene, gsk, pango, prelude::*, subclass::prelude::*};
use sharez_core::{Layout, Mapping, PixelRect, Rect};

use super::selector::{Outcome, Selector};

const ACCENT: (f32, f32, f32) = (
    0x3e as f32 / 255.0,
    0x83 as f32 / 255.0,
    0xf2 as f32 / 255.0,
);
const DIM: f32 = 0.2;
const MAGNIFIER_SIZE: f32 = 150.0;
const MAGNIFIER_OFFSET: f32 = 18.0;
const PANEL_GAP: f32 = 10.0;
const DASH: f32 = 5.0;

fn rgba(r: f32, g: f32, b: f32, a: f32) -> gdk::RGBA {
    gdk::RGBA::new(r, g, b, a)
}

fn accent(alpha: f32) -> gdk::RGBA {
    rgba(ACCENT.0, ACCENT.1, ACCENT.2, alpha)
}

fn rect(x: f32, y: f32, w: f32, h: f32) -> graphene::Rect {
    graphene::Rect::new(x, y, w, h)
}

/// What every monitor's view shows: the frozen frame of the whole desktop and the one selection
/// on it. Shared by the views, so a region can be drawn from one monitor onto another.
#[derive(Debug)]
pub struct Scene {
    texture: gdk::Texture,
    /// How the frame maps onto the desktop.
    pub mapping: Mapping,
    pub layout: Layout,
    selector: RefCell<Selector>,
    views: RefCell<Vec<glib::WeakRef<View>>>,
}

impl Scene {
    pub fn new(texture: gdk::Texture, mapping: Mapping, layout: Layout) -> Rc<Self> {
        let selector = Selector::new(mapping.buffer_width, mapping.buffer_height);
        Rc::new(Self {
            texture,
            mapping,
            layout,
            selector: RefCell::new(selector),
            views: RefCell::new(Vec::new()),
        })
    }

    /// Runs `f` on the selector, and redraws every monitor if needed.
    pub fn update(&self, f: impl FnOnce(&mut Selector) -> Outcome) -> Outcome {
        let outcome = f(&mut self.selector.borrow_mut());
        if outcome != Outcome::Nothing {
            self.redraw();
        }
        outcome
    }

    fn redraw(&self) {
        for view in self
            .views
            .borrow()
            .iter()
            .filter_map(glib::WeakRef::upgrade)
        {
            view.queue_draw();
        }
    }

    pub fn set_cursor(&self, name: &str) {
        for view in self
            .views
            .borrow()
            .iter()
            .filter_map(glib::WeakRef::upgrade)
        {
            view.set_cursor_from_name(Some(name));
        }
    }

    /// A logical position as (fractional) buffer pixels of the frame.
    pub fn to_buffer(&self, x: f64, y: f64) -> (f64, f64) {
        self.mapping.to_buffer(x, y)
    }
}

#[derive(Debug)]
struct State {
    scene: Rc<Scene>,
    /// The part of the desktop this view shows: its monitor, logical.
    area: Rect,
}

mod imp {
    use std::cell::RefCell;

    use gtk::{glib, subclass::prelude::*};

    use super::{Painter, State};

    #[derive(Debug, Default)]
    pub struct View {
        pub(super) state: RefCell<Option<State>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for View {
        const NAME: &'static str = "ShareZOverlayView";
        type Type = super::View;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for View {}

    impl WidgetImpl for View {
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            if let Some(state) = self.state.borrow().as_ref() {
                Painter::new(&self.obj(), state, snapshot).paint();
            }
        }
    }
}

glib::wrapper! {
    pub struct View(ObjectSubclass<imp::View>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl View {
    /// A view of `scene` showing `area`, one monitor's part of the desktop.
    pub fn new(scene: &Rc<Scene>, area: Rect) -> Self {
        let view: Self = glib::Object::builder().build();
        view.imp().state.replace(Some(State {
            scene: Rc::clone(scene),
            area,
        }));
        scene.views.borrow_mut().push(view.downgrade());
        view.set_cursor_from_name(Some("crosshair"));
        view.set_focusable(true);
        view
    }

    /// A position in this view as logical desktop coordinates.
    pub fn to_logical(&self, x: f64, y: f64) -> (f64, f64) {
        let state = self.imp().state.borrow();
        let area = state.as_ref().expect("view state").area;
        (area.x + x, area.y + y)
    }
}

/// One frame's drawing, in this view's logical coordinates (its monitor's top left is 0,0).
struct Painter<'a> {
    view: &'a View,
    scene: &'a Scene,
    selector: std::cell::Ref<'a, Selector>,
    snapshot: &'a gtk::Snapshot,
    /// The monitor this view shows, logical.
    area: Rect,
    /// The whole desktop the frame covers, in view coordinates.
    desktop: graphene::Rect,
    sx: f32,
    sy: f32,
    /// One device pixel, so lines stay crisp at fractional scales.
    px: f32,
}

impl<'a> Painter<'a> {
    fn new(view: &'a View, state: &'a State, snapshot: &'a gtk::Snapshot) -> Self {
        let scene = &*state.scene;
        let px = view
            .native()
            .and_then(|n| n.surface())
            .map_or(1.0, |s| 1.0 / s.scale() as f32);
        let area = state.area;
        let d = scene.mapping.logical;
        Self {
            view,
            scene,
            selector: scene.selector.borrow(),
            snapshot,
            area,
            desktop: rect(
                (d.x - area.x) as f32,
                (d.y - area.y) as f32,
                d.width as f32,
                d.height as f32,
            ),
            sx: scene.mapping.scale_x() as f32,
            sy: scene.mapping.scale_y() as f32,
            px,
        }
    }

    /// A buffer position in view coordinates.
    fn point_to_view(&self, bx: f32, by: f32) -> (f32, f32) {
        (
            self.desktop.x() + bx / self.sx,
            self.desktop.y() + by / self.sy,
        )
    }

    fn to_view(&self, r: PixelRect) -> graphene::Rect {
        let (x, y) = self.point_to_view(r.x as f32, r.y as f32);
        rect(x, y, r.width as f32 / self.sx, r.height as f32 / self.sy)
    }

    /// The monitor at (or nearest) a point in view coordinates, in view coordinates: what panels
    /// and magnifiers there keep inside, so they never straddle two monitors.
    fn monitor_at(&self, x: f32, y: f32) -> graphene::Rect {
        let (lx, ly) = (self.area.x + f64::from(x), self.area.y + f64::from(y));
        let m = self
            .scene
            .layout
            .monitor_nearest(lx, ly)
            .unwrap_or(self.area);
        rect(
            (m.x - self.area.x) as f32,
            (m.y - self.area.y) as f32,
            m.width as f32,
            m.height as f32,
        )
    }

    /// Whether `r` (view coordinates) shows on this view at all.
    fn visible(&self, r: &graphene::Rect) -> bool {
        r.intersection(&rect(
            0.0,
            0.0,
            self.view.width() as f32,
            self.view.height() as f32,
        ))
        .is_some()
    }

    fn paint(&self) {
        let snap = self.snapshot;
        snap.append_texture(&self.scene.texture, &self.desktop);
        let selection = self.selector.selection();
        let active = selection.or(self.selector.hover());
        match active {
            Some(r) => {
                let r = self.to_view(r);
                self.dim_outside(&r);
                self.border(&r);
            }
            None => snap.append_color(&rgba(0.0, 0.0, 0.0, DIM), &self.desktop),
        }
        if let Some(sel) = selection {
            let r = self.to_view(sel);
            self.centre_cross(&r);
            self.size_label(sel, &r);
        }
        match selection.filter(|_| self.selector.moving()) {
            // While moving, one magnifier on each corner, outside the region, so every edge can be
            // lined up at once.
            Some(sel) => {
                let (left, top) = (sel.x, sel.y);
                let right = sel.x + sel.width.saturating_sub(1);
                let bottom = sel.y + sel.height.saturating_sub(1);
                for (corner, outward) in [
                    ((left, top), (false, false)),
                    ((right, top), (true, false)),
                    ((left, bottom), (false, true)),
                    ((right, bottom), (true, true)),
                ] {
                    self.magnifier(corner, outward);
                }
            }
            None => {
                if let Some(pixel) = self.selector.pointer_pixel() {
                    self.magnifier(pixel, (true, true));
                }
            }
        }
    }

    fn dim_outside(&self, r: &graphene::Rect) {
        let dim = rgba(0.0, 0.0, 0.0, DIM);
        let d = &self.desktop;
        let (left, top) = (d.x(), d.y());
        let (right, bottom) = (left + d.width(), top + d.height());
        let snap = self.snapshot;
        let (rr, rb) = (r.x() + r.width(), r.y() + r.height());
        snap.append_color(&dim, &rect(left, top, d.width(), r.y() - top));
        snap.append_color(&dim, &rect(left, rb, d.width(), bottom - rb));
        snap.append_color(&dim, &rect(left, r.y(), r.x() - left, r.height()));
        snap.append_color(&dim, &rect(rr, r.y(), right - rr, r.height()));
    }

    /// A one-device-pixel accent line with a black 5-on 5-off dash on top, just inside `r`.
    fn border(&self, area: &graphene::Rect) {
        let (snap, px) = (self.snapshot, self.px);
        let (x, y, w, h) = (area.x(), area.y(), area.width(), area.height());
        let edges = [
            rect(x, y, w, px),
            rect(x, y + h - px, w, px),
            rect(x, y, px, h),
            rect(x + w - px, y, px, h),
        ];
        for e in &edges {
            snap.append_color(&accent(1.0), e);
        }
        let black = rgba(0.0, 0.0, 0.0, 230.0 / 255.0);
        let (dash, step) = (DASH * px, 2.0 * DASH * px);
        let mut pos = 0.0;
        while pos < w {
            let len = dash.min(w - pos);
            snap.append_color(&black, &rect(x + pos, y, len, px));
            snap.append_color(&black, &rect(x + pos, y + h - px, len, px));
            pos += step;
        }
        pos = 0.0;
        while pos < h {
            let len = dash.min(h - pos);
            snap.append_color(&black, &rect(x, y + pos, px, len));
            snap.append_color(&black, &rect(x + w - px, y + pos, px, len));
            pos += step;
        }
    }

    /// A 21 px plus at the selection's centre with a black shadow.
    fn centre_cross(&self, r: &graphene::Rect) {
        let (cx, cy) = (r.x() + r.width() / 2.0, r.y() + r.height() / 2.0);
        let (arm, t) = (10.0, self.px);
        for (dx, colour) in [(-1.0, rgba(0.0, 0.0, 0.0, 1.0)), (0.0, accent(1.0))] {
            self.snapshot
                .append_color(&colour, &rect(cx - arm + dx, cy + dx, 2.0 * arm + t, t));
            self.snapshot
                .append_color(&colour, &rect(cx + dx, cy - arm + dx, t, 2.0 * arm + t));
        }
    }

    fn layout(&self, text: &str) -> pango::Layout {
        let layout = self.view.create_pango_layout(Some(text));
        let mut font = pango::FontDescription::new();
        font.set_absolute_size(12.0 * f64::from(pango::SCALE));
        font.set_weight(pango::Weight::Semibold);
        layout.set_font_description(Some(&font));
        layout.set_alignment(pango::Alignment::Center);
        layout
    }

    /// Size of a text panel (padding 7×4 around the text).
    fn panel_size(layout: &pango::Layout) -> (f32, f32) {
        let (_, logical) = layout.pixel_extents();
        (logical.width() as f32 + 14.0, logical.height() as f32 + 8.0)
    }

    fn panel(&self, layout: &pango::Layout, x: f32, y: f32) {
        let (w, h) = Self::panel_size(layout);
        let snap = self.snapshot;
        let bounds = gsk::RoundedRect::from_rect(rect(x, y, w, h), 5.0);
        snap.push_rounded_clip(&bounds);
        snap.append_color(&rgba(0.12, 0.12, 0.13, 0.92), bounds.bounds());
        snap.pop();
        let line = rgba(1.0, 1.0, 1.0, 0.18);
        snap.append_border(&bounds, &[self.px; 4], &[line; 4]);
        snap.save();
        snap.translate(&graphene::Point::new(x + 7.0, y + 4.0));
        snap.append_layout(layout, &rgba(1.0, 1.0, 1.0, 1.0));
        snap.restore();
    }

    /// "W × H" below the selection's bottom-left corner, or above it if there's no room, kept on
    /// that corner's monitor.
    fn size_label(&self, sel: PixelRect, r: &graphene::Rect) {
        let mon = self.monitor_at(r.x(), r.y() + r.height());
        let layout = self.layout(&format!("{} × {}", sel.width, sel.height));
        let (width, height) = Self::panel_size(&layout);
        let mut y = r.y() + r.height() + 8.0;
        if y + height > mon.y() + mon.height() {
            y = (r.y() - height - 8.0).max(mon.y());
        }
        let x = r
            .x()
            .clamp(mon.x(), (mon.x() + mon.width() - width).max(mon.x()));
        if self.visible(&rect(x, y, width, height)) {
            self.panel(&layout, x, y);
        }
    }

    /// A magnifier centred on buffer pixel `bx`/`by`, placed to the right and below it, or to the
    /// left and above as `(right, down)` says, flipping where it would leave its monitor.
    fn magnifier(&self, (bx, by): (u32, u32), (right, down): (bool, bool)) {
        let n = self.selector.magnifier_pixels() as f32;
        let size = MAGNIFIER_SIZE;
        let cell = size / n;
        let info = self.layout(&format!("X: {bx} Y: {by}"));
        let (info_w, info_h) = Self::panel_size(&info);
        let total_h = size + 2.0 + PANEL_GAP + info_h;

        let (cx, cy) = self.point_to_view(bx as f32 + 0.5, by as f32 + 0.5);
        let m = self.monitor_at(cx, cy);
        let place = |c: f32, extent: f32, forward: bool, (lo, hi): (f32, f32)| {
            let after = c + MAGNIFIER_OFFSET;
            let before = c - MAGNIFIER_OFFSET - extent;
            let fits = if forward {
                after + extent <= hi
            } else {
                before >= lo
            };
            if forward == fits { after } else { before }
        };
        let x = place(cx, size + 2.0, right, (m.x(), m.x() + m.width()));
        let y = place(cy, total_h, down, (m.y(), m.y() + m.height()));
        if !self.visible(&rect(x, y, size + 2.0, total_h)) {
            return;
        }
        let (x, y) = (
            (x / self.px).round() * self.px,
            (y / self.px).round() * self.px,
        );

        let snap = self.snapshot;
        let outer = rect(x, y, size + 2.0, size + 2.0);
        let inner = rect(x + 1.0, y + 1.0, size, size);
        let clip = gsk::RoundedRect::from_rect(inner, size / 2.0);
        snap.push_rounded_clip(&clip);
        snap.append_color(&rgba(0.0, 0.0, 0.0, 1.0), &inner);
        // The whole frame scaled so one buffer pixel is one cell, with the cursor's pixel centred.
        let (ix, iy) = (
            inner.x() + size / 2.0 - cell / 2.0,
            inner.y() + size / 2.0 - cell / 2.0,
        );
        let texture = &self.scene.texture;
        let frame_w = texture.width() as f32 * cell;
        let frame_h = texture.height() as f32 * cell;
        snap.append_scaled_texture(
            texture,
            gsk::ScalingFilter::Nearest,
            &rect(
                ix - bx as f32 * cell,
                iy - by as f32 * cell,
                frame_w,
                frame_h,
            ),
        );
        // Grid lines, then the cursor's row and column tinted, then the centre pixel outlined.
        let grid = rgba(0.0, 0.0, 0.0, 75.0 / 255.0);
        let half = (n / 2.0).ceil() + 1.0;
        for k in -(half as i32)..=(half as i32) {
            let off = k as f32 * cell;
            snap.append_color(&grid, &rect(ix + off, inner.y(), self.px, size));
            snap.append_color(&grid, &rect(inner.x(), iy + off, size, self.px));
        }
        snap.append_color(&accent(75.0 / 255.0), &rect(inner.x(), iy, size, cell));
        snap.append_color(&accent(75.0 / 255.0), &rect(ix, inner.y(), cell, size));
        let centre = gsk::RoundedRect::from_rect(rect(ix, iy, cell, cell), 0.0);
        snap.append_border(&centre, &[self.px; 4], &[rgba(0.0, 0.0, 0.0, 1.0); 4]);
        let centre_in = gsk::RoundedRect::from_rect(
            rect(
                ix + self.px,
                iy + self.px,
                cell - 2.0 * self.px,
                cell - 2.0 * self.px,
            ),
            0.0,
        );
        snap.append_border(&centre_in, &[self.px; 4], &[rgba(1.0, 1.0, 1.0, 1.0); 4]);
        snap.pop();
        // A white ring with a black inner line.
        snap.append_border(
            &gsk::RoundedRect::from_rect(outer, size / 2.0 + 1.0),
            &[1.0; 4],
            &[rgba(1.0, 1.0, 1.0, 1.0); 4],
        );
        snap.append_border(&clip, &[self.px; 4], &[rgba(0.0, 0.0, 0.0, 1.0); 4]);

        let info_x = x + (size + 2.0 - info_w) / 2.0;
        self.panel(&info, info_x, y + size + 2.0 + PANEL_GAP);
    }
}
