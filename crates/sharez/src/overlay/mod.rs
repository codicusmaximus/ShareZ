//! The region overlay shown on the frozen frame: one full-screen window on each monitor, all
//! showing parts of one frame and sharing one selection.

mod selector;
mod view;

use std::{
    cell::{Cell, RefCell},
    future::Future,
    pin::Pin,
    rc::Rc,
    time::{Duration, Instant},
};

use gtk::{gdk, glib, prelude::*};
use sharez_core::{Frame, Layout, Mapping, PixelRect, Rect};
use sharez_windows::{Elements, Target, Window, WindowKind};

use selector::{Key, Outcome};
use view::{Scene, View};

use crate::monitors::Monitor;

/// Keys pressed this soon after the overlay opens are ignored, so the hotkey that started the
/// capture can't also end it (ShareX does the same).
const INPUT_DELAY: Duration = Duration::from_millis(500);

/// The apps' accessibility trees, still being read.
pub type LateElements = Pin<Box<dyn Future<Output = Option<Elements>>>>;

/// Everything captured before the overlay opens.
pub struct Snapshot {
    /// Every monitor, as one image.
    pub frame: Frame,
    /// The monitors the frame was taken of.
    pub monitors: Vec<Monitor>,
    /// Windows topmost first, in logical screen coordinates.
    pub windows: Vec<Window>,
    /// Reading every app's accessibility tree can take a while (an app that doesn't answer costs
    /// a D-Bus timeout), so the overlay opens without them and snaps inside windows once they
    /// arrive.
    pub elements: LateElements,
    /// Take a picked window's own pixels, so windows in front of it don't show.
    pub window_pixels: bool,
}

/// The region the user chose.
#[derive(Debug, Clone)]
pub struct Selection {
    /// In the frozen frame's buffer pixels.
    pub pixels: PixelRect,
    /// In logical screen coordinates.
    pub logical: Rect,
    /// How the frozen frame, every monitor, maps onto the desktop.
    pub screen: Mapping,
    /// The monitors the overlay covered.
    pub layout: Layout,
    /// When a window (or something in it) was picked and `window_pixels` asked for it: the
    /// window's own pixels under the selection, without whatever covered it. `None` if the
    /// desktop couldn't give them.
    pub window_image: Option<Frame>,
    /// Alt was held when the mouse was released: open the region in the annotator.
    pub annotate: bool,
}

type Done = Box<dyn FnOnce(Option<Selection>)>;
/// Ends the overlay with what the selector decided, and whether to annotate the result.
type Finish = Rc<dyn Fn(Outcome, bool)>;

