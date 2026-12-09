//! The xdg-desktop-portal `ScreenCast` session that feeds a recording on Wayland.

use std::{os::fd::OwnedFd, path::PathBuf};

use ashpd::desktop::{
    CreateSessionOptions, PersistMode, ResponseError, Session,
    screencast::{
        CursorMode, OpenPipeWireRemoteOptions, Screencast, SelectSourcesOptions, SourceType,
        StartCastOptions,
    },
};
use ashpd::enumflags2::BitFlags;
use futures_util::StreamExt;
use gstreamer::glib;
use sharez_core::{Layout, Rect};

use crate::{Error, Result};

/// A running screencast. Dropping it ends the cast.
#[derive(Debug)]
pub(crate) struct Cast {
    session: Session<Screencast>,
    pub fd: OwnedFd,
    pub node: u32,
    /// The monitor being recorded, in logical coordinates, when the portal says.
    pub area: Option<Rect>,
    /// Every monitor shared, where known.
    pub shared: Vec<Rect>,
}

impl Cast {
    /// Resolves when the desktop ends the share (GNOME's "Stop sharing", say).
    pub async fn closed(&self) {
        match self.session.receive_closed().await {
            Ok(mut signals) => {
                signals.next().await;
            }
            // Without the signal, rely on the video source failing instead.
            Err(_) => std::future::pending().await,
        }
    }

    pub async fn close(self) {
        let _ = self.session.close().await;
    }
}

/// Where restore tokens are kept, so the share dialog only appears the first time a monitor is
/// recorded.
fn state_dir() -> PathBuf {
    std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| glib::home_dir().join(".local/state"))
        .join("sharez")
}

/// Restore tokens, each with the monitors it shares (`x,y,w,h` keys joined by `;`), one
/// `monitors token` a line. A token brings back exactly the monitors picked with it, so a region on
/// a monitor it doesn't share needs the dialog again; keeping each token with its monitors means
/// that happens once per monitor at most, and never if every monitor was picked at once.
fn tokens_path() -> PathBuf {
    state_dir().join("screencast-restore-tokens")
}

/// The single token versions before 0.2.8 kept, used for a monitor that has none of its own.
fn legacy_token_path() -> PathBuf {
    state_dir().join("screencast-restore-token")
}

fn key(r: Rect) -> String {
    format!(
        "{},{},{},{}",
        r.x.round(),
        r.y.round(),
        r.width.round(),
        r.height.round()
    )
}

#[derive(Debug, Default, PartialEq)]
struct Tokens(Vec<(Vec<String>, String)>);

impl Tokens {
    fn parse(text: &str) -> Self {
        Self(
            text.lines()
                .filter_map(|l| l.trim().split_once(' '))
                .map(|(k, t)| {
                    (
                        k.split(';').map(str::to_owned).collect(),
                        t.trim().to_owned(),
                    )
                })
                .filter(|(_, t)| !t.is_empty())
                .collect(),
        )
    }

    fn load() -> Self {
        std::fs::read_to_string(tokens_path())
            .map(|t| Self::parse(&t))
            .unwrap_or_default()
    }

    /// The token that shares `monitor`.
    fn get(&self, monitor: Rect) -> Option<&str> {
        let k = key(monitor);
        self.0
            .iter()
            .find(|(m, _)| m.contains(&k))
            .map(|(_, t)| t.as_str())
    }

    /// Keeps `token` for `monitors`. Tokens for any of the same monitors go: restoring one hands
    /// out a new token and the old one is spent.
    fn set(&mut self, monitors: &[Rect], token: Option<String>) {
        let keys: Vec<String> = monitors.iter().copied().map(key).collect();
        self.0.retain(|(m, _)| !m.iter().any(|k| keys.contains(k)));
        if let Some(token) = token.filter(|_| !keys.is_empty()) {
            self.0.push((keys, token));
        }
    }

    fn to_text(&self) -> String {
        self.0.iter().fold(String::new(), |mut out, (k, t)| {
            out.push_str(&k.join(";"));
            out.push(' ');
            out.push_str(t);
            out.push('\n');
            out
        })
    }

    fn save(&self) {
        let path = tokens_path();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(path, self.to_text());
    }
}

