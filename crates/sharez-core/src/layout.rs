//! The monitors and how they sit in the desktop's logical space.
//!
//! Every desktop ShareZ supports describes monitors in one shared logical space, which may start
//! anywhere (a monitor left of or above the primary one can sit at negative coordinates) and need
//! not be a rectangle (a 1080p screen next to a 1440p one leaves a strip that is on no monitor).
//! A frozen frame covers the bounding box of every monitor at one scale, the largest any monitor
//! uses: GNOME's stage, KWin's workspace screenshot and the X11 root window all work that way.

use crate::geom::{Mapping, Rect};

/// The desktop's monitors in logical pixels.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Layout {
    pub monitors: Vec<Rect>,
}

impl Layout {
    #[must_use]
    pub fn new(monitors: Vec<Rect>) -> Self {
        Self {
            monitors: monitors.into_iter().filter(|m| !m.is_empty()).collect(),
        }
    }

    /// The smallest rectangle that holds every monitor. `None` without monitors.
    #[must_use]
    pub fn bounds(&self) -> Option<Rect> {
        self.monitors.iter().copied().reduce(|a, b| a.union(&b))
    }

    /// The monitor under a point, if any.
    #[must_use]
    pub fn monitor_at(&self, x: f64, y: f64) -> Option<Rect> {
        self.monitors.iter().copied().find(|m| m.contains(x, y))
    }

    /// The monitor under a point, or the one nearest it when the point is on none (in the gap
    /// a smaller monitor leaves, say).
    #[must_use]
    pub fn monitor_nearest(&self, x: f64, y: f64) -> Option<Rect> {
        self.monitor_at(x, y).or_else(|| {
            self.monitors
                .iter()
                .copied()
                .min_by(|a, b| a.distance_to(x, y).total_cmp(&b.distance_to(x, y)))
        })
    }

    /// The monitor that shows most of `r`, or the one nearest its centre if none shows any.
    #[must_use]
    pub fn monitor_for(&self, r: &Rect) -> Option<Rect> {
        let overlap = |m: &Rect| m.intersection(r).map_or(0.0, |i| i.width * i.height);
        let best = self
            .monitors
            .iter()
            .copied()
            .max_by(|a, b| overlap(a).total_cmp(&overlap(b)))?;
        if overlap(&best) > 0.0 {
            Some(best)
        } else {
            let (cx, cy) = r.centre();
            self.monitor_nearest(cx, cy)
        }
    }

