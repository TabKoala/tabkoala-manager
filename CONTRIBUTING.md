# Contributing

## Layout

- `src`: the window, in React. `agents.tsx` is the `Connect an agent` dialog.
- `src-tauri/src/main.rs`: the commands the window may call. `build.rs` and `capabilities/main.json` list them too.
- `src-tauri/src/browsers.rs`: the list, the data folders and the browser processes.
- `src-tauri/src/apps.rs`: the AI apps and our entry in their settings.
- `src-tauri/src/connect.rs`: what an AI app starts.
- `src-tauri/src/download.rs`: the download of the browser.
- `src-tauri/src/sign_in.rs`: the sign-in.
- `test`: the window check with made-up data, and the checks of the installed app.

## Checks

```
prek run --all-files   # format and lint, with prek 0.6.2 and a Rust with clippy and rustfmt
./check.sh             # build, then run the window check and the Rust tests with a real browser
```

`check.sh` uses Google Chrome on macOS. Elsewhere set `TABKOALA_BROWSER_PATH`. `test/installed.sh` runs in CI only: it installs the app and opens windows.

## Code

- Read the code around your change first, and write like it.
- Make the smallest change that fixes the cause. No option, layer or helper that nothing needs yet.
- A short function with one caller belongs in its caller.
- Check input where it comes in: from users, files and the network. Do not check again what the code has already made sure of.
- Let an error reach whoever can act on it. Never catch one only to log it, or to go on as if nothing happened.
- A comment gives a reason, a limit, or a trap in someone else's software. If it says what the next line does, delete it. It says how things are now: what was before is in Git.
- A public function gets a sentence on what it gives the caller.
- A new dependency needs its reason in the commit message.
- A bug fix comes with a test that fails without it.

## Text

Plain words and short sentences. Say what something does, then what it does not do yet. A number comes with its date and a way to repeat it. An error message says what happened and what to do next.

## Commits

`area: what changed`, for example `apps: keep the old entry when connecting fails`. The area is a directory or a part. At most 72 characters and no period, then an empty line and why, if the change does not show it. One thing per commit, and the checks pass after each one.

You may use AI tools. You answer for every line: you can explain it, and you have run it.