fn cancelled(e: ashpd::Error) -> Error {
    match e {
        ashpd::Error::Response(ResponseError::Cancelled) => Error::NoStream,
        other => Error::Portal(other),
    }
}

/// Starts sharing the monitor `region` (logical) is on. The desktop lets the user pick one or more
/// monitors; picking all of them once means no recording ever asks again. Otherwise each monitor
/// is asked for the first time it is recorded, and a restore token that doesn't share the
/// region's monitor makes the desktop ask again.
pub(crate) async fn open(region: Rect, layout: &Layout) -> Result<Cast> {
    let want = layout.monitor_for(&region);
    let mut tokens = Tokens::load();
    let token = want
        .and_then(|m| tokens.get(m).map(str::to_owned))
        .or_else(|| std::fs::read_to_string(legacy_token_path()).ok());
    let restoring = token.is_some();
    let (mut cast, mut new_token) = match start(token, region, layout, want).await {
        // KDE's picker also offers a new, empty virtual screen, and remembers it. Recording that
        // films only the wallpaper, so forget it and ask once more.
        Err(Error::VirtualScreen) if restoring => start(None, region, layout, want).await?,
        started => started?,
    };
    if restoring && cast.area.is_some_and(|a| a.intersection(&region).is_none()) {
        // The token shares other monitors (picked before the monitors changed, or the old single
        // token): ask which to share.
        cast.close().await;
        (cast, new_token) = start(None, region, layout, want).await?;
    }
    let shared = if cast.shared.is_empty() {
        want.into_iter().collect()
    } else {
        cast.shared.clone()
    };
    tokens.set(&shared, new_token);
    tokens.save();
    let _ = std::fs::remove_file(legacy_token_path());
    Ok(cast)
}

/// Of the shared monitors (`None` where the portal didn't say where), the one showing most of
/// `region`, or the first if none is known to.
fn pick(areas: &[Option<Rect>], region: Rect) -> usize {
    let overlap = |a: &Option<Rect>| {
        a.and_then(|a| a.intersection(&region))
            .map_or(0.0, |i| i.width * i.height)
    };
    areas
        .iter()
        .enumerate()
        .max_by(|(i, a), (j, b)| overlap(a).total_cmp(&overlap(b)).then(j.cmp(i)))
        .map_or(0, |(i, _)| i)
}

/// Where the shared monitor is. Portals report its logical size and usually its position; without
/// a position, the monitor of that size (the one the region is on, if more than one fits).
fn shared_area(
    size: Option<(i32, i32)>,
    position: Option<(i32, i32)>,
    layout: &Layout,
    want: Option<Rect>,
) -> Option<Rect> {
    let (w, h) = size?;
    let (w, h) = (f64::from(w), f64::from(h));
    if let Some((x, y)) = position {
        return Some(Rect::new(x.into(), y.into(), w, h));
    }
    let fits = |m: &Rect| (m.width - w).abs() <= 1.0 && (m.height - h).abs() <= 1.0;
    if let Some(want) = want.filter(fits) {
        return Some(want);
    }
    let mut same = layout.monitors.iter().copied().filter(fits);
    match (same.next(), same.next()) {
        (Some(only), None) => Some(only),
        // A single monitor without a layout: it starts at the origin.
        (None, None) if layout.monitors.is_empty() => Some(Rect::new(0.0, 0.0, w, h)),
        _ => None,
    }
}

