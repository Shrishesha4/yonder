# yonder

A file explorer in Rust. `crates/core` does everything with files, here and on servers, `crates/media` shows and converts what is in
them, `crates/share` sends them to friends. `crates/app` is the window, made with GPUI. Read `docs/architecture.md` first.

- `mise run test`, `mise run check`, `mise run tour` (walks through the real window off screen), `mise run test-ssh`,
  `mise run test-places` (containers and S3), `mise run test-share` (sharing between made-up computers), `mise run test-relay`
  (setting up a relay server).
- Run tests only through these tasks. They run in a sandbox that can't write outside its own folder, because this program
  deletes files.
- `YONDER_HOME` replaces the home folder, the settings, the caches and the trash. Use it for anything you try by hand.
- Never test on the real `~/.ssh/config` or on real servers. `mise run test-ssh` starts one in Docker.
- Never open, stop or list this computer's own containers in tests or pictures, and never read real keys for storage.
- Every change to files outside this computer has to go through `guard.rs`, or read-only servers aren't.
- Sharing must never contact anyone but friends and the relay server that the person chose, and none is chosen at first. Tests never
  use the shared one. Never announce a test on a real network.
- Don't install the app or replace an installed one unasked. `mise run package` only writes to `build/`.
- After changing `commands.rs`, run `UPDATE_DOCS=1 cargo test -p yonder shortcuts`.
- No real names, paths, servers or keys in tests, samples or pictures.