/// Opens the overlay, one window on each monitor. `done` gets the chosen region, or `None` if
/// cancelled, just before the overlay closes.
pub fn show(
    app: Option<&gtk::Application>,
    snapshot: Snapshot,
    done: impl FnOnce(Option<Selection>) + 'static,
) {
    let Snapshot {
        frame,
        monitors,
        windows,
        elements,
        window_pixels,
    } = snapshot;
    let scene = scene(&frame, &monitors);
    let mapping = scene.mapping;

    // One window per monitor. Without monitors (GTK can't list them), one window over whatever
    // the desktop gives it, showing the frame from its corner as before.
    let places: Vec<(Option<gdk::Monitor>, Rect)> = if monitors.is_empty() {
        vec![(None, mapping.logical)]
    } else {
        monitors
            .into_iter()
            .map(|m| (Some(m.monitor), m.area))
            .collect()
    };
    let windows_shown = overlay_windows(app, &scene, &places);
    let snapper = Snapper::new(&windows);
    let done: Rc<RefCell<Option<Done>>> = Rc::new(RefCell::new(Some(Box::new(done))));
    let close = {
        let all: Vec<gtk::Window> = windows_shown.iter().map(|(w, _)| w.clone()).collect();
        move |result: Option<Selection>| {
            // While the overlay still has focus, so `done` can set the clipboard on Wayland.
            if let Some(done) = done.borrow_mut().take() {
                done(result);
            }
            for window in &all {
                window.destroy();
            }
        }
    };
    let finish = {
        let scene = Rc::clone(&scene);
        let snapper = Rc::clone(&snapper);
        let closing = Cell::new(false);
        move |outcome: Outcome, annotate: bool| {
            if closing.get() {
                return;
            }
            let (pixels, picked) = match outcome {
                Outcome::Capture(pixels) => (pixels, None),
                Outcome::Pick(pixels) => (pixels, snapper.picked().filter(|_| window_pixels)),
                Outcome::Cancel => return close(None),
                Outcome::Nothing | Outcome::Redraw => return,
            };
            let selection = Selection {
                annotate,
                ..selection(&scene, pixels)
            };
            let Some(picked) = picked else {
                return close(Some(selection));
            };
            // Asking the desktop for the window takes a moment; the overlay stays up meanwhile so
            // the clipboard can still be set.
            closing.set(true);
            scene.set_cursor("progress");
            let close = close.clone();
            glib::spawn_future_local(async move {
                let window_image = match sharez_windows::capture(&picked).await {
                    Ok(shot) => shot.crop(selection.logical),
                    Err(e) => {
                        eprintln!("Using the screenshot as it was, not the window alone: {e}");
                        None
                    }
                };
                close(Some(Selection {
                    window_image,
                    ..selection
                }));
            });
        }
    };
    let finish: Finish = Rc::new(finish);
    snapper.take_elements(windows, elements);
    let opened = Instant::now();
    for ((window, view), (monitor, _)) in windows_shown.iter().zip(&places) {
        add_pointer_controllers(view, &scene, &snapper, &finish);
        add_key_controller(window, &scene, &snapper, &finish, opened);
        match monitor {
            Some(monitor) => window.fullscreen_on_monitor(monitor),
            None => window.fullscreen(),
        }
    }
    if let Some((window, _)) = windows_shown.first() {
        time_first_paint(window);
    }
    for (window, view) in &windows_shown {
        window.present();
        view.grab_focus();
    }
    crate::timing::mark("overlay presented");
}

/// The frozen frame and where it sits on the desktop.
fn scene(frame: &Frame, monitors: &[Monitor]) -> Rc<Scene> {
    let texture = gdk::MemoryTexture::new(
        frame.width as i32,
        frame.height as i32,
        gdk::MemoryFormat::R8g8b8a8,
        &glib::Bytes::from(&frame.data[..]),
        frame.stride(),
    );
    let layout = crate::monitors::layout_of(monitors);
    let mapping = layout.frame_mapping(frame.width, frame.height);
    if layout.bounds() != Some(mapping.logical) {
        eprintln!(
            "The screenshot ({}×{}) doesn't match the monitors {:?}; assuming it starts at {:?}.",
            frame.width, frame.height, layout.monitors, mapping.logical
        );
    }
    Scene::new(texture.upcast(), mapping, layout)
}

/// One borderless window with a view of `scene` for each monitor's area.
fn overlay_windows(
    app: Option<&gtk::Application>,
    scene: &Rc<Scene>,
    places: &[(Option<gdk::Monitor>, Rect)],
) -> Vec<(gtk::Window, View)> {
    places
        .iter()
        .map(|(_, area)| {
            let view = View::new(scene, *area);
            let window = gtk::Window::builder()
                .title("ShareZ Capture")
                .decorated(false)
                .child(&view)
                .build();
            window.set_application(app);
            (window, view)
        })
        .collect()
}

/// For `SHAREZ_TIMING`: notes when the overlay is mapped and when its first frame is drawn.
fn time_first_paint(window: &gtk::Window) {
    window.connect_map(|window| {
        crate::timing::mark("overlay mapped");
        let Some(clock) = window.frame_clock() else {
            return;
        };
        let handler = Rc::new(Cell::new(None));
        let id = clock.connect_after_paint(glib::clone!(
            #[strong]
            handler,
            move |clock| {
                crate::timing::mark("overlay painted");
                if let Some(id) = handler.take() {
                    clock.disconnect(id);
                }
            }
        ));
        handler.set(Some(id));
    });
}

