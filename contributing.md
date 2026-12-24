# Contributing

## Build

Install [Rust](https://rustup.rs); the right version is picked up from `rust-toolchain.toml`. On Linux, also install the libraries listed in [the CI configuration](.circleci/config.yml).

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

CircleCI runs these on Linux for every push. Windows and Apple silicon follow on `main`, when there is something to release, because their machines use up the monthly credits quickly. Put `[skip ci]` in the message of a commit that needs no build, such as one with documentation only.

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

Every push is linted and tested on Linux. When a push to `main` contains a change worth releasing, it is also tested and built on all systems. Then [release-me](https://github.com/dalisoft/release-me) creates the tag and the GitHub release, and the packages are added to it. There is nothing to do by hand.
