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
- Rebuild the Android daemons (`bash engine/build.sh` or `python engine/build_daemon.py`) after any `engine/` change, and keep protocol/docs/tests aligned.
- Never commit local binaries (`adb*`, `daemon-*` other than tracked `src-tauri/bin/daemon`), secrets, or personal scan logs.
- Use [GitHub Discussions](https://github.com/VishnuSrivatsava/SocketSweep/discussions) for general questions, setup help, or device compatibility reports before opening a large feature PR.
- Security-sensitive changes (deletion safety, uploads, archive verification, daemon auth, path handling) must preserve the invariants documented in [docs/safety.md](docs/safety.md) and [docs/daemon-sessions.md](docs/daemon-sessions.md).

## License

By contributing, you agree that your contributions will be licensed under the repository’s [GPL-3.0 license](LICENSE).