fn selection(scene: &Scene, pixels: PixelRect) -> Selection {
    Selection {
        pixels,
        logical: scene.mapping.to_logical_rect(pixels),
        screen: scene.mapping,
        layout: scene.layout.clone(),
        window_image: None,
        annotate: false,
    }
}

fn add_pointer_controllers(view: &View, scene: &Rc<Scene>, snapper: &Rc<Snapper>, finish: &Finish) {
    // Positions arrive in this view's coordinates, even past its edges while a button is held
    // (the drag stays with the monitor it started on), so they are turned into desktop
    // coordinates here and everything after works across monitors.
    let motion = gtk::EventControllerMotion::new();
    motion.connect_motion(glib::clone!(
        #[weak]
        view,
        #[strong]
        scene,
        #[strong]
        snapper,
        move |c, x, y| {
            let state = c.current_event_state();
            let square = state.contains(gdk::ModifierType::SHIFT_MASK);
            let move_frame = state.contains(gdk::ModifierType::CONTROL_MASK);
            let (lx, ly) = view.to_logical(x, y);
            let (bx, by) = scene.to_buffer(lx, ly);
            scene.update(|s| s.motion(bx, by, square, move_frame));
            snapper.hover(&scene, lx, ly);
        }
    ));
    view.add_controller(motion);

    let drag = gtk::GestureDrag::new();
    drag.set_button(gdk::BUTTON_PRIMARY);
    drag.connect_drag_begin(glib::clone!(
        #[weak]
        view,
        #[strong]
        scene,
        #[strong]
        snapper,
        move |_, x, y| {
            snapper.press();
            let (lx, ly) = view.to_logical(x, y);
            let (bx, by) = scene.to_buffer(lx, ly);
            scene.update(|s| s.press(bx, by));
        }
    ));
    drag.connect_drag_end(glib::clone!(
        #[weak]
        view,
        #[strong]
        scene,
        #[strong]
        finish,
        move |g, dx, dy| {
            let Some((x, y)) = g.start_point() else {
                return;
            };
            let annotate = g
                .current_event_state()
                .contains(gdk::ModifierType::ALT_MASK);
            let (lx, ly) = view.to_logical(x + dx, y + dy);
            let (bx, by) = scene.to_buffer(lx, ly);
            finish(scene.update(|s| s.release(bx, by)), annotate);
        }
    ));
    view.add_controller(drag);

    let right = gtk::GestureClick::new();
    right.set_button(gdk::BUTTON_SECONDARY);
    right.connect_pressed(glib::clone!(
        #[strong]
        scene,
        move |_, _, _, _| {
            scene.update(selector::Selector::right_press);
        }
    ));
    right.connect_released(glib::clone!(
        #[strong]
        scene,
        #[strong]
        finish,
        move |_, _, _, _| finish(scene.update(selector::Selector::right_release), false)
    ));
    view.add_controller(right);

    let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
    scroll.connect_scroll(glib::clone!(
        #[strong]
        scene,
        move |_, _, dy| {
            scene.update(|s| s.scroll(dy < 0.0));
            glib::Propagation::Stop
        }
    ));
    view.add_controller(scroll);
}

/// `opened` is when the overlay opened, shared by every monitor's window.
fn add_key_controller(
    window: &gtk::Window,
    scene: &Rc<Scene>,
    snapper: &Rc<Snapper>,
    finish: &Finish,
    opened: Instant,
) {
    let keys = gtk::EventControllerKey::new();
    keys.connect_key_pressed(glib::clone!(
        #[strong]
        scene,
        #[strong]
        finish,
        #[strong]
        snapper,
        move |_, key, _, _| {
            if is_ctrl(key) {
                scene.update(|s| s.set_moving(true));
                return glib::Propagation::Proceed;
            }
            if opened.elapsed() < INPUT_DELAY {
                return glib::Propagation::Stop;
            }
            let key = match key {
                gdk::Key::Escape => Key::Escape,
                gdk::Key::Return | gdk::Key::KP_Enter => {
                    snapper.press();
                    Key::Enter
                }
                gdk::Key::space => Key::Space,
                _ => return glib::Propagation::Proceed,
            };
            finish(scene.update(|s| s.key(key)), false);
            glib::Propagation::Stop
        }
    ));
    // Ctrl alone shows or hides the corner magnifiers without waiting for the mouse to move.
    keys.connect_key_released(glib::clone!(
        #[strong]
        scene,
        move |_, key, _, _| {
            if is_ctrl(key) {
                scene.update(|s| s.set_moving(false));
            }
        }
    ));
    window.add_controller(keys);
}

