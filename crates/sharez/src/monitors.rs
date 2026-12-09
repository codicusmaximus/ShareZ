//! The desktop's monitors, as GTK sees them.
//!
//! On Wayland GTK gets each monitor's logical position and size from `xdg-output`, in the same
//! space compositors use for windows; on X11 they are pieces of the root window. Either way they
//! line up with the window rectangles ShareZ lists and with the frozen frame.

use gtk::{gdk, prelude::*};
use sharez_core::{Layout, Rect};

/// One monitor: GTK's handle, to put a window on it, and where it is.
#[derive(Debug, Clone)]
pub struct Monitor {
    pub monitor: gdk::Monitor,
    /// Logical pixels.
    pub area: Rect,
}

/// Every connected monitor, in GTK's order.
pub fn all() -> Vec<Monitor> {
    let Some(display) = gdk::Display::default() else {
        return Vec::new();
    };
    let list = display.monitors();
    (0..list.n_items())
        .filter_map(|i| list.item(i)?.downcast::<gdk::Monitor>().ok())
        .filter(gdk::Monitor::is_valid)
        .map(|monitor| {
            let g = monitor.geometry();
            Monitor {
                area: Rect::new(
                    g.x().into(),
                    g.y().into(),
                    g.width().into(),
                    g.height().into(),
                ),
                monitor,
            }
        })
        .filter(|m| !m.area.is_empty())
        .collect()
}

pub fn layout_of(monitors: &[Monitor]) -> Layout {
    Layout::new(monitors.iter().map(|m| m.area).collect())
}

/// The smallest monitor, and its scale: a window sized to fit it fits wherever the desktop puts
/// it.
pub fn smallest() -> Option<(Rect, f64)> {
    all()
        .into_iter()
        .min_by(|a, b| (a.area.width * a.area.height).total_cmp(&(b.area.width * b.area.height)))
        .map(|m| (m.area, m.monitor.scale()))
}
