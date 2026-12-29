## Summary
<!-- What changed and why? Link any related issue. -->

## Checks run
- [ ] `npm test`
- [ ] `npm run lint`
- [ ] `npm run build`
- [ ] `cargo test --locked --manifest-path src-tauri/Cargo.toml --lib`
- [ ] `python3 -m unittest discover -s tests -v` (macOS/Linux)
- [ ] Rebuilt Android daemons (`engine/build.sh` or `engine/build_daemon.py`) if `engine/` changed

## Testing notes
<!-- Note whether this was verified with offline checks only or also on a physical Android device (model + Android version). -->
