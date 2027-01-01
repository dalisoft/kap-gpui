<p align="center">
  <img src="packaging/kap.png" height="96" alt="Kap icon">
  <h3 align="center">Kap GPUI</h3>
  <p align="center">Kap, the open-source screen recorder, rewritten in Rust and GPUI for macOS, Linux and Windows</p>
  <p align="center"><a href="https://app.circleci.com/pipelines/github/dalisoft/kap-gpui"><img src="https://circleci.com/gh/dalisoft/kap-gpui/tree/main.svg?style=shield" alt="Build status"></a> <a href="https://github.com/dalisoft/kap-gpui/releases"><img src="https://img.shields.io/github/downloads/dalisoft/kap-gpui/total?label=downloads" alt="Downloads on all systems"></a></p>
</p>

> This is a **fork of [Kap](https://github.com/wulkano/kap)** by [Wulkano](https://wulkano.com). It contains fixes and a full rewrite from Electron to Rust and [GPUI](https://www.gpui.rs), to make Kap cross-platform and faster. It is not an official Kap release, so please report problems [here](https://github.com/dalisoft/kap-gpui/issues) and not to the original project.

## Installation

Kap is free for everyone, without an account, watermarks or time limits.

### macOS with Homebrew

You need macOS 13 or later and [Homebrew](https://brew.sh).

```sh
brew install --cask dalisoft/tap/kap-gpui
```

| To | Run |
| --- | --- |
| Update Kap | `brew upgrade --cask kap-gpui` |
| Remove Kap | `brew uninstall --cask kap-gpui` |
| Remove Kap, its settings and its plugins | `brew uninstall --zap --cask kap-gpui` |

None of them deletes your recordings. The app is called `Kap.app`, like the original. If you have that one from Homebrew, remove it first with `brew uninstall --cask kap`.

The builds are not notarized by Apple. So that Kap opens without a warning, Homebrew removes the mark of a download (`com.apple.quarantine`) from it. If you install it from a `.dmg` file and macOS refuses to open it, go to **System Settings → Privacy & Security** and choose **Open Anyway**.

### Windows with winget

You need Windows 10 or later. This installs the [package](https://github.com/microsoft/winget-pkgs/tree/master/manifests/d/dalisoft/Kap-GPUI):

```powershell
winget install dalisoft.Kap-GPUI
```

To update Kap, run `winget upgrade dalisoft.Kap-GPUI`. Microsoft reviews each version, so a new one can arrive there later than on the releases page. To remove it, run `winget uninstall dalisoft.Kap-GPUI`.

### Windows with Scoop

You need Windows 10 or later and [Scoop](https://scoop.sh).

```powershell
scoop bucket add dalisoft https://github.com/dalisoft/scoop-bucket
scoop install dalisoft/kap-gpui
```

To update Kap, quit it from its tray icon and run `scoop update` and then `scoop update kap-gpui`. To remove it, run `scoop uninstall kap-gpui`, which keeps your settings and recordings.

### Windows with Chocolatey

You need Windows 10 or later and [Chocolatey](https://chocolatey.org/install). This installs the [package](https://community.chocolatey.org/packages/kap-gpui):

```powershell
choco install kap-gpui
```

To update Kap, run `choco upgrade kap-gpui`. Chocolatey's moderators review each version, so a new one can arrive there later than on the releases page. To remove it, run `choco uninstall kap-gpui`.

### Download

The packages for all systems are on the [releases](https://github.com/dalisoft/kap-gpui/releases) page. Take the one for your computer from the table below.

### Supported platforms

| System | File |
| --- | --- |
| macOS 13 or later, Apple silicon | `Kap-…-macos-aarch64.dmg` |
| macOS 13 or later, Intel | `Kap-…-macos-x86_64.dmg` |
| Linux x86-64 | `Kap-…-linux-x86_64.deb` or `.tar.gz` |
| Linux ARM64 | `Kap-…-linux-aarch64.deb` or `.tar.gz` |
| Windows 10 or later, x86-64 | `Kap-…-windows-x86_64-setup.exe`, or `.zip` to run it without installing |
| Windows ARM64 | Not available yet: **limited by CI** |

**Limited by CI** means that the free build service of this project has no such computer, so a package could be neither built there nor tested. If you'd like to see it, you can support the project on [GitHub Sponsors](https://github.com/sponsors/dalisoft) or [Patreon](https://www.patreon.com/dalisoft). That helps to pay for more and faster build computers.

## What's different

- **Cross-platform:** one app for macOS, Linux and Windows, with the look of Kap 3.
- **Faster and lighter:** the interface is drawn on the graphics card and there is no browser or Node.js inside. See [Performance](#performance).
- **Hardware encoding and decoding:** Apple, NVIDIA, Intel and AMD, picked automatically. See [Hardware encoding and decoding](#hardware-encoding-and-decoding).
- **Small files with high quality:** H.265 by default, plus H.264, AV1, WebM, GIF and APNG.

### New features

- Crash recovery: an interrupted recording is put back together at the next start.
- On macOS, the keys you press can be shown on the video. Drag them to any place in the editor, or hide them before you export. Turn it on in Preferences. macOS hides what you type into password fields, but not into a terminal.
- An estimate of the GIF size before you export, made from short sample encodes.
- H.265 recordings and videos open in the editor, and trimmed exports start at the trimmed part instead of decoding everything before it.
- Every finished export can be copied to the clipboard, whatever its format.
- Kap's plugins run in a built-in JavaScript runtime, without Node.js or npm. Memory, downloads and child processes of plugins are limited.

### Fixes

- Displays above 4096 × 2304 pixels are recorded as H.265 on Apple silicon, because its H.264 encoder can't take them.
- Sound and picture stay in step, and frames that macOS delivers slightly early are no longer dropped.
- GIFs with a trimmed start get the colors of their own part.
- A slow plugin doesn't freeze Kap or delay the editor.
- A canceled export doesn't disturb its retry.
- Logging out right after you stop doesn't lose the recording.
- Only your own user account can read your recordings.

The [commits](https://github.com/dalisoft/kap-gpui/commits/main) have the full list.

## Hardware encoding and decoding

Both are on by default and can be turned off in Preferences. Kap makes a short test encode with each encoder and uses only those that work on your computer. If none does, or an export fails on the hardware, Kap uses software (x264, x265 and others).

| Hardware | Encoder | Decoder | Systems |
| --- | --- | --- | --- |
| Apple silicon | VideoToolbox | VideoToolbox | macOS |
| Intel Macs: Quick Sync, AMD graphics or T2 chip | Software, for small files | VideoToolbox | macOS |
| NVIDIA | NVENC | NVDEC | Linux, Windows |
| Intel | Quick Sync | Quick Sync | Linux, Windows |
| AMD, including Ryzen integrated graphics | AMF | D3D11VA | Windows |
| AMD and other graphics cards with a VA-API driver | VA-API | VA-API | Linux |

The encoders cover H.264, H.265 and AV1, as far as your hardware does. Apple's has no AV1 encoder. GIF, WebM and APNG are always encoded in software.

## Performance

Measured on a Mac with an M1 Max (10 cores) and macOS 15.8.

| | Kap 3.6.0 (Electron) | Kap GPUI |
| --- | --- | --- |
| Launch until the selection shows | 1.76 s | 0.22 s |
| Quit | 58 ms | 23 ms |
| Memory with the selection open | 486 MB | 214 MB |
| Processor use with the selection open | 2.8% | 0.0% |
| Processes | 5 | 1 |
| Size of the installed app | 289 MB | 69 MB |

Except for the size, these are the median of 5 launches with new profiles and two 2560 × 1440 Retina displays. The very first launch took longer: 2.1 s and 0.63 s. Both apps ran natively on Apple silicon and opened the selection at launch, which Kap GPUI no longer does. The size is that of version 4.0.0; the other numbers, and the exports below, come from a build shortly before it.

In Kap GPUI, the selection closes about 40 ms after you press Esc and is back about 165 ms after you press the menu bar icon (4 tries each). While it waits in the menu bar, it needs 29 MB of memory and 0.0% of the processor. FFmpeg and FFprobe are 36 MB of the 69 MB that the app takes on the disk.

Exporting a 10-second 4K screen recording at 60 fps (code on screen, partly scrolling):

| Export | Time | Processor time | File size | Quality (SSIM) |
| --- | --- | --- | --- | --- |
| H.265, Apple hardware (default) | 6.6 s | 1.3 s | 1.50 MB | 0.9989 |
| H.265, software | 28.7 s | 183.1 s | 1.03 MB | 0.9985 |
| H.264, Apple hardware | 6.6 s | 1.3 s | 1.43 MB | 0.9972 |
| H.264, software | 5.0 s | 34.7 s | 1.25 MB | 0.9992 |

Processor time adds up all cores, so it shows how much work is left for your other apps and battery. With H.265, the hardware is 4 times as fast for about 1% of the processor work. Software makes the smallest files, and its H.264 is a little faster on a computer with this many cores. This is one run with one generated clip, so expect other numbers for your recordings.

## Status

This is a pre-release. macOS on Apple silicon is tested the most. Recording on Linux (X11 and Wayland) and Windows has not been tried on many real computers yet. Of the hardware encoders, only Apple's has been tried on real hardware so far; the others are covered by automated tests that stand in for the hardware.

## How to use Kap

Kap starts in the menu bar, or in the tray on Windows and Linux, without opening a window. Click its icon to bring up the screen recorder. After selecting what portion of the screen you'd like to record, hit the record button to start recording. Click the menu bar icon again to stop the recording.

> Tip: While recording, Option-click the menu bar icon to pause or right-click for more options.

## Plugins

To create plugins, read the [plugins docs](docs/plugins.md).

## Contribute

Read the [contribution guide](contributing.md).

## Credits

- [Wulkano](https://wulkano.com) and the [contributors of Kap](https://github.com/wulkano/kap/graphs/contributors), who created and designed the original [Kap](https://github.com/wulkano/kap). This project keeps their design, icons and history.
- [Davlatjon Shavkatov](https://github.com/dalisoft), author of this fork and the rewrite.
- [GPUI](https://www.gpui.rs) by Zed Industries and [GPUI Component](https://github.com/longbridge/gpui-component) by Longbridge, for the interface.
- [FFmpeg](https://ffmpeg.org) and [Gifsicle](https://www.lcdf.org/gifsicle), which do the video and GIF work. The downloads include them as separate programs under their own licenses (GPL). FFmpeg is built with [x264](https://www.videolan.org/developers/x264.html), [x265](https://www.x265.org), [libaom](https://aomedia.googlesource.com/aom), [libvpx](https://chromium.googlesource.com/webm/libvpx) and [Opus](https://opus-codec.org) by [`scripts/build-ffmpeg.sh`](scripts/build-ffmpeg.sh). That script has the address and the exact version of every source, the changes and all build options; [`scripts/fetch-tools.sh`](scripts/fetch-tools.sh) has those of Gifsicle. The scripts of a release are in the source code attached to it.
- [Oxc](https://oxc.rs), which reads the JavaScript of plugins.
- [release-me](https://github.com/dalisoft/release-me), which makes the releases.

## License

[MIT](LICENSE.md), like the original Kap.
