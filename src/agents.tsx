import { useCallback, useEffect, useState } from "react";
import { type AiApp, type Browser, connectApp, disconnectApp, listApps, startBrowser } from "./backend";
import { Dialog } from "./dialogs";

export function CopyButton({ text, label, fail }: { text: string; label: string; fail: (reason: string) => void }) {
  const [copied, setCopied] = useState(false);
  const copy = () =>
    navigator.clipboard.writeText(text).then(
      () => {
        setCopied(true);
        setTimeout(() => setCopied(false), 1500);
      },
      (reason) => fail(`This could not be copied. Select the text and copy it yourself. ${reason}`),
    );
  return (
    <button type="button" onClick={copy} aria-label={copied ? undefined : label}>
      <span aria-live="polite">{copied ? "Copied" : "Copy"}</span>
    </button>
  );
}

/** What the user copies. The official Playwright MCP server connects to the browser that is already open. */
function setups(endpoint: string) {
  // The port is unique to this browser and never changes.
  const name = `tabkoala-${new URL(endpoint).port}`;
  const npx = ["npx", "-y", "@playwright/mcp@latest", "--cdp-endpoint", endpoint];
  // On Windows npx is a script, which MCP clients cannot start directly.
  const [command, ...args] = navigator.userAgent.includes("Windows") ? ["cmd", "/c", ...npx] : npx;
  return [
    {
      title: "Claude Code",
      help: "Run this in your project folder, then start Claude Code there. Needs Node.js 20 or later.",
      text: `claude mcp add ${name} -- ${[command, ...args].join(" ")}`,
    },
    {
      title: "Other MCP clients (JSON)",
      help: "For clients that read an mcpServers list, such as Cursor. Those clients are not tested yet. Needs Node.js 20 or later.",
      text: JSON.stringify({ mcpServers: { [name]: { command, args } } }, null, 2),
    },
    {
      title: "Playwright code",
      help: "For your own Node.js script. Needs the playwright package.",
      text: `import { chromium } from "playwright";

const browser = await chromium.connectOverCDP("${endpoint}");
const page = await browser.contexts()[0].newPage();
await page.goto("https://example.com");
console.log(await page.title());
await browser.close(); // Disconnects. The browser stays open.`,
    },
  ];
}

/** What the user has to do after a change, so that the app reads its settings again. */
const next = {
  "claude-code": "Start a new Claude Code session to use it.",
  "claude-desktop": "Quit Claude Desktop and open it again to use it.",
  codex: "Start a new Codex session to use it.",
  cursor: "Restart Cursor to use it.",
  workbuddy: "Approve it in WorkBuddy, under its MCP settings, then restart WorkBuddy.",
  "deepseek-harness": "Start a new chat in DeepSeek Harness to use it.",
};

function AppRow({
  app,
  working,
  disabled,
  change,
}: {
  app: AiApp;
  working: boolean;
  disabled: boolean;
  change: (app: AiApp) => void;
}) {
  const connected = app.entry && !app.stale;
  const action = app.stale ? "Reconnect" : connected ? "Disconnect" : "Connect";
  const doing = connected ? "Removing..." : "Connecting...";
  return (
    <li>
      <span>
        {app.name}
        {app.entry && (
          <small>{app.stale ? "Connected to where this app was before. Connect it again." : `Connected as ${app.entry}`}</small>
        )}
        {app.problem && <small className="error">{app.problem}</small>}
      </span>
      <button
        type="button"
        className={connected || app.problem ? undefined : "main"}
        onClick={() => change(app)}
        disabled={disabled || !!app.problem}
        aria-label={`${action} ${app.name}`}
      >
        {working ? doing : action}
      </button>
    </li>
  );
}