fn is_ctrl(key: gdk::Key) -> bool {
    matches!(key, gdk::Key::Control_L | gdk::Key::Control_R)
}

/// Works out what the pointer is over. Windows come from the list taken before the overlay
/// opened; elements are looked up live, one request at a time, always for the latest position,
/// once the accessibility trees have been read.
struct Snapper {
    targets: RefCell<Vec<Target>>,
    elements: RefCell<Option<Elements>>,
    /// The element last found, and the target it belongs to.
    element: Cell<Option<(usize, Rect)>>,
    /// The target the highlight belongs to.
    hovered: Cell<Option<usize>>,
    /// `hovered` when the mouse button or Enter went down, which a pick takes.
    pressed: Cell<Option<usize>>,
    busy: Cell<bool>,
    pointer: Cell<(f64, f64)>,
}

impl Snapper {
    fn new(windows: &[Window]) -> Rc<Self> {
        Rc::new(Self {
            targets: RefCell::new(windows.iter().cloned().map(Target::opaque).collect()),
            elements: RefCell::new(None),
            element: Cell::new(None),
            hovered: Cell::new(None),
            pressed: Cell::new(None),
            busy: Cell::new(false),
            pointer: Cell::new((0.0, 0.0)),
        })
    }

    /// Snaps inside windows once the accessibility trees arrive.
    fn take_elements(self: &Rc<Self>, windows: Vec<Window>, elements: LateElements) {
        let this = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let Some(elements) = elements.await else {
                return;
            };
            let Some(this) = this.upgrade() else {
                return; // The overlay closed first.
            };
            // The same windows in the same order, so `hovered` and `pressed` still hold.
            this.targets.replace(elements.targets(windows));
            this.elements.replace(Some(elements));
        });
    }

    fn target_at(&self, x: f64, y: f64) -> Option<usize> {
        self.targets
            .borrow()
            .iter()
            .position(|t| t.window.kind != WindowKind::Desktop && t.visible.contains(x, y))
    }

    fn press(&self) {
        self.pressed.set(self.hovered.get());
    }

    /// The window a pick took.
    fn picked(&self) -> Option<Window> {
        self.pressed
            .get()
            .and_then(|t| self.targets.borrow().get(t).map(|t| t.window.clone()))
    }

    /// Highlights `r`, part of target `t`.
    fn set_hover(&self, scene: &Scene, t: Option<usize>, r: Option<Rect>) {
        self.hovered.set(t);
        let pixels = r.and_then(|r| scene.mapping.to_pixels(&r));
        scene.update(|s| s.set_hover(pixels));
    }

    /// `x`/`y` are logical desktop coordinates.
    fn hover(self: &Rc<Self>, scene: &Rc<Scene>, x: f64, y: f64) {
        self.pointer.set((x, y));
        let target = self.target_at(x, y);
        match (target, self.element.get()) {
            (Some(t), Some((et, r))) if t == et && r.contains(x, y) => {}
            (Some(t), _) => {
                self.element.set(None);
                let visible = self.targets.borrow()[t].visible;
                self.set_hover(scene, Some(t), Some(visible));
            }
            (None, _) => {
                self.element.set(None);
                self.set_hover(scene, None, None);
            }
        }
        if target.is_some() && self.elements.borrow().is_some() && !self.busy.replace(true) {
            let this = Rc::clone(self);
            let scene = Rc::clone(scene);
            glib::spawn_future_local(async move {
                this.look_up_elements(&scene).await;
                this.busy.set(false);
            });
        }
    }

    async fn look_up_elements(&self, scene: &Scene) {
        let Some(elements) = self.elements.borrow().clone() else {
            return;
        };
        loop {
            let (x, y) = self.pointer.get();
            let Some(t) = self.target_at(x, y) else {
                return;
            };
            let target = self.targets.borrow()[t].clone();
            let path = elements.elements_at(&target, x, y).await;
            // The pointer may have moved on while the app answered.
            let now = self.pointer.get();
            if now != (x, y) {
                continue;
            }
            if let Some(&inner) = path.last() {
                self.element.set(Some((t, inner)));
                self.set_hover(
                    scene,
                    Some(t),
                    inner.intersection(&target.visible).or(Some(inner)),
                );
            }
            return;
        }
    }
}

