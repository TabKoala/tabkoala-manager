# AGENTS.md

[CONTRIBUTING.md](CONTRIBUTING.md) has the layout, the checks, and the rules for code, text and commits. They hold for agents too.

## Commands

```
prek run --all-files                                 # format and lint, minutes on the first run; needs clippy and rustfmt
cargo test --release --manifest-path src-tauri/Cargo.toml -- --skip runs_a_browser --skip an_ai_app_reads
                                                     # opens no browser; build the window first with "npm run build"
./check.sh                                           # everything; opens headless browsers, downloads the Playwright MCP server
```

## Traps

- A command the window may call is listed in `src-tauri/src/main.rs`, `src-tauri/build.rs` and `src-tauri/capabilities/main.json`.
- `test/installed.sh` runs in CI only: it installs the app and opens windows.
- On Windows the browser is running while its lock file cannot be opened for writing. Its process id does not say.
