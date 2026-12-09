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
    /// The shared monitor in logical coordinates, when the portal says.
    pub area: Option<Rect>,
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

/// One token per monitor, keyed by the monitor's logical rectangle, one `x,y,w,h token` a line.
/// A restore token brings back the monitor that was picked with it, so with one token for every
/// monitor a region on another monitor would always need the dialog again.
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
struct Tokens(Vec<(String, String)>);

impl Tokens {
    fn parse(text: &str) -> Self {
        Self(
            text.lines()
                .filter_map(|l| l.trim().split_once(' '))
                .map(|(k, t)| (k.to_owned(), t.trim().to_owned()))
                .filter(|(_, t)| !t.is_empty())
                .collect(),
        )
    }

    fn load() -> Self {
        std::fs::read_to_string(tokens_path())
            .map(|t| Self::parse(&t))
            .unwrap_or_default()
    }

    fn get(&self, monitor: Rect) -> Option<&str> {
        let k = key(monitor);
        self.0
            .iter()
            .find(|(m, _)| *m == k)
            .map(|(_, t)| t.as_str())
    }

    fn set(&mut self, monitor: Rect, token: Option<String>) {
        let k = key(monitor);
        self.0.retain(|(m, _)| *m != k);
        if let Some(token) = token {
            self.0.push((k, token));
        }
    }

    fn to_text(&self) -> String {
        self.0.iter().fold(String::new(), |mut out, (k, t)| {
            out.push_str(k);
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

/// Starts sharing the monitor `region` (logical) is on. The first time a monitor is recorded, the
/// desktop asks which one to share; after that its restore token brings it back without asking.
/// If the token brings back a monitor the region isn't on, the desktop asks again.
pub(crate) async fn open(region: Rect, layout: &Layout) -> Result<Cast> {
    let want = layout.monitor_for(&region);
    let mut tokens = Tokens::load();
    let token = want
        .and_then(|m| tokens.get(m).map(str::to_owned))
        .or_else(|| std::fs::read_to_string(legacy_token_path()).ok());
    let restoring = token.is_some();
    let (mut cast, mut new_token) = match start(token, layout, want).await {
        // KDE's picker also offers a new, empty virtual screen, and remembers it. Recording that
        // films only the wallpaper, so forget it and ask once more.
        Err(Error::VirtualScreen) if restoring => start(None, layout, want).await?,
        started => started?,
    };
    if restoring && cast.area.is_some_and(|a| a.intersection(&region).is_none()) {
        // Restored a different monitor (one the token was saved for before the monitors
        // changed, or the old single token): ask which one to share.
        cast.close().await;
        (cast, new_token) = start(None, layout, want).await?;
    }
    if let Some(area) = cast.area.or(want) {
        tokens.set(area, new_token);
        tokens.save();
        let _ = std::fs::remove_file(legacy_token_path());
    }
    Ok(cast)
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
                .set_multiple(false)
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
    let stream = response.streams().first().ok_or(Error::NoStream)?;
    if stream.source_type() == Some(SourceType::Virtual) {
        let _ = session.close().await;
        return Err(Error::VirtualScreen);
    }
    let restore = response.restore_token().map(str::to_owned);
    let area = shared_area(stream.size(), stream.position(), layout, want);
    let node = stream.pipe_wire_node_id();
    let fd = proxy
        .open_pipe_wire_remote(&session, OpenPipeWireRemoteOptions::default())
        .await?;
    Ok((
        Cast {
            session,
            fd,
            node,
            area,
        },
        restore,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_kept_per_monitor() {
        let left = Rect::new(0.0, 0.0, 1920.0, 1080.0);
        let right = Rect::new(1920.0, 0.0, 2560.0, 1440.0);
        let mut t = Tokens::default();
        t.set(left, Some("a".into()));
        t.set(right, Some("b".into()));
        t.set(left, Some("c".into()));
        assert_eq!(t.get(left), Some("c"));
        assert_eq!(t.get(right), Some("b"));
        assert_eq!(Tokens::parse(&t.to_text()), t);
        t.set(right, None);
        assert_eq!(t.get(right), None);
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
