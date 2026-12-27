# TabKoala Manager

A desktop app that keeps the browsers your AI agents use on your own computer. Each browser holds its own sign-ins, and Claude Code, Claude Desktop, Codex, Cursor, WorkBuddy or DeepSeek Harness connect to it with one click.

It is in development and not released. The TabKoala browser is not released either, so for now it drives another Chromium-based browser.

![The Connect an agent dialog, with the AI apps found on the computer](docs/connect.png)

## What it does

- A browser keeps its cookies and sign-ins after a restart. Proxy, language and time zone are set per browser.
- Each browser window shows the name of the browser on its bookmarks bar, in its own colour.
- An agent that needs you to sign in, solve a captcha or enter a code calls `ask_user`. The window comes to the front, and the agent goes on after you press `Done`.
- When an agent calls `finish_task`, the Manager keeps a screenshot, the address and the list of tools used, under `History`. It keeps no typed text, cookies or passwords, and leaves query and fragment off addresses. The path stays, and a path can hold a secret too, as a password reset link does. Records stay on this computer for 30 days, 200 MB at most. A screenshot can show a secret that was on the screen; it can be turned off for each browser.
- `Connect` adds one entry, named after the browser, to the AI app. `Disconnect` removes it. Other entries stay as they are. WorkBuddy asks you to approve a new entry in its MCP settings.
- Claude Code, Codex, WorkBuddy and DeepSeek Harness also get a [skill](skill/SKILL.md) that says when to use the browser.
- The browser starts when the agent first uses it, also with the Manager closed, and stays open until you close or stop it. `Show` brings its window to the front, so that you can sign in or solve a captcha.
- The agent can use every account you are signed in to in that browser. Any program on this computer can use its CDP address.

## What it does not do yet

- Proxies with a user name and password.
- Time zones on Windows with a stand-in browser. On macOS, dates and numbers in pages follow the system language.
- On Linux, the system decides whether a browser that an agent starts opens in front.
- On macOS, a tab that an agent opens later brings the browser to the front.
- On Windows the browser of a question may only flash on the taskbar. The question stays on top, and `Show browser` brings it forward.
- A password or code that you typed but did not send stays in its field, where the agent can read it after `Done`.

## Install

There is no download yet. Building it needs Node.js 20 or later, Rust and the [Tauri prerequisites](https://tauri.app/start/prerequisites/).

```
git clone https://github.com/TabKoala/tabkoala-manager
cd tabkoala-manager
npm ci
npm run tauri build
```

## Try it

Set `TABKOALA_BROWSER_PATH` to Google Chrome, as the stand-in browser:

```
# macOS
export TABKOALA_BROWSER_PATH="/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
# Linux
export TABKOALA_BROWSER_PATH=/usr/bin/google-chrome
# Windows, in PowerShell
$env:TABKOALA_BROWSER_PATH = "C:\Program Files\Google\Chrome\Application\chrome.exe"
```

Then start the app:

```
npm run tauri dev
```

Create a browser, choose `Connect an agent`, then `Connect` next to your AI app.

A stand-in browser does not use the system keychain, so its cookies are not encrypted on disk. Without `TABKOALA_BROWSER_PATH`, `Start` and `Connect` download the TabKoala browser into `~/.tabkoala/browsers`, which the [SDK](https://github.com/TabKoala/tabkoala) also uses, once it is released.

Signing in with GitHub saves an API key in `~/.tabkoala/key`. `TABKOALA_API_URL` changes the server, `TABKOALA_DOWNLOAD_URL` the list the browser is downloaded from.

[CONTRIBUTING.md](CONTRIBUTING.md) has the layout and the checks.

## License

[MIT](LICENSE)