/// How long the shutter flash takes to fade.
const FLASH: Duration = Duration::from_millis(250);
/// How long the flash waits for focus before going on without it.
const FOCUS_WAIT: Duration = Duration::from_millis(600);
/// The same for a finished recording, where nothing shows and a later copy beats none. GNOME 51
/// can take over half a second to show a new fullscreen window, and only a shown one gets focus.
const RECORDING_FOCUS_WAIT: Duration = Duration::from_secs(3);

type Flashed = Box<dyn FnOnce()>;

/// A quick white flash over every monitor, for screenshots taken without the overlay. `done`
/// runs once the flash has focus (or it waited long enough), so `done` can set the clipboard on
/// Wayland, where only the focused app may.
pub fn flash(app: Option<&gtk::Application>, done: impl FnOnce() + 'static) {
    cover(app, true, 0.5, FLASH, FOCUS_WAIT, done);
}

/// The same without the flash: a window too faint to notice, on one monitor, takes focus just
/// long enough for `done` to set the clipboard. For recordings, which have nothing to flash about.
pub fn focus(app: Option<&gtk::Application>, done: impl FnOnce() + 'static) {
    cover(
        app,
        false,
        FAINT,
        Duration::ZERO,
        RECORDING_FOCUS_WAIT,
        done,
    );
}

/// The focus window's white, a few levels above nothing. GNOME 51 never shows a window that has
/// drawn only transparent pixels, and a window it hasn't shown can't get focus.
const FAINT: f64 = 0.02;

/// A window over the whole screen (every monitor when `everywhere`), `peak` white fading out over
/// `fade`, that runs `done` once one of them has focus, or after `wait` without it.
fn cover(
    app: Option<&gtk::Application>,
    everywhere: bool,
    peak: f64,
    fade: Duration,
    wait: Duration,
    done: impl FnOnce() + 'static,
) {
    let (windows, lights) = cover_windows(app, everywhere, peak);

    let done: Rc<RefCell<Option<Flashed>>> = Rc::new(RefCell::new(Some(Box::new(done))));
    let run = {
        let done = Rc::clone(&done);
        move || {
            if let Some(done) = done.borrow_mut().take() {
                done();
            }
        }
    };
    let run = Rc::new(run);
    for window in &windows {
        window.connect_is_active_notify(glib::clone!(
            #[strong]
            run,
            move |w| {
                if w.is_active() {
                    run();
                }
            }
        ));
    }
    glib::timeout_add_local_once(
        wait,
        glib::clone!(
            #[strong]
            run,
            #[strong]
            done,
            move || {
                if done.borrow().is_some() {
                    // Wayland ignores a clipboard set without focus, so the copy likely fails.
                    eprintln!(
                        "ShareZ didn't get the focus within {wait:?}; \
                         the clipboard may keep what it had."
                    );
                }
                run();
            }
        ),
    );
    // Fade out, then close once `done` has run.
    let started = Instant::now();
    let fading = windows.clone();
    glib::timeout_add_local(Duration::from_millis(16), move || {
        let t = if fade.is_zero() {
            // No fade: stay as drawn until `done` has run.
            if done.borrow().is_some() { 0.0 } else { 1.0 }
        } else {
            started.elapsed().as_secs_f64() / fade.as_secs_f64()
        };
        for light in &lights {
            light.set_opacity(peak * (1.0 - t.min(1.0)));
        }
        if t < 1.0 || done.borrow().is_some() {
            return glib::ControlFlow::Continue;
        }
        for window in &fading {
            window.destroy();
        }
        glib::ControlFlow::Break
    });

    for window in &windows {
        window.present();
    }
    // One is enough to hold the focus.
    ask_shell_for_focus(&windows[0], wait);
}

