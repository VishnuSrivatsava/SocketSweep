## Summary
<!-- Write a brief summary in your own words: what changed and why? -->
Closes #

## Checks run
- [ ] `npm test`
- [ ] `npm run lint`
- [ ] `npm run build`
- [ ] `cargo test --locked --manifest-path src-tauri/Cargo.toml --lib`
- [ ] `python3 -m unittest discover -s tests -v` (macOS/Linux)
- [ ] Rebuilt Android daemons locally (`engine/build.sh` or `engine/build_daemon.py`) if `engine/` changed (do not commit extra binaries)

## Safety & AI disclosure
- [ ] Changes preserve the filesystem, deletion, and daemon-auth invariants in `docs/safety.md` and `docs/daemon-sessions.md` (or N/A)
- [ ] I reviewed every line of this diff and ran the checked tests myself
- AI tools used (if any): <!-- e.g. None, or tool name and what it assisted with -->

## Testing notes
<!-- Note whether this was verified with offline checks only or also on a physical Android device (model + Android version). -->
