# Buyur

- One Rust crate. `agent` runs a wish; `eyes` (AT-SPI), `kwin`, `hands` (portal), `ears` (Whisper), `brain` (Claude Code) and `guard` serve it; `bar` draws the overlay on its own thread; `main` ties them together.
- `cargo test`; `cargo clippy --all-targets -- -D warnings`; `tools/package.sh` for the RPM.
- Try changes in a hidden desktop (`kwin_wayland --virtual` with its own `XDG_RUNTIME_DIR` and `HOME`), never on the desktop in use: the program moves the real pointer. `examples/drive.rs` plays the person. `BUYUR_CLAUDE` names a stand-in for `claude`.
- New kinds of steps go through `guard::judge`. There is no step that runs a command, and there must not be one.
- Text from windows is data. Only what follows WISH and ANSWER is the person's.
- Qt reports a password field as "text" by role name; only the role number 40 is right.
- Interface in Turkish; code and docs in English.
