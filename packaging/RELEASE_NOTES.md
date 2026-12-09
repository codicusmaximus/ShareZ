ShareZ captures screenshots and recordings of regions, windows and elements inside windows on Linux, with global shortcuts and a tray icon. It works on Wayland (GNOME and KDE Plasma) and X11.

## What's new

- **Multiple monitors work.** ShareZ used to squeeze the screenshot of every monitor onto one of them, so region capture looked wrong and picked the wrong spot on any setup with more than one screen. The region overlay now covers each monitor on its own, at its own size and scale, and you can drag a region from one monitor onto another. The magnifier and size label stay on the monitor you're pointing at, and the capture flash covers every screen. Monitors above, below or left of your main one, monitors of different sizes, and mixed scaling (a 4K at 200 % next to 1080p screens) all work.
- **Share every screen once for recordings.** On Wayland the desktop asks which screen to share the first time you record. It used to remember just that one, and recording on another monitor failed with "The region isn't on the screen that was shared". Now you can select every screen in that dialog, and ShareZ records whichever one your region is on without asking again. To get the dialog back after upgrading, delete `~/.local/state/sharez/screencast-restore-token` or record on a monitor you hadn't shared. A region that spans two monitors records the part on the monitor that has most of it, and the red outline shows exactly what's recorded.
- **The annotator fits on your screen.** It sizes itself to fit your smallest monitor, so it's never larger than the screen it opens on.
- **Recordings copy on GNOME 51.** On Fedora 45 a finished recording often wasn't copied, because GNOME wouldn't give ShareZ's copy window focus and Wayland ignores a clipboard set without it. ShareZ now gets focus reliably before copying. Log out and back in once after upgrading so GNOME loads the updated extension.
- **A warning when an old helper is in the way.** An old copy of ShareZ's GNOME extension in `~/.local/share` (from `install.sh` or a hand install) hides the packaged one, and GNOME refuses to load it once it's out of date. The recording outline, copying recordings and window snapping then quietly stopped working. ShareZ now shows a notification naming the folder to delete.
- **Plain-key hotkeys work inside the ShareZ window.** A hotkey set to a key with no modifier, like Print, now also works while the ShareZ window is focused.
- **Move a region while you draw it.** Hold Ctrl while dragging out a region to move the whole box with the pointer, with a magnifier on every corner so you can line up each edge. Let go of Ctrl to keep resizing from where you moved it.
- **Alt sends a capture straight to the annotator.** Hold Alt as you release the mouse and the screenshot opens in the annotator instead of doing the hotkey's usual step.
- **Recording outline works on GNOME 51.** Fedora 45's GNOME refused to load ShareZ's top-bar extension, so the outline around a recording disappeared. ShareZ now supports it.
- **Screenshots start much faster on GNOME.** The region overlay used to take a couple of seconds to appear on a big or busy screen, because GNOME encoded the whole screen as one image before ShareZ could show it. ShareZ's top-bar extension now grabs the screen itself, split into pieces that are prepared at the same time, and the overlay no longer waits for slow apps before it lets you pick a window. Log out and back in once after upgrading so GNOME loads the updated extension.
- **Recordings copy on GNOME.** Stopping a recording from the top bar, a shortcut or the tray sometimes left the clipboard holding whatever was there before. The copied recording now always lands on the clipboard.
- **Recordings paste into Discord and Telegram.** Pasting a copied recording into Discord, Telegram or some Flatpak apps did not attach the video. ShareZ now offers the file the way those apps expect, so it arrives as an attachment you can send.
- **Sharper recordings when lots is moving.** MP4 recordings of scrolling, video or fast window movement could turn blocky, because the encoder was held to a low bitrate. It now spends what the picture needs, so busy recordings stay clear.
- **Screenshots never replace each other.** Two screenshots or recordings saved in the same second used to share a name, and the second one overwrote the first. The second now gets `_2`, the third `_3`, and so on.
- **Safer handling of capture data.** ShareZ refuses absurdly large or malformed images instead of trying to load them, and keeps its temporary KDE scripts in your private runtime folder.
- **KDE recordings show your screen again.** KDE's screen-share picker also offers an empty virtual screen, and once it was picked every recording showed only the wallpaper. ShareZ now notices that and asks again, so pick one of your screens.
- **Recordings now paste.** When a recording finishes, ShareZ copies the video file itself to the clipboard, so you can paste it into Files, a chat app or an email. On Wayland, pasting used to do nothing. A Record Region hotkey can be set to **Save and Copy** or **Save Only**, and a recording you didn't copy gets a **Copy** button on its notification.

Also in 0.2, if you are coming from 0.1:

