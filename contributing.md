# Contributing

## Build

Install [Rust](https://rustup.rs); the right version is picked up from `rust-toolchain.toml`. On Linux, also install the libraries listed in [the CI workflow](.github/workflows/ci.yml).

```sh
scripts/fetch-tools.sh target/debug # Once: ffmpeg, ffprobe and gifsicle
cargo run -p kap-app
```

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
