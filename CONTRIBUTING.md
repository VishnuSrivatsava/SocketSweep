# Contributing to SocketSweep

Thanks for contributing! SocketSweep is a GPL-3.0 open-source desktop app (React 19 + TypeScript, Tauri 2 / Rust, and a C++17 Android daemon over ADB).

## Setup and checks

Full build prerequisites, daemon cross-compilation, and platform notes live in [docs/development.md](docs/development.md).

Common offline checks from the repository root (no phone required):

```bash
npm ci
npm test
npm run lint
npm run build
cargo test --locked --manifest-path src-tauri/Cargo.toml --lib
python3 -m unittest discover -s tests -v   # macOS/Linux
```

## Guidelines

- Keep pull requests focused and separate mechanical formatting from behavior changes.
- Follow `.editorconfig` (UTF-8, LF, final newline; 2 spaces for frontend/config, 4 spaces for Rust/C++/Python).
- If you modify `engine/`, rebuild the Android daemons **locally** (`bash engine/build.sh`, or `python engine/build_daemon.py` on Windows) to verify compilation and tests — do not commit compiled `adb*` or extra `daemon-*` binaries (only `src-tauri/bin/daemon` is tracked in git), secrets, or personal scan logs. Keep protocol docs and tests aligned.
- Use [GitHub Discussions](https://github.com/VishnuSrivatsava/SocketSweep/discussions) for general questions, setup help, or device compatibility reports before opening a large feature PR.
- Security-sensitive changes (deletion safety, uploads, archive verification, daemon auth, path handling) must preserve the invariants documented in [docs/safety.md](docs/safety.md) and [docs/daemon-sessions.md](docs/daemon-sessions.md).

## AI-assisted contributions

AI-assisted coding is welcome when used responsibly:
- Disclose any AI tool used in the pull request template.
- A human contributor must write the PR summary in their own words, review every line of the diff, and run the relevant checks locally.
- Autonomous bot-opened PRs or unreviewed AI diffs (especially touching `engine/`, deletion safety, or transfers) will be closed.

## Community & Security

- Please follow the [Code of Conduct](CODE_OF_CONDUCT.md).
- For vulnerabilities, follow [SECURITY.md](SECURITY.md) — do not open a public issue.

## License

SocketSweep is licensed under [GPL-3.0](LICENSE) (`GPL-3.0-only`). You retain copyright in your own contributions; by submitting a pull request, you agree that your contribution is licensed under the repository’s GPL-3.0 terms (no CLA or copyright assignment required), that you have the right to submit it, and that it does not modify `LICENSE` or introduce license-incompatible code.