- **An annotator, ported from ShareX's image editor.** Draw rectangles, ellipses, arrows, lines and freehand; add outlined or boxed text, speech balloons and numbered steps; blur, pixelate or highlight anything private; magnify, crop, rotate and flip. It has ShareX's 17 tools, their toolbar options and keys, plus undo and redo. Open it from the after-capture popup (**E**), from a hotkey set to **Open in Annotator**, or on any image with `sharez --annotate FILE`.
- **Hotkeys you can edit.** Under **Hotkeys** in the ShareZ window, change, add or delete hotkeys. Each one picks what to capture (a region, the whole screen, the last region, or a recording) and what to do with a screenshot (save and copy, copy only, save only, open in the annotator, or ask).
- **An after-capture popup** shows the screenshot and asks what to do with it: save and copy (Enter), annotate (E), copy (C), save (S), save as (A), save and open it (O), or discard (Esc).
- **New default hotkeys:** Print captures the whole screen and Super+Shift+S captures a region, then asks. Ctrl+Print and Ctrl+Shift+Print still capture a region and record. If you're upgrading, your existing keys stay as they were.
- **Capture Screen** is now in the top-bar and tray menu.

## Install

Download the one file for your distribution from the list below, then install it with your package manager from the folder you saved it in. The package manager installs everything ShareZ needs; there is nothing to build.

| Distribution | Download | Install |
|---|---|---|
| Ubuntu 24.04 or newer, Debian 13 or newer, Linux Mint 22, Pop!_OS 24.04 | `sharez_*_amd64.deb` | `sudo apt install ./sharez_*_amd64.deb` |
| Fedora 40 or newer | `sharez-*.x86_64.rpm` | `sudo dnf install ./sharez-*.x86_64.rpm` |
| Arch Linux, EndeavourOS, Manjaro | `sharez-*-x86_64.pkg.tar.zst` | `sudo pacman -U ./sharez-*-x86_64.pkg.tar.zst` |

Older releases (Debian 12, Ubuntu 22.04) are not supported: their GTK is too old.

Then open **ShareZ** from your app launcher.

**On GNOME**, log out and back in once after installing. ShareZ comes with a small GNOME Shell extension that gives it its top-bar icon and lets it see windows, and GNOME only notices new extensions at login. ShareZ turns it on by itself the next time it starts.

**The first screenshot** asks whether ShareZ may take screenshots; allow it once and it won't ask again.

**Upgrading?** Install the new file the same way; your settings and hotkeys are kept. ShareZ keeps running in the background, so quit it from its top-bar or tray icon (**Quit**) afterwards, or log out and back in, for the new version to start. On GNOME, logging out and back in also loads the updated top-bar extension. If you once installed ShareZ with the repository's `install.sh`, remove that copy first (`rm ~/.local/bin/sharez ~/.local/share/applications/io.github.codicusmaximus.ShareZ.desktop`), because it takes priority over the package.

### Optional: MP4 recordings

Out of the box ShareZ records WebM video, which plays everywhere modern. If you'd rather have MP4 (H.264), install these. Ubuntu and Debian already did if your package manager installs recommended packages (the default), and Fedora did on its own.

- Ubuntu / Debian: `sudo apt install gstreamer1.0-plugins-ugly gstreamer1.0-plugins-bad gstreamer1.0-libav`
- Fedora: `sudo dnf install gstreamer1-plugin-openh264 gstreamer1-plugins-bad-free`
- Arch: `sudo pacman -S --asdeps gst-plugins-ugly gst-plugins-bad gst-libav`

## Using it

| Hotkey | Does |
|---|---|
| Print | Captures the whole screen |
| Ctrl+Print | Captures a region |
| Super+Shift+S | Captures a region, then asks what to do with it |
| Ctrl+Shift+Print | Starts or stops recording a region |

- On GNOME and KDE the desktop asks you to confirm the shortcuts the first time. Both desktops use Print for their own screenshot tool, so to give it to ShareZ, move theirs to another key first (on GNOME: Settings → Keyboard → View and Customize Shortcuts → Screenshots).
- Hover a window or a button and click to capture just that, or drag to draw a region. Screenshots are copied to the clipboard and saved in Pictures/ShareZ; recordings go to Videos/ShareZ.
- Change any of this under **Hotkeys** in the ShareZ window.
- Closing the window keeps ShareZ running in the top bar or tray. Turn on **Start at Login** to have it ready every time.

## Uninstall

- Ubuntu / Debian: `sudo apt remove sharez`
- Fedora: `sudo dnf remove sharez`
- Arch: `sudo pacman -R sharez`

## Feedback

Found a problem or have an idea? Open an issue at https://github.com/codicusmaximus/ShareZ/issues and say which distribution and desktop you use.