async fn start(
    token: Option<String>,
    region: Rect,
    layout: &Layout,
    want: Option<Rect>,
) -> Result<(Cast, Option<String>)> {
    let proxy = Screencast::new().await?;
    let session = proxy
        .create_session(CreateSessionOptions::default())
        .await?;
    let cursor = if proxy
        .available_cursor_modes()
        .await
        .is_ok_and(|m| m.contains(CursorMode::Embedded))
    {
        CursorMode::Embedded
    } else {
        CursorMode::Hidden
    };
    proxy
        .select_sources(
            &session,
            SelectSourcesOptions::default()
                .set_cursor_mode(cursor)
                .set_sources(BitFlags::from(SourceType::Monitor))
                // Several at once, so one answer can cover every monitor.
                .set_multiple(true)
                .set_restore_token(token.as_deref().map(str::trim))
                .set_persist_mode(PersistMode::ExplicitlyRevoked),
        )
        .await?
        .response()
        .map_err(cancelled)?;
    let response = proxy
        .start(&session, None, StartCastOptions::default())
        .await?
        .response()
        .map_err(cancelled)?;
    let streams: Vec<_> = response
        .streams()
        .iter()
        .filter(|s| s.source_type() != Some(SourceType::Virtual))
        .collect();
    if streams.is_empty() {
        let _ = session.close().await;
        return Err(if response.streams().is_empty() {
            Error::NoStream
        } else {
            Error::VirtualScreen
        });
    }
    let restore = response.restore_token().map(str::to_owned);
    let areas: Vec<Option<Rect>> = streams
        .iter()
        .map(|s| {
            // With several streams a size alone can't say which monitor; only guess for one.
            let hint = want.filter(|_| streams.len() == 1);
            let position = s.position();
            if position.is_none() && streams.len() > 1 {
                return None;
            }
            shared_area(s.size(), position, layout, hint)
        })
        .collect();
    let chosen = pick(&areas, region);
    let area = areas[chosen];
    let node = streams[chosen].pipe_wire_node_id();
    let shared = areas.iter().flatten().copied().collect();
    let fd = proxy
        .open_pipe_wire_remote(&session, OpenPipeWireRemoteOptions::default())
        .await?;
    Ok((
        Cast {
            session,
            fd,
            node,
            area,
            shared,
        },
        restore,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_kept_with_the_monitors_they_share() {
        let left = Rect::new(0.0, 0.0, 2560.0, 1080.0);
        let right = Rect::new(2560.0, 0.0, 2560.0, 1080.0);
        let top = Rect::new(640.0, -2160.0, 3840.0, 2160.0);
        let mut t = Tokens::default();
        t.set(&[left], Some("a".into()));
        t.set(&[right], Some("b".into()));
        assert_eq!(t.get(left), Some("a"));
        assert_eq!(t.get(top), None);
        // Picking every monitor at once replaces both.
        t.set(&[left, right, top], Some("all".into()));
        assert_eq!(t.0.len(), 1);
        assert_eq!(t.get(top), Some("all"));
        assert_eq!(t.get(right), Some("all"));
        assert_eq!(Tokens::parse(&t.to_text()), t);
        // Restoring it hands out a new token for the same monitors.
        t.set(&[left, right, top], Some("all2".into()));
        assert_eq!(t.get(left), Some("all2"));
        t.set(&[right], None);
        assert_eq!(t.get(left), None);
    }

    #[test]
    fn the_stream_showing_the_region_is_recorded() {
        let left = Some(Rect::new(0.0, 2160.0, 2560.0, 1080.0));
        let right = Some(Rect::new(2560.0, 2160.0, 2560.0, 1080.0));
        let top = Some(Rect::new(640.0, 0.0, 3840.0, 2160.0));
        let region = Rect::new(3000.0, 2500.0, 400.0, 300.0);
        assert_eq!(pick(&[top, left, right], region), 2);
        assert_eq!(
            pick(&[top, left, right], Rect::new(1000.0, 100.0, 10.0, 10.0)),
            0
        );
        // Unknown positions: the first.
        assert_eq!(pick(&[None, None], region), 0);
    }

    #[test]
    fn a_shared_monitor_without_a_position_is_found_by_size() {
        let left = Rect::new(0.0, 0.0, 1920.0, 1080.0);
        let right = Rect::new(1920.0, 0.0, 2560.0, 1440.0);
        let twin = Rect::new(4480.0, 0.0, 1920.0, 1080.0);
        let l = Layout::new(vec![left, right, twin]);
        assert_eq!(shared_area(Some((2560, 1440)), None, &l, None), Some(right));
        // Two monitors that size: the one the region is on, or no guess.
        assert_eq!(
            shared_area(Some((1920, 1080)), None, &l, Some(twin)),
            Some(twin)
        );
        assert_eq!(shared_area(Some((1920, 1080)), None, &l, None), None);
        assert_eq!(
            shared_area(Some((1920, 1080)), Some((-1920, 0)), &l, None),
            Some(Rect::new(-1920.0, 0.0, 1920.0, 1080.0))
        );
        assert_eq!(
            shared_area(Some((800, 600)), None, &Layout::default(), None),
            Some(Rect::new(0.0, 0.0, 800.0, 600.0))
        );
    }
}
