# yonder

A file explorer in Rust. `crates/core` does everything with files, here and on servers. `crates/app` is the window, made with
GPUI. Read `docs/architecture.md` first.

- `mise run test`, `mise run check`, `mise run tour` (walks through the real window off screen), `mise run test-ssh`.
- Run tests only through these tasks. They run in a sandbox that can't write outside its own folder, because this program
  deletes files.
- `YONDER_HOME` replaces the home folder, the settings, the caches and the trash. Use it for anything you try by hand.
- Never test on the real `~/.ssh/config` or on real servers. `mise run test-ssh` starts one in Docker.
- Don't install the app or replace an installed one unasked. `mise run package` only writes to `build/`.
- After changing `commands.rs`, run `UPDATE_DOCS=1 cargo test -p yonder shortcuts`.
- No real names, paths, servers or keys in tests, samples or pictures.
