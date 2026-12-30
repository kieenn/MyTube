<div align="center">

<img src="assets/readme-logo.png" alt="NetTube Logo" width="140" />

# NetTube

**All-in-One Native Desktop Entertainment Suite — MyTube + NETFLIM**

Built in **Rust + GPUI** with native `libmpv` playback, YouTube TV Cast, and seamless macOS `WKWebView` integration for NETFLIM.

[![Release](https://img.shields.io/github/v/release/kieenn/NetTube?color=E50914&style=flat-square)](https://github.com/kieenn/NetTube/releases/latest)
[![macOS](https://img.shields.io/badge/macOS-Apple%20Silicon%20(11%2B)-000000?style=flat-square&logo=apple)](https://github.com/kieenn/NetTube/releases/latest)
[![Windows](https://img.shields.io/badge/Windows-x64-0078D6?style=flat-square&logo=windows)](https://github.com/kieenn/NetTube/releases/latest)
[![License](https://img.shields.io/github/license/kieenn/NetTube?style=flat-square)](LICENSE)

</div>

---

## Highlights

- **Modular Multi-App Hub & Instant Switcher (`⊞`)** — Launch into **MyTube** or **NETFLIM** from a clean startup Hub, and switch between apps in one click with a unified floating switcher menu.
- **MyTube (Native Rust + `libmpv`)**
  - Ad-free YouTube playback with hardware-accelerated `libmpv` (bundled for macOS 11+ Apple Silicon, no Homebrew required).
  - **Watch on TV (YouTube Cast)** — Cast videos and playlists straight from the YouTube app on iPhone/Android over Wi-Fi or TV Link Code.
  - **Music Mode**, Picture-in-Picture, SponsorBlock, DeArrow, Chapters, Quality & Speed controls, Downloads, and Offline History.
- **NETFLIM (Native macOS `WKWebView`)**
  - 100% live [`netflim.vercel.app`](https://netflim.vercel.app) experience with full animations, Watch Party, notifications, and EN/VI language support.
  - **1-Click Browser Google OAuth** — Sign in with your already-logged-in browser session and bounce straight back into NetTube automatically.
  - Auto-pauses media when switching back to MyTube and remembers your session across restarts.
- **Native macOS Polish** — Centered squircle Dock icon, native traffic lights alignment, double-click titlebar zoom/restore, and `⌘K` search shortcut.

---

## Installation (macOS — Apple Silicon)

### Option 1: One-click `.pkg` Installer *(Recommended)*
1. Download **`NetTube-1.0.0-macos-arm64.pkg`** from [Releases](https://github.com/kieenn/NetTube/releases/latest).
2. Right-click the `.pkg` → **Open** → click **Continue** → **Install**.
3. Open **NetTube** from `/Applications` or Spotlight (`⌘ + Space`).

> The `.pkg` installer automatically bundles `libmpv` (macOS 11+) and clears quarantine attributes so you don't need Homebrew or Terminal commands.

### Option 2: 1-Line Terminal Install
```bash
curl -fsSL https://raw.githubusercontent.com/kieenn/NetTube/main/packaging/macos/install.sh | bash
```

### Option 3: `.dmg` Disk Image
Download **`NetTube-1.0.0-macos-arm64.dmg`** from [Releases](https://github.com/kieenn/NetTube/releases/latest) and drag **NetTube.app** into **Applications**.
If macOS shows a Gatekeeper warning for unsigned apps:
```bash
xattr -cr /Applications/NetTube.app
```

---

## Installation (Windows — x64)

Download from [Releases](https://github.com/kieenn/NetTube/releases/latest):
- **Installer:** `NetTube-1.0.0-windows-x64-setup.exe` *(or `MyTube-1.0.0-setup.exe`)*
- **Portable:** `NetTube-1.0.0-windows-x64.zip` *(extract and run)*

---

## Build from Source (macOS)

```bash
git clone https://github.com/kieenn/NetTube.git
cd NetTube
cargo build --release
./packaging/macos/package.sh
```

Output installers are written to `dist/`:
- `dist/NetTube-<version>-macos-arm64.pkg`
- `dist/NetTube-<version>-macos-arm64.dmg`

---

## Author

- **Mai Nguyen Trung Kien** ([@kieenn](https://github.com/kieenn))

## License

MIT — see [LICENSE](LICENSE).
