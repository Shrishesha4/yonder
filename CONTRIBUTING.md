# Contributing to Yonder

Bug reports, ideas and pull requests are welcome. For anything bigger than a fix, please open an issue first, so nobody builds
something that doesn't fit.

## What fits

Yonder is for people who live on the keyboard and work on several computers. It should feel instant, look calm and never lose
a file. A feature that makes a folder open later, or that can surprise someone with a deletion, doesn't fit.

## Build

[mise](https://mise.jdx.dev) brings the right Rust. On a Mac you also need Apple's command line tools. On Linux you need clang
and the development files for Wayland, X11, fontconfig and xkbcommon: [`packaging/test-linux.sh`](packaging/test-linux.sh)
lists the packages for Debian.

    mise install
    mise run run        # start Yonder from source
    mise run test       # unit tests
    mise run check      # formatting and lint
    mise run tour       # walk through the real window, off screen (Mac)
    mise run test-ssh   # against a throwaway server (needs Docker)
    mise run test-places # against throwaway containers and storage (needs Docker)
    mise run test-share # sharing between made-up computers (needs Docker, after test-linux)
    mise run test-relay # set up a relay on a throwaway server (needs Docker, after package-relay)
    mise run test-linux # build and test in a Linux container (needs Docker)
    mise run bench      # times for listing, sorting, searching and copying
    mise run package    # the release package in build/ (needs Docker once, for package-relay)

The tour presses keys in the real window, checks what happened to the files, and saves pictures in `build/tour/`. It is the
quickest way to see a change. `ONLY=themes packaging/tour.sh settings` runs one part of it.

## Never test on real files

`YONDER_HOME` replaces the home folder, for settings, caches, places and the trash:

    YONDER_HOME=$(mktemp -d) mise run run

The tests on a Mac also run in a sandbox that can't write anywhere else. Please keep it that way.

## Before you open a pull request

- `mise run test`, `mise run check` and `mise run tour` pass, and `mise run test-ssh` and `mise run test-places` if it touches
  servers, containers or storage, or `mise run test-share` and `mise run test-relay` for sharing.
- New behaviour has a test. For anything that writes or deletes, also test what must *not* happen.
- Anything slow runs away from the window's thread. A frame has eight milliseconds.
- Every action has a command in `commands.rs`, so it can be found by typing and given a key.
- No real names, paths, servers or keys in tests, samples or pictures.
- One change per pull request, in the style of the code around it.

[How it works](docs/architecture.md) explains the parts. Your contribution is published under the [MIT licence](LICENSE).

## Making a release

1. Set the version in `Cargo.toml`, run `cargo check`, and update `CHANGELOG.md` and `README.md`.
2. If iroh has a new version, run `mise run package-relay`. Then run `mise run package` on a Mac, `mise run package-linux` and
   `mise run test-packages`.
3. Tag the commit `v<version>` and attach the packages to a GitHub release. Mark alphas and betas as pre-releases.
4. Put the output of `packaging/cask.sh` into `Casks/yonder.rb` of the Homebrew tap.
