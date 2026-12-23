# Contributing

## Build

Install [Rust](https://rustup.rs); the right version is picked up from `rust-toolchain.toml`. On Linux, also install the libraries listed in [the CI workflow](.github/workflows/ci.yml).

```sh
scripts/fetch-tools.sh target/debug # Once: ffmpeg, ffprobe and gifsicle
cargo run -p kap-app
```

The first run builds ffmpeg from source with [`scripts/build-ffmpeg.sh`](scripts/build-ffmpeg.sh) and keeps the result in `KAP_CACHE_DIR`, by default `~/.cache/kap-tools`, until that script changes. Set `JOBS` to limit the number of compilers it runs at once. It needs these tools:

- **macOS**, for both architectures: Xcode and `brew install cmake ninja pkgconf nasm`.
- **Linux**, for its own architecture. The result needs at least the glibc of the system that built it, so packages are built on Ubuntu 22.04: `apt-get install git curl make cmake ninja-build nasm pkg-config perl python3 gcc g++ binutils clang libva-dev libdrm-dev libpulse-dev libxcb1-dev libxcb-shm0-dev libxcb-xfixes0-dev libxcb-shape0-dev`.
- **Windows**, x86-64: [MSYS2](https://www.msys2.org) and, in its UCRT64 shell, `pacman -S --needed git curl make diffutils perl mingw-w64-ucrt-x86_64-{gcc,clang,cmake,ninja,nasm,pkgconf}`. Run `fetch-tools.sh` once in that shell. Git Bash can use the result if `KAP_CACHE_DIR` is the same folder in both.

`scripts/package.sh` builds the finished app into `dist/`.

## Check

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

GitHub Actions runs these on Linux, Windows and Intel Macs. For Apple silicon it only builds the package, because GitHub has too few of those machines, so run the tests on such a Mac before you push.

## Commit

Commit messages follow [Conventional Commits](https://www.conventionalcommits.org), because the version and the release notes are made from them:

| Message | Next version |
| --- | --- |
| `fix: …`, `perf: …` | patch |
| `feat: …`, `refactor: …` | minor |
| `feat!: …`, or a `BREAKING CHANGE:` line in the body | major |
| `docs: …`, `test: …`, `build: …`, `ci: …`, `chore: …`, `style: …` | no release |

A scope is optional: `app`, `capture`, `core` or `plugins`, as in `fix(capture): …`.

## Release

Every push to `main` is built and tested on all systems. When it contains a change worth releasing, [release-me](https://github.com/dalisoft/release-me) creates the tag and the GitHub release, and the packages are added to it. There is nothing to do by hand.