    /// How a frozen frame of `width`×`height` buffer pixels maps onto the desktop.
    ///
    /// The frame should cover [`Layout::bounds`] at one scale. If it doesn't (no monitors were
    /// listed, or the frame's shape doesn't match theirs), the frame is taken to start at the
    /// bounds' corner (or 0,0) at the scale its width gives, which is what a single monitor
    /// always got.
    #[must_use]
    pub fn frame_mapping(&self, width: u32, height: u32) -> Mapping {
        let (w, h) = (f64::from(width.max(1)), f64::from(height.max(1)));
        let fallback = |x: f64, y: f64, scale: f64| Mapping {
            logical: Rect::new(x, y, w / scale, h / scale),
            buffer_width: width,
            buffer_height: height,
        };
        let Some(bounds) = self.bounds() else {
            return fallback(0.0, 0.0, 1.0);
        };
        let (sx, sy) = (w / bounds.width, h / bounds.height);
        // Each side is a whole number of pixels, so the two scales differ by rounding alone.
        let rounding = 1.0 / bounds.width.min(bounds.height) + 0.002;
        if ((sx - sy) / sx).abs() <= rounding {
            Mapping {
                logical: bounds,
                buffer_width: width,
                buffer_height: height,
            }
        } else {
            fallback(bounds.x, bounds.y, sx)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom::PixelRect;

    /// A 2× 4K laptop panel on the left, a 1× 1080p screen on the right, top-aligned.
    fn mixed() -> Layout {
        Layout::new(vec![
            Rect::new(0.0, 0.0, 1920.0, 1080.0),
            Rect::new(1920.0, 0.0, 1920.0, 1080.0),
        ])
    }

    #[test]
    fn bounds_cover_every_monitor_even_at_negative_origins() {
        let l = Layout::new(vec![
            Rect::new(0.0, 0.0, 2560.0, 1440.0),
            Rect::new(-1920.0, 360.0, 1920.0, 1080.0),
            Rect::new(0.0, -1080.0, 1920.0, 1080.0),
        ]);
        assert_eq!(
            l.bounds(),
            Some(Rect::new(-1920.0, -1080.0, 4480.0, 2520.0))
        );
        assert_eq!(l.monitor_at(-5.0, 400.0), Some(l.monitors[1]));
        assert_eq!(l.monitor_at(-5.0, 100.0), None);
        // Above the left monitor, which is on no monitor: the left one is nearest.
        assert_eq!(l.monitor_nearest(-1000.0, 300.0), Some(l.monitors[1]));
    }

    #[test]
    fn empty_monitors_are_dropped() {
        let l = Layout::new(vec![Rect::new(0.0, 0.0, 0.0, 0.0)]);
        assert_eq!(l.monitors, Vec::<Rect>::new());
        assert_eq!(l.bounds(), None);
    }

    #[test]
    fn a_frame_at_the_largest_scale_maps_onto_the_bounds() {
        // GNOME's stage at 2×: 7680×2160 buffer pixels for 3840×1080 logical.
        let m = mixed().frame_mapping(7680, 2160);
        assert_eq!(m.logical, Rect::new(0.0, 0.0, 3840.0, 1080.0));
        assert_eq!(
            m.to_pixels(&Rect::new(1920.0, 0.0, 100.0, 100.0)),
            Some(PixelRect {
                x: 3840,
                y: 0,
                width: 200,
                height: 200
            })
        );
        assert_eq!(m.to_buffer(1930.0, 5.0), (3860.0, 10.0));
    }

    #[test]
    fn a_frame_offset_like_the_desktop() {
        let l = Layout::new(vec![
            Rect::new(0.0, 0.0, 1920.0, 1080.0),
            Rect::new(-1280.0, 0.0, 1280.0, 1024.0),
        ]);
        let m = l.frame_mapping(3200, 1080);
        assert_eq!(m.logical, Rect::new(-1280.0, 0.0, 3200.0, 1080.0));
        assert_eq!(m.to_logical(0.0, 0.0), (-1280.0, 0.0));
        let r = m.to_logical_rect(PixelRect {
            x: 1280,
            y: 10,
            width: 20,
            height: 30,
        });
        assert_eq!(r, Rect::new(0.0, 10.0, 20.0, 30.0));
    }

    #[test]
    fn fractional_bounds_tolerate_rounding() {
        // 1671.0×1114.0 at 135 % next to a 1920×1080 at 100 %: bounds 3591×1114, frame at 1.35.
        let l = Layout::new(vec![
            Rect::new(0.0, 0.0, 1671.0, 1114.0),
            Rect::new(1671.0, 0.0, 1920.0, 1080.0),
        ]);
        let m = l.frame_mapping(4848, 1504);
        assert_eq!(m.logical, Rect::new(0.0, 0.0, 3591.0, 1114.0));
    }

    #[test]
    fn a_frame_that_doesnt_fit_falls_back_to_its_own_size() {
        assert_eq!(
            Layout::default().frame_mapping(800, 600).logical,
            Rect::new(0.0, 0.0, 800.0, 600.0)
        );
        // Only one of two monitors was captured: keep the scale its width implies.
        let m = mixed().frame_mapping(3840, 2160);
        assert_eq!(m.logical, Rect::new(0.0, 0.0, 3840.0, 2160.0));
    }

    #[test]
    fn the_monitor_that_shows_most_of_a_region() {
        let l = mixed();
        let r = Rect::new(1800.0, 100.0, 300.0, 100.0);
        assert_eq!(l.monitor_for(&r), Some(l.monitors[1]));
        let r = Rect::new(1700.0, 100.0, 300.0, 100.0);
        assert_eq!(l.monitor_for(&r), Some(l.monitors[0]));
        let off = Rect::new(5000.0, 100.0, 10.0, 10.0);
        assert_eq!(l.monitor_for(&off), Some(l.monitors[1]));
    }
}