/// The cover's windows, on every monitor or just one, and the white each shows.
fn cover_windows(
    app: Option<&gtk::Application>,
    everywhere: bool,
    peak: f64,
) -> (Vec<gtk::Window>, Vec<gtk::Box>) {
    let css = gtk::CssProvider::new();
    css.load_from_string(
        "window.sharez-flash { background: transparent; }
         .sharez-flash-light { background: white; }",
    );
    if let Some(display) = gdk::Display::default() {
        gtk::style_context_add_provider_for_display(
            &display,
            &css,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }
    let monitors: Vec<Option<gdk::Monitor>> = if everywhere {
        crate::monitors::all()
            .into_iter()
            .map(|m| Some(m.monitor))
            .collect()
    } else {
        Vec::new()
    };
    let monitors = if monitors.is_empty() {
        vec![None]
    } else {
        monitors
    };
    let (windows, lights) = monitors
        .iter()
        .map(|monitor| {
            let light = gtk::Box::builder()
                .css_classes(["sharez-flash-light"])
                .opacity(peak)
                .hexpand(true)
                .vexpand(true)
                .build();
            let window = gtk::Window::builder()
                .title(COVER_TITLE)
                .decorated(false)
                .css_classes(["sharez-flash"])
                .child(&light)
                .build();
            window.set_application(app);
            match monitor {
                Some(monitor) => window.fullscreen_on_monitor(monitor),
                None => window.fullscreen(),
            }
            (window, light)
        })
        .unzip();
    (windows, lights)
}

/// The cover's title, which the GNOME helper finds it by.
const COVER_TITLE: &str = "ShareZ Flash";

/// On GNOME, asks the ShareZ Helper extension to focus `window`. Mutter won't focus a new window
/// from an app in the background, which is where ShareZ is when a recording is stopped from the
/// top bar, a shortcut or the tray, and then the clipboard can't be set. Keeps asking until the
/// window shows up in the shell, gets focus or closes; does nothing without the extension.
fn ask_shell_for_focus(window: &gtk::Window, wait: Duration) {
    let on_gnome_wayland = sharez_core::Session::detect().is_some_and(|s| {
        s.display == sharez_core::DisplayServer::Wayland && s.desktop == sharez_core::Desktop::Gnome
    });
    if !on_gnome_wayland {
        return;
    }
    let started = Instant::now();
    window.connect_is_active_notify(move |w| {
        crate::timing::note(&format!(
            "copy window active={} after {:?}",
            w.is_active(),
            started.elapsed()
        ));
    });
    window.connect_map(move |_| {
        crate::timing::note(&format!("copy window mapped after {:?}", started.elapsed()));
    });
    let window = window.downgrade();
    glib::spawn_future_local(async move {
        while started.elapsed() < wait {
            let Some(w) = window.upgrade() else { return };
            if w.is_active() {
                return;
            }
            drop(w);
            match sharez_windows::helper_focus(COVER_TITLE).await {
                Ok(found) => crate::timing::note(&format!(
                    "helper focus: window found={found} after {:?}",
                    started.elapsed()
                )),
                Err(e) => {
                    // No helper, or one too old to focus windows.
                    eprintln!("The ShareZ Helper couldn't focus the copy window: {e}");
                    return;
                }
            }
            glib::timeout_future(Duration::from_millis(30)).await;
        }
    });
}
