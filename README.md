<p align="center">
  <img src="assets/logo.png" alt="MyTube" width="112">
</p>

<h1 align="center">MyTube</h1>

<p align="center">
  A fast, native YouTube desktop client built with Rust, GPUI, and libmpv.<br>
  No browser, no ads, lightweight memory footprint, and a clean YouTube-inspired desktop UI.
</p>

<p align="center">
  <img src="https://img.shields.io/badge/platform-Windows%20%7C%20Linux%20%7C%20macOS-0078D6" alt="Windows, Linux, and macOS">
  <img src="https://img.shields.io/github/v/release/kieenn/MyTube?sort=semver&label=release&color=FF0033" alt="Latest release">
  <img src="https://img.shields.io/badge/built%20with-Rust%20%26%20GPUI-B7410E" alt="Built with Rust & GPUI">
  <img src="https://img.shields.io/badge/license-MIT-green" alt="MIT license">
</p>

<p align="center">
  Published by <strong>Mai Nguyen Trung Kien</strong>
</p>

---

## Highlights

- **100% Ad-Free & Native Performance:** Plays video streams directly via `libmpv` with hardware decoding (up to 4K 60fps, AV1/VP9/H.264) and GPU-accelerated GPUI rendering — roughly 2–3× lighter on RAM than Chrome/Edge.
- **YouTube Premium-Grade Experience (Free):** Background playback, Audio-only mode, Picture-in-Picture, 1080p Enhanced Bitrate, Music Mode, local & YouTube playlists, and video/audio/subtitle downloads (`yt-dlp`).
- **Clean YouTube-Style Desktop UI:**
  - Crisp native-vector **MyTube** branding & unified pill search bar (`Ctrl+K` quick focus).
  - Compact YouTube-style view counts (`▷ 129K`, `▷ 1.2M`), borderless hover cards, quick **Watch later** & **Add to queue** thumbnail hover buttons, and playlist **▶ Play all** overlays.
  - Authentic YouTube player controls with filled icons, red `4K`/`HD` quality badges, always-visible red scrubber dot, 1-click Ambient Mode toggle, and a compact Mix/Queue panel with scrollbar.
  - Fast video page loading with hover prefetch caching for both video streams and watch-page metadata.
- **Privacy & Built-In Enhancements:** SponsorBlock, DeArrow, Return YouTube Dislike, local SQLite history & subscriptions, and optional Google sign-in to sync your YouTube Home, History, Subscriptions, and Playlists.

---

## Download & Install

Download the latest release from the [Releases page](https://github.com/kieenn/MyTube/releases):

### macOS (Apple Silicon)
- **Installer (`MyTube-1.0.0-macos-arm64.pkg` — Recommended):** Double-click to install MyTube directly to **Applications** (`libmpv` is bundled and ready to play — no Terminal or Homebrew needed).
- **1-Line Terminal Install (no Gatekeeper prompt):**
  ```bash
  curl -fsSL https://raw.githubusercontent.com/kieenn/MyTube/main/packaging/macos/install.sh | bash
  ```
- **DMG (`MyTube-1.0.0-macos-arm64.dmg`):** Open the DMG and drag **MyTube.app** into **Applications**. If downloaded via browser, run `xattr -cr /Applications/MyTube.app` once.

### Windows (x64)
- **Installer (`MyTube-1.0.0-setup.exe`):** Double-click to install MyTube with Start Menu & Desktop shortcuts (no admin rights required).
- **Portable ZIP (`MyTube-1.0.0-windows-x64.zip`):** Extract the entire folder and run `mytube.exe` directly.

---

## Building from Source

### Prerequisites
- [Rust](https://rustup.rs/) (stable toolchain)
- `libmpv`:
  - **Windows:** Place `libmpv-2.dll` in `third_party/mpv/libmpv-2.dll` (or next to `mytube.exe`).
  - **macOS:** `brew install mpv`
  - **Linux:** Install your distro's `libmpv` development package (e.g. `libmpv-dev` / `mpv`).

### Build & Run
```bash
cargo run --release
```

The optimized binary is written to `target/release/mytube.exe` (Windows) or `target/release/mytube` (macOS/Linux).

---

## Credits & License

- Publisher: **Mai Nguyen Trung Kien** ([@kieenn](https://github.com/kieenn))
- Based on [Stream Tube Desktop](https://github.com/Avaneesh-Inamdar/Stream-Tube-Desktop), licensed under the [MIT License](LICENSE).