function Apps({ browser, downloading }: { browser: Browser; downloading: string }) {
  const [apps, setApps] = useState<AiApp[] | null>(null);
  const [busy, setBusy] = useState("");
  const [done, setDone] = useState("");
  const [error, setError] = useState("");
  const load = useCallback(() => listApps(browser.id).then(setApps, (reason) => setError(String(reason))), [browser.id]);
  useEffect(() => void load(), [load]);

  const change = (app: AiApp) => {
    setBusy(app.id);
    setDone("");
    setError("");
    const remove = app.entry && !app.stale;
    const work = remove ? disconnectApp : connectApp;
    work(browser.id, app.id)
      .then(
        () => setDone(remove ? `Disconnected from ${app.name}.` : `Connected. ${next[app.id]}`),
        (reason) => setError(String(reason)),
      )
      .then(load)
      .finally(() => setBusy(""));
  };

  if (!apps)
    return error ? (
      <p className="error" role="alert">
        {error}
      </p>
    ) : (
      <p className="hint" role="status">
        Looking for AI apps...
      </p>
    );
  if (!apps.length)
    return (
      <p className="hint">
        No AI app was found. The Manager looks for Claude Code, Claude Desktop, Codex, Cursor, WorkBuddy and DeepSeek Harness. For
        another app, set it up yourself below.
      </p>
    );
  return (
    <>
      <ul className="apps">
        {apps.map((app) => (
          <AppRow key={app.id} app={app} working={busy === app.id} disabled={!!busy || !!downloading} change={change} />
        ))}
      </ul>
      <p className="hint" role="status">
        {busy && apps.some((app) => app.id === busy && (!app.entry || app.stale))
          ? downloading || "Getting the Playwright MCP server. The first time takes a little while."
          : downloading || done}
      </p>
      {error && (
        <p className="error" role="alert">
          {error}
        </p>
      )}
    </>
  );
}

export function ConnectDialog({
  browser,
  downloading,
  close,
  refresh,
}: {
  downloading: string;
  browser: Browser;
  close: () => void;
  refresh: () => Promise<void>;
}) {
  const [error, setError] = useState("");
  const start = () => {
    setError("");
    startBrowser(browser.id)
      .catch((reason) => setError(String(reason)))
      .finally(refresh);
    void refresh();
  };
  return (
    <Dialog title={`Connect an agent to ${browser.name}`} close={close}>
      <p>The AI app can use every account you are signed in to in this browser. Only programs on this computer can connect.</p>
      <Apps browser={browser} downloading={downloading} />
      <p className="hint">
        The browser starts by itself when the AI first uses it. This window does not need to be open. A browser stays open until
        you close or stop it.
      </p>
      <details className="manual">
        <summary>Set it up yourself</summary>
        {browser.endpoint ? (
          <div className="setups">
            {setups(browser.endpoint).map(({ title, help, text }) => (
              <details key={title} name="setup">
                <summary>{title}</summary>
                <p className="hint">{help}</p>
                <div className="snippet">
                  {/* biome-ignore lint/a11y/noNoninteractiveTabindex: a keyboard has to reach it to scroll a long text. */}
                  {/* biome-ignore lint/a11y/useAriaPropsSupportedByRole: the label tells the three texts apart. */}
                  <pre tabIndex={0} aria-label={title}>
                    {text}
                  </pre>
                  <CopyButton text={text} label={`Copy ${title}`} fail={setError} />
                </div>
              </details>
            ))}
            <p className="hint">These connect to the browser while it is running. The address stays the same after a restart.</p>
          </div>
        ) : (
          <>
            <p className="hint">
              {browser.status === "stopped"
                ? "These texts need a running browser. Start it first."
                : browser.status === "starting"
                  ? "This browser is starting..."
                  : "This browser is stopping..."}
            </p>
            <button type="button" onClick={start} disabled={browser.status !== "stopped" || !!downloading}>
              Start browser
            </button>
            {downloading && <p className="hint">{downloading}</p>}
          </>
        )}
      </details>
      {error && (
        <p className="error" role="alert">
          {error}
        </p>
      )}
      <div className="buttons">
        <button type="button" onClick={close}>
          Close
        </button>
      </div>
    </Dialog>
  );
}
