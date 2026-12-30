# mezn-view

A lightweight image and comic archive viewer for Windows and Debian.
Borderless window, no toolbars: everything is in the right-click menu.

## Features

- Single-page and double-page views (cover alone, wide pages alone,
  optional right-to-left reading), fullscreen
- Every document opens in fit page: small images at native size on
  the background, large images shrunk to fit, never upscaled beyond
  100% (unless enabled). Actual size, fit width, fit content (trims
  uniform borders), step zoom, Ctrl+wheel zoom to cursor, and pinch
  zoom apply to the current document only
- Fixed window size and position across documents (remembered);
  drag any edge or corner to resize, with the image scaling live.
  The View menu can adapt the window to the image (Ctrl+4) or
  restore the default window size and position
- Mouse wheel: one notch turns one page; spinning faster pages
  proportionally faster. Fractional scroll streams (precision
  touchpads, touchscreens that report swipes as scrolling) turn
  exactly one page per gesture, and repeated gestures page
  repeatedly without waiting for the scroll stream to go quiet
- Rotation, auto-play with adjustable interval (a small status
  indicator shows while it runs), looping (on by default)
- Background: dark grey (default), black, or a custom hex color
  from the config file
- Progress overlay with page jump and clickable progress bar
- Animated images play in place, including inside archives
- Remembers settings and the last-read page per document
- Touch: swipe to turn one page at a time, tap zones, long-press
  menu, double-tap fullscreen, pinch zoom

## Install

Windows (x64 / ARM64) and Debian (amd64 / arm64) builds are on the
[Releases](https://github.com/cog200fvi/mezn-view/releases) page.
The Windows executable is a single portable file with no runtime
dependencies.

With [Scoop](https://scoop.sh):

```sh
scoop bucket add <bucket> https://github.com/cog200fvi/scoop
scoop install mezn-view
```

## Supported formats

Images: JPEG, PNG (including APNG), WebP, AVIF, JPEG XL, GIF, BMP, TGA.
Archives: ZIP and CBZ containing images. Opening an image pages through
the images in its folder.

## Shortcuts

| Key | Action |
| --- | --- |
| Up / Left / PageUp | Previous page |
| Down / Right / PageDown | Next page |
| Mouse wheel | Previous / next page (one notch per page; faster spin pages faster) |
| Home / End | First / last page |
| Space | Progress overlay, page input focused and selected; type a page number, Enter jumps |
| Ctrl+0 / 1 / 2 / 3 | Fit page / actual size / fit width / fit content |
| Ctrl+4 | Adapt window to image |
| + / - | Zoom in / out |
| Alt+1 / Alt+2 / Alt+3 | Rotate clockwise / 180° / counter-clockwise |
| Alt+0 | Reset rotation to the default orientation |
| Alt+Enter | Fullscreen |
| Alt+Space | Auto-play |
| Esc | Close overlay / exit fullscreen |

The downscale filter can be changed in the config file
(`resize_filter`: lanczos3, mitchell, catmullrom, hamming, bilinear,
box, or nearest; restart to apply). The custom background color is
set there too (`background_color`, a hex value like `#202020`, used
when the Background menu is set to custom; invalid values fall back
to the default dark grey).

Drag the window by the image when it fits; drag to pan when zoomed in.
Double-click toggles fullscreen. Drag files or folders onto the window
to open them.

## Build

Requires Rust (stable). On x86/x86_64, building the AVIF decoder's
assembly also requires [NASM](https://nasm.us).

```sh
cargo build --release
```

Linux build dependencies: `libxkbcommon-dev libwayland-dev libgl1-mesa-dev`.

Settings live in the platform config directory
(`mezn-view/settings.json`); if a `mezn-view.json` file exists next to
the executable, it is used instead (portable mode).

For input diagnostics, run with `MEZN_VIEW_DEBUG_INPUT=1` to append
touch, pointer, and wheel events to `input-debug.log` next to the
settings file.

## License

MIT
