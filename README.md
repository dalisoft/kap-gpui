<p align="center">
  <img src="packaging/kap.png" height="96" alt="Kap icon">
  <h3 align="center">Kap GPUI</h3>
  <p align="center">Kap, the open-source screen recorder, rewritten in Rust and GPUI for macOS, Linux and Windows</p>
  <p align="center"><a href="https://github.com/dalisoft/kap-gpui/actions/workflows/ci.yml"><img src="https://github.com/dalisoft/kap-gpui/actions/workflows/ci.yml/badge.svg" alt="Build status"></a></p>
</p>

> This is a **fork of [Kap](https://github.com/wulkano/kap)** by [Wulkano](https://wulkano.com). It contains fixes and a full rewrite from Electron to Rust and [GPUI](https://www.gpui.rs), to make Kap cross-platform and faster. It is not an official Kap release, so please report problems [here](https://github.com/dalisoft/kap-gpui/issues) and not to the original project.

## What's different

- **Cross-platform:** one app for macOS, Linux and Windows, with the look of Kap 3.
- **Faster:** the interface is drawn on the graphics card and there is no browser or Node.js inside. Video work runs in separate processes.
- **Hardware encoding and decoding:** VideoToolbox on Mac, and NVIDIA NVENC/NVDEC, Intel Quick Sync, AMD AMF and VA-API elsewhere. Kap picks what the computer supports and falls back to software.
- **Small files with high quality:** H.265 by default, plus H.264, AV1, WebM, GIF and APNG.
- **Plugins:** Kap's plugins run in a built-in JavaScript runtime, without Node.js or npm.
- **Fixes:** longer recordings, trimming, GIF size estimates, crash recovery and more. See the [commits](https://github.com/dalisoft/kap-gpui/commits/main).

## Status

This is a pre-release. macOS on Apple silicon is tested the most. Linux (X11 and Wayland) and Windows build and pass their automated tests, but recording and the hardware encoders have not been tried on many real computers yet.

## Get Kap

Download the latest build from the [releases](https://github.com/dalisoft/kap-gpui/releases):

| System | File |
| --- | --- |
| macOS 13 or later, Apple silicon | `Kap-…-macos-aarch64.dmg` |
| macOS 13 or later, Intel | `Kap-…-macos-x86_64.dmg` |
| Linux x86-64 | `Kap-…-linux-x86_64.deb` or `.tar.gz` |
| Windows x86-64 | `Kap-…-windows-x86_64.zip` |

The builds are not notarized by Apple. When macOS refuses to open Kap, go to **System Settings → Privacy & Security** and choose **Open Anyway**. After an update, macOS can ask for the screen recording permission again.

## How to use Kap

Click the menu bar icon to bring up the screen recorder. After selecting what portion of the screen you'd like to record, hit the record button to start recording. Click the menu bar icon again to stop the recording.

> Tip: While recording, Option-click the menu bar icon to pause or right-click for more options.

## Plugins

To create plugins, read the [plugins docs](docs/plugins.md).

## Contribute

Read the [contribution guide](contributing.md).

## Credits

- [Wulkano](https://wulkano.com) and the [contributors of Kap](https://github.com/wulkano/kap/graphs/contributors), who created and designed the original [Kap](https://github.com/wulkano/kap). This project keeps their design, icons and history.
- [Davlatjon Shavkatov](https://github.com/dalisoft), author of this fork and the rewrite.
- [GPUI](https://www.gpui.rs) by Zed Industries and [GPUI Component](https://github.com/longbridge/gpui-component) by Longbridge, for the interface.
- [FFmpeg](https://ffmpeg.org) and [Gifsicle](https://www.lcdf.org/gifsicle), which do the video and GIF work. The downloads include them as separate programs under their own licenses (GPL). The builds come from [ffmpeg-static](https://github.com/eugeneware/ffmpeg-static) and [BtbN/FFmpeg-Builds](https://github.com/BtbN/FFmpeg-Builds).
- [Oxc](https://oxc.rs), which reads the JavaScript of plugins.
- [release-me](https://github.com/dalisoft/release-me), which makes the releases.

## License

[MIT](LICENSE.md), like the original Kap.
