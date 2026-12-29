<p align="center">
  <img src="assets/logo.png" alt="MyTube" width="108">
</p>

<h1 align="center">MyTube</h1>

<p align="center">
  A fast, clean, native YouTube desktop client built in Rust + GPUI.<br>
  No browser, no ads, lightweight memory footprint, and a refined YouTube-style UI.
</p>

<p align="center">
  <img src="https://img.shields.io/badge/platform-Windows%20%7C%20Linux%20%7C%20macOS-0078D6" alt="Windows, Linux, and macOS">
  <img src="https://img.shields.io/github/v/release/kieenn/MyTube?include_prereleases&sort=semver&label=release" alt="Latest release">
  <img src="https://img.shields.io/badge/built%20with-Rust%20%26%20GPUI-FF0033" alt="Built with Rust & GPUI">
  <img src="https://img.shields.io/badge/license-MIT-green" alt="MIT license">
</p>

## Download & Install

Grab the latest Windows release from the **[Releases page](https://github.com/kieenn/MyTube/releases)**:

- **Windows Portable (`.zip`)**: Extract the entire ZIP folder and run `mytube.exe` (`libmpv-2.dll` is bundled alongside the executable).
- **Windows Installer (`-setup.exe`)**: Per-user installer with Start Menu and optional Desktop shortcut (no Administrator prompt required).

## Highlights

- **Zero Ads, Native Performance**: Direct video streaming via `libmpv` (up to 4K60, AV1/VP9/H.264, hardware decoding) and GPU-accelerated UI via GPUI — uses a fraction of the RAM of a browser tab.
- **Refined YouTube-Style Desktop UI**:
  - Crisp native-vector Play badge, balanced header layout, unified pill search bar with `Ctrl+K` shortcut, and 1-click Dark/Light theme toggle.
  - Compact YouTube-style view counts (`▷ 1.2M  2d ago`), borderless hover cards, quick **Watch later** & **Add to queue** thumbnail hover actions, and playlist hover overlays.
  - Clean YouTube-style player controls with filled icons, red `4K`/`HD` badges, rounded YouTube-red progress bar with scrubber dot, and a compact scrollable Mix/Queue panel.
  - Fast video opening with background watch-page metadata prefetching on hover.
- **All Premium-Class Features Built In**:
  - Background playback, Audio-only mode, Picture-in-Picture (in-app miniplayer or floating window), Theater mode, Music Mode, and video/audio/subtitle downloads (`yt-dlp`).
  - SponsorBlock, DeArrow, Return YouTube Dislike, Google account sync (Home, Subscriptions, History, Watch Later, Playlists), and multi-tab browsing.

## Build from Source

### Prerequisites
- [Rust](https://rustup.rs/) (stable toolchain)
- **Windows**: Place `libmpv-2.dll` in `third_party/mpv/libmpv-2.dll` (or next to the built `mytube.exe`).
- **Linux**: Install `libmpv` (e.g. `libmpv2` / `mpv`) from your distro's package manager.
- **macOS**: `brew install mpv`.

### Run & Build
```bash
# Development run
cargo run

# Optimized release build
cargo build --release
```

The compiled executable is output to `target/release/mytube.exe` (Windows) or `target/release/mytube` (Linux/macOS).

## Publisher & Credits

- **Maintainer / Publisher**: [kieenn](https://github.com/kieenn)
- **License**: [MIT](LICENSE)
- **Upstream Attribution**: Customized and built upon the open-source [Stream Tube Desktop](https://github.com/Avaneesh-Inamdar/Stream-Tube-Desktop) project (MIT License).
