# Rules for agents

Kap GPUI is a fork of [Kap](https://github.com/wulkano/kap), rewritten from Electron to Rust and GPUI for macOS, Linux and Windows. These rules come from the maintainer, [@dalisoft](https://github.com/dalisoft). When they change a rule or decide something that lasts, update this file in the same piece of work. This repository is public: keep machine names, local paths, email addresses and other private details out of it.

## What matters most

1. **Small files with high quality.** This is the key feature of Kap. Nothing may make exports larger or worse without the maintainer's approval.
2. **The look of Kap 3, 1:1.** Windows, menus, icons, colors and behavior stay the same. Users should only notice that it is faster.
3. **Fast and light**, but never at the cost of security or privacy. Speed comes first: make the app smaller only in ways that don't make it slower, and measure both.
4. **Works everywhere without setup.** Hardware is detected, with software as the fallback.

## Decisions

Don't change these without asking.

| Topic | Decision |
| --- | --- |
| Default format | H.265 |
| Launch | Unlike Kap 3, Kap starts in the menu bar or tray and opens nothing, also after an update or when it is opened again. Only a click on the icon, the shortcut or a menu opens the selection. Without a tray, as on some Linux desktops, it opens at launch |
| Full screen | Unlike in Kap 3, a drag on the full screen selects a part of it, and the size button works there too |
| Clicks | On macOS, Kap draws the circle of Kap 3 itself: 44 points wide, black with white edges, around the tip of the pointer. The one that macOS draws is smaller and off center |
| Key presses | Not in Kap 3. Off by default, and only on macOS so far, which asks for Input Monitoring. They are kept next to the recording, readable only by the user, and never in its picture: the editor moves or hides them, and exports draw them |
| Recording | 30 fps by default, 60 fps is optional |
| Exporting | 30 fps until another rate is chosen for the format, also from a 60 fps recording. At most 4K (3840 x 2160) until another size is chosen, also from a larger display |
| Hardware encoding and decoding | Both on by default, as two separate switches in Preferences |
| Apple hardware encoding | VideoToolbox at quality 50 |
| Intel Macs | Hardware decoding, software encoding. FFmpeg has no quality mode for their encoders, and a fixed bitrate makes files several times larger |
| Software encoding | As in Kap 3: for H.265, x265 `medium` at CRF 28. Faster presets were tested and declined |
| GIF | The arguments of Kap 3, without gifsicle's `-O3` |
| Hardware on other systems | NVIDIA NVENC/NVDEC, Intel Quick Sync, AMD AMF and VA-API. A backend is used only after it passes a real test encode |
| Hardware failure | Retry with less hardware, down to software. A partly decoded video must never be exported |
| Saved settings | Keep the user's choices when a default changes |
| Screen permission on macOS | The selection opens without it. Kap asks when recording starts, and stays open while the user grants it |
| Apple silicon | Everything in the package runs natively, without Rosetta |
| Plugins | Kap 3 plugins run in the built-in runtime (Oxc and a JavaScript engine), without Node.js or npm, and with limits on memory, output and time |
| Windows on ARM64 | Not built. The README lists it as limited by CI, with a link to support the project |
| FFmpeg | Kap's own small build, inside the app. It isn't downloaded later, taken from Homebrew or published as a release of its own |
| Recordings | Readable only by the user who made them |

Hardware encoding makes larger files than x265 at the same quality. That is known and accepted, because software encoding is one switch away.

## Layout

| Path | Contents |
| --- | --- |
| `crates/kap-app` | The app: tray, selection, recorder, editor, exports, Preferences |
| `crates/kap-capture` | Screen and sound recording for each system |
| `crates/kap-core` | Conversion, hardware detection, settings, history |
| `crates/kap-plugins` | Plugin runtime and installation |
| `packaging`, `scripts` | Packages, the ffmpeg build, the pinned gifsicle download, version and commit checks |
| `docs/plugins.md` | The plugin API |

ffmpeg, ffprobe and gifsicle run as separate programs. Never link them into the app: they are GPL, and Kap is MIT. `scripts/build-ffmpeg.sh` builds ffmpeg with only the codec libraries that Kap uses. Never add `--enable-nonfree`: such a build may not be distributed.

## Code

- Prefer the smallest change that solves the problem, and match the code around it.
- Handle all three systems. Code for one system goes behind `cfg`, including imports and tests that only it uses.
- Never block the interface with files, child processes, plugins or hardware detection.
- Pass names and paths to child processes so that they can't be read as options, and limit how long and how much a child may run and print.
- Measure before and after a performance change, and put the numbers in the commit message.
- Fix a bug together with a test that fails without the fix, where that is possible.

## Check

Before every push, run the checks in [contributing.md](contributing.md#check): format, clippy without warnings, and all tests. CircleCI repeats them and builds the packages. Never do release or ffmpeg builds on the maintainer's Mac. A run with all builds costs several thousand of the 30,000 free credits of a month, so collect changes before a push to `main`. Files that have already passed are not linted and tested again, and without a change in the app nothing is built. So documentation needs no `[skip ci]`, which could also skip the code in the same push.

Report results as they are. Say what failed, what was skipped and what was never tried on real hardware. The README may only claim what was measured or tested, with the conditions.

## Commits

- **One change per commit.** Don't mix a fix, a refactoring and documentation, or two separate fixes.
- **Conventional Commits:** `type(scope): what the commit does`. The scope is optional: `app`, `capture`, `core` or `plugins`.
- **The type decides about a release**, as the table in [contributing.md](contributing.md#commit) shows, so choose it by what changes for users:
  - `feat`, `fix`, `perf` and `refactor` are only for code that ends up in the app. They start the Mac and Windows builds and publish a version.
  - A fix of the pipeline is `ci: …`, not `fix(ci): …`. A fix of a test is `test: …`, and one of the documentation is `docs: …`.
  - `!` or `BREAKING CHANGE:` raises the major version. Ask the maintainer first.
- **The subject is for users**, because it becomes a line of the release notes. Use the imperative, a small first letter and no period at the end, in about 70 characters: `fix(capture): keep the sound in sync on long recordings`.
- **The body says why**, if the subject doesn't make it clear: the cause of a bug, the numbers of a performance change, or what was not tested.
- **Every commit works by itself.** It compiles and passes the tests, so that any of them can be reverted.
- **Every commit is signed.** Sign unsigned commits before a push. If signing fails, ask; don't push without it.
- **Name the source.** If a change comes from a pull request or issue, including those of the original Kap, mention it in the commit message.
- Remove leftovers before committing. No build output, logs, scratch files, debug code or signing material.
- Never force-push or rewrite pushed commits without approval.

## Pull requests

- Explain which problems it solves, why the changes are needed and what they do. Link related pull requests and issues, and highlight new features.
- End the description with: `AI-assisted while reviewed and approved by @dalisoft`
- In the older fork [dalisoft/Kap](https://github.com/dalisoft/Kap), `main` stays identical to the original project. Its `macos-fixes` branch belongs to [wulkano/Kap#1311](https://github.com/wulkano/Kap/pull/1311), so don't use it for other work.

## Releases

A push to `main` makes the release by itself, through [release-me](https://github.com/dalisoft/release-me). Don't create tags, releases or version bumps by hand. Releases are pre-releases until the maintainer decides otherwise. Releases are immutable: once one is public, its files and tag can't change, and the version number can't be used again. So a release stays a draft until it has all packages. The cask in [homebrew-tap](https://github.com/dalisoft/homebrew-tap) follows by itself: that repository looks for new releases every hour.

## Credits and license

Keep [LICENSE.md](LICENSE.md) and the credits of the original project. Add new authors after the existing ones; never replace anyone.

## Working with the maintainer

- Ask before anything that is hard to undo, reaches other people or costs money. For the rest, decide and say what you chose.
- Say so before you open an app that takes the focus or records the screen, and wait for a yes. Test recordings of their screen stay on their computer and are deleted afterwards.
- Leave their installed Kap, its settings and its permissions alone unless they ask.
- Avoid repeated password and Keychain prompts. Find a way that asks once, or explain why it can't.
- Sign local macOS builds with the same identity every time (`KAP_SIGN_IDENTITY`), or macOS asks for the screen recording permission again.
- Stop only the programs you started.
- When you use other agents, give each a separate part and review its work before merging it. Use the models and numbers the maintainer names.
- **Clean up before finishing:** temporary files, logs, build output, backup copies, debug code and temporary branches. Look before you delete something you didn't create, and ask if it holds anything unexpected.

## Not finished

- Recording and hardware encoding on real Intel, NVIDIA and AMD computers, and on Windows, are untested.
- The macOS builds are not notarized.
- Dark mode, the conversion view, plugin settings and dialogs still need a side-by-side comparison with Kap 3.
- `scripts/build-ffmpeg.sh` has built FFmpeg on macOS, Linux (x86-64 and ARM64) and Windows. On ARM64 it needs GCC 12 or later, because x265 has ARMv9 instructions.
