// Opens the built window content in a headless browser with made-up data, clicks through it and saves
// screenshots: node test/ui.mjs <folder>
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { mkdirSync, writeFileSync } from "node:fs";
import { createServer } from "node:net";
import path from "node:path";
import { createInterface } from "node:readline";
import { fileURLToPath } from "node:url";
import { chromium } from "playwright-core";
import { preview } from "vite";

const folder = process.argv[2];
mkdirSync(folder, { recursive: true });

const none = { color: "", screenshots: "", note: "", proxy: "", language: "", timezone: "", status: "stopped", endpoint: null };
const browsers = [
  {
    ...none,
    id: "1",
    name: "Research agent",
    note: "Reads product pages every morning",
    proxy: "http://proxy.example.com:8080",
    color: "#1f6fb2",
    language: "de-DE",
    timezone: "Europe/Berlin",
    status: "running",
    endpoint: "http://127.0.0.1:9223",
    page: {
      title: "Product pages - a long title that has to be cut off before it pushes the buttons away",
      url: "https://example.com/products",
    },
  },
  { ...none, id: "2", name: "Checkout tests", language: "en-US", timezone: "America/New_York" },
  { ...none, id: "3", name: "Scratch" },
];
const start = { browsers, signedIn: true, download: null };

const someApps = [
  { id: "claude-code", name: "Claude Code", entry: null, stale: false, problem: null },
  { id: "claude-desktop", name: "Claude Desktop", entry: "tabkoala-research-agent", stale: false, problem: null },
  {
    id: "cursor",
    name: "Cursor",
    entry: null,
    stale: false,
    problem:
      "/Users/me/.cursor/mcp.json is not valid JSON (expected value at line 3 column 1), so it was left as it is. Correct the file, then try again.",
  },
];

// Stands in for the Rust side.
function fakeBackend({ state, someApps }) {
  let next = 1;
  const callbacks = {};
  window.calls = [];
  const change = (command, client) => {
    if (command === "connect_app" && state.connect === "slow") return new Promise(() => {});
    if (command === "connect_app" && state.connect) throw state.connect;
    state.apps.find(({ id }) => id === client).entry = command === "connect_app" ? "tabkoala-scratch" : null;
  };
  const start = (wanted) => {
    if (!state.canStart) throw "The browser Scratch could not start: permission denied.";
    Object.assign(
      state.browsers.find(({ id }) => id === wanted),
      { status: "running", endpoint: "http://127.0.0.1:9224" },
    );
  };
  const commands = {
    connect_app: ({ client }) => change("connect_app", client),
    disconnect_app: ({ client }) => change("disconnect_app", client),
    sign_in: ({ onCode }) => {
      callbacks[onCode.id]({ index: 0, message: "ABCD2345" });
      return new Promise((done) => {
        window.finishSignIn = done;
      });
    },
    sign_out: () => {
      state.signedIn = false;
    },
    start_browser: ({ id }) => start(id),
    save_browser: ({ settings }) => {
      if (settings.proxy === "bad") throw "Enter the proxy as http://host:port. https, socks4 and socks5 also work.";
    },
  };
  // What the window reads. The other commands are recorded.
  const reads = {
    get_state: () => {
      if (state.loading) return new Promise(() => {});
      if (state.broken) throw state.broken;
      return structuredClone(state);
    },
    list_apps: () => structuredClone(state.apps ?? someApps),
    get_question: () => structuredClone(state.question),
    list_records: () => [
      {
        name: "1-1",
        started: 1_790_000_000_000,
        finished: true,
        steps: [{ time: 0, tool: "browser_navigate", address: "https://shop.example/orders" }],
      },
    ],
    record_picture: () => null,
  };
  window.__TAURI_INTERNALS__ = {
    metadata: { currentWindow: { label: state.question ? "ask" : "main" } },
    transformCallback: (callback) => {
      const id = next++;
      callbacks[id] = callback;
      return id;
    },
    unregisterCallback: () => {},
    invoke: async (command, input) => {
      if (reads[command]) return reads[command]();
      window.calls.push([command, JSON.parse(JSON.stringify(input))]);
      return commands[command]?.(input);
    },
  };
}

const server = await preview({ preview: { port: 0, host: "127.0.0.1" }, logLevel: "warn" });
const browser = await chromium.launch({
  executablePath: process.env.TABKOALA_BROWSER_PATH,
  args: ["--password-store=basic", "--use-mock-keychain"],
});
try {
  const problems = [];
  async function open(state, colorScheme, width, system = "Macintosh") {
    const context = await browser.newContext({
      viewport: { width, height: 640 },
      deviceScaleFactor: 2,
      colorScheme,
      userAgent: system,
    });
    await context.route("**/favicon.ico", (route) => route.fulfill({ status: 204 }));
    const page = await context.newPage();
    page.setDefaultTimeout(10000);
    page.on("console", (message) => ["error", "warning"].includes(message.type()) && problems.push(message.text()));
    page.on("pageerror", (error) => problems.push(String(error)));
    await page.addInitScript(fakeBackend, { state, someApps });
    await page.goto(server.resolvedUrls.local[0]);
    if (!state.loading && !state.broken) await page.locator("h1").waitFor();
    return page;
  }
  const shoot = async (page, name) => {
    const wide = await page.evaluate(() => document.documentElement.scrollWidth > innerWidth);
    assert(!wide, `${name} scrolls sideways`);
    await page.screenshot({ path: path.join(folder, `${name}.png`) });
  };
  // Copies the texts from the window and uses them on a real browser that is already open.
  async function connectAgents() {
    const probe = createServer().listen(0, "127.0.0.1");
    await once(probe, "listening");
    const { port } = probe.address();
    await new Promise((done) => probe.close(done));
    const site = server.resolvedUrls.local[0];
    const agentBrowser = await chromium.launchPersistentContext("", {
      executablePath: process.env.TABKOALA_BROWSER_PATH,
      args: ["--password-store=basic", "--use-mock-keychain", `--remote-debugging-port=${port}`],
    });
    try {
      await agentBrowser.addCookies([{ name: "account", value: "signed-in", url: site }]);
      const endpoint = `http://127.0.0.1:${port}`;
      const page = await open(
        { ...start, browsers: [{ ...none, id: "1", name: "Agent", status: "running", endpoint }] },
        "light",
        880,
      );
      await page.context().grantPermissions(["clipboard-read", "clipboard-write"]);
      await page.getByRole("button", { name: "Connect an agent to Agent" }).click();
      await page.locator("summary", { hasText: "Set it up yourself" }).click();
      const copy = async (title) => {
        await page.locator("summary", { hasText: title }).last().click();
        await page.getByRole("button", { name: `Copy ${title}` }).click();
        await page.getByText("Copied").waitFor();
        const text = await page.evaluate(() => navigator.clipboard.readText());
        await page.getByText("Copied").waitFor({ state: "detached" });
        return text.replaceAll("\r\n", "\n");
      };
      const line = await copy("Claude Code");
      const { command, args } = JSON.parse(await copy("Other MCP clients (JSON)")).mcpServers[`tabkoala-${port}`];
      const code = await copy("Playwright code");
      await page.context().close();
      assert.equal(line, `claude mcp add tabkoala-${port} -- ${[command, ...args].join(" ")}`);
      assert.deepEqual([command, ...args], ["npx", "-y", "@playwright/mcp@latest", "--cdp-endpoint", endpoint]);

      // The same server as in @playwright/mcp, from the installed package. TABKOALA_TEST_NPX=1 runs the copied command itself.
      const cli = fileURLToPath(new URL("../node_modules/playwright-core/cli.js", import.meta.url));
      const [program, options] = process.env.TABKOALA_TEST_NPX
        ? [command, args]
        : [process.execPath, [cli, "mcp", ...args.slice(2)]];
      const agent = spawn(program, options, { cwd: folder, stdio: ["pipe", "pipe", "inherit"] });
      const lines = createInterface({ input: agent.stdout })[Symbol.asyncIterator]();
      const limit = setTimeout(() => agent.kill(), 60000);
      const send = (message) => agent.stdin.write(`${JSON.stringify({ jsonrpc: "2.0", ...message })}\n`);
      let id = 0;
      const ask = async (method, params) => {
        send({ id: ++id, method, params });
        for (;;) {
          const { value, done } = await lines.next();
          assert(!done, "the MCP server ended");
          const reply = JSON.parse(value);
          if (reply.id !== id) continue;
          assert(reply.result && !reply.result.isError, value);
          return JSON.stringify(reply.result);
        }
      };
      const { version } = JSON.parse(
        await ask("initialize", { protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: "check", version: "1" } }),
      ).serverInfo;
      send({ method: "notifications/initialized" });
      await ask("tools/call", { name: "browser_navigate", arguments: { url: site } });
      const seen = await ask("tools/call", {
        name: "browser_evaluate",
        arguments: { function: "() => document.title + ' / ' + document.cookie" },
      });
      assert(seen.includes("TabKoala Manager / account=signed-in"), seen);
      agent.stdin.end();
      await once(agent, "exit");
      clearTimeout(limit);
      console.log(`Playwright MCP ${version} (${program}) opened a page and read its title and cookie.`);

      const script = path.join(folder, "connect.mjs");
      const playwright = new URL("../node_modules/playwright-core/index.mjs", import.meta.url).href;
      writeFileSync(script, code.replace('"playwright"', JSON.stringify(playwright)).replace("https://example.com", site));
      const run = spawn(process.execPath, [script], { stdio: ["ignore", "pipe", "inherit"], timeout: 60000 });
      let output = "";
      run.stdout.on("data", (data) => (output += data));
      assert.deepEqual(await once(run, "close"), [0, null]);
      assert.equal(output.trim(), "TabKoala Manager");
      // Both have disconnected and the browser is still there.
      assert((await fetch(`${endpoint}/json/version`)).ok);
      await (await agentBrowser.newPage()).close();
      console.log("The Playwright code read the title. The browser stayed open.");
    } finally {
      await agentBrowser.close();
    }
  }
  const calls = (page) => page.evaluate(() => window.calls);

  await Promise.all(
    [
      ["light", 880],
      ["dark", 880],
      ["light", 380],
      ["dark", 380],
    ].map(async ([scheme, width]) => {
      const name = (part) => `${part}-${scheme}-${width}`;
      const question = { id: "1-2", browser: "1", name: "Research agent", color: "#1f6fb2", reason: "Sign in to the shop." };
      const asked = await open({ ...start, question }, scheme, width);
      await shoot(asked, name("question"));
      await asked.getByRole("button", { name: "Done" }).click();
      assert.deepEqual((await calls(asked)).at(-1), ["answer_question", { id: "1-2", done: true }]);
      await asked.close();
      let page = await open(start, scheme, width);
      await shoot(page, name("list"));

      await page.getByRole("button", { name: "History of Research agent" }).click();
      await page.getByText("1 step").click();
      await shoot(page, name("history"));
      await page.getByRole("button", { name: "Delete all" }).click();
      assert.deepEqual((await calls(page)).filter(([command]) => command === "delete_records").at(-1), [
        "delete_records",
        { id: "1", name: null },
      ]);
      await page.getByRole("button", { name: "Close" }).click();
      await page.getByRole("button", { name: "Connect an agent to Research agent" }).click();
      await page.getByRole("button", { name: "Connect Claude Code" }).waitFor();
      assert(await page.getByRole("button", { name: "Connect Cursor" }).isDisabled());
      await shoot(page, name("connect-apps"));
      await page.locator("summary", { hasText: "Set it up yourself" }).click();
      for (const title of ["Claude Code", "Other MCP clients (JSON)", "Playwright code"]) {
        await page.locator("summary", { hasText: title }).click();
        await page.getByRole("button", { name: `Copy ${title}` }).scrollIntoViewIfNeeded();
        await shoot(page, name(`connect-${title.split(" ")[0].toLowerCase()}`));
      }
      await page.getByRole("button", { name: "Close" }).click();
      await page.getByRole("button", { name: "Connect an agent to Scratch" }).click();
      await page.locator("summary", { hasText: "Set it up yourself" }).click();
      await page.getByText("These texts need a running browser").waitFor();
      await shoot(page, name("connect-stopped"));
      await page.getByRole("button", { name: "Start browser" }).click();
      await page.getByRole("dialog").getByRole("alert").waitFor();
      await page.getByRole("button", { name: "Close" }).click();

      await page.getByRole("button", { name: "Start Checkout tests" }).click();
      await page.getByRole("alert").waitFor();
      await shoot(page, name("limit"));

      await page.getByRole("button", { name: "Edit Research agent" }).click();
      assert.equal(await page.getByText("does not work on Windows").count(), 0);
      await shoot(page, name("edit"));
      await page.getByLabel("Proxy").fill("bad");
      await page.getByRole("button", { name: "Save" }).click();
      await page.getByRole("dialog").getByRole("alert").waitFor();
      await page.getByLabel("Proxy").fill("");
      await page.getByRole("button", { name: "Save" }).click();
      await page.getByRole("dialog").waitFor({ state: "detached" });
      assert.deepEqual((await calls(page)).at(-1), [
        "save_browser",
        {
          id: "1",
          settings: {
            name: "Research agent",
            color: "#1f6fb2",
            note: "Reads product pages every morning",
            proxy: "",
            language: "de-DE",
            timezone: "Europe/Berlin",
          },
        },
      ]);

      assert(await page.getByRole("button", { name: "Delete Research agent" }).isDisabled());
      await page.getByRole("button", { name: "Delete Scratch" }).click();
      await shoot(page, name("delete"));
      await page.keyboard.press("Enter"); // Cancel has the focus.
      assert(!(await calls(page)).some(([command]) => command === "delete_browser"));
      await page.getByRole("button", { name: "Delete Scratch" }).click();
      await page.getByRole("button", { name: "Delete", exact: true }).click();
      await page.getByRole("dialog").waitFor({ state: "detached" });
      assert.deepEqual((await calls(page)).at(-1), ["delete_browser", { id: "3" }]);

      await page.getByRole("button", { name: "Sign out" }).click();
      await shoot(page, name("sign-out"));
      await page.getByRole("dialog").getByRole("button", { name: "Sign out" }).click();
      await page.getByRole("dialog").waitFor({ state: "detached" });
      assert.equal((await calls(page)).at(-1)[0], "sign_out");

      await page.getByRole("button", { name: "Sign in" }).click();
      await page.getByRole("button", { name: "Continue" }).click();
      await page.getByText("ABCD2345").waitFor();
      await shoot(page, name("sign-in"));
      await page.getByRole("button", { name: "Open the page again" }).click();
      assert.equal((await calls(page)).at(-1)[0], "open_sign_in_page");
      await page.keyboard.press("Escape");
      await page.getByRole("dialog").waitFor({ state: "detached" });
      assert.equal((await calls(page)).at(-1)[0], "cancel_sign_in");
      // The answer to the cancelled sign-in comes while another dialog is open.
      await page.getByRole("button", { name: "New browser" }).click();
      await page.evaluate(() => window.finishSignIn());
      await page.waitForTimeout(100);
      assert(await page.getByRole("dialog", { name: "New browser" }).isVisible());
      await page.context().close();

      page = await open({ browsers: [], signedIn: false, download: 43 }, scheme, width);
      await shoot(page, name("empty"));
      await page.context().close();

      page = await open({ loading: true }, scheme, width);
      await page.getByText("Loading your browsers").waitFor();
      await page.waitForTimeout(700); // The message appears late.
      await shoot(page, name("loading"));
      await page.context().close();

      page = await open(
        {
          broken:
            "The browser list /Users/me/Library/Application Support/com.tabkoala.manager/browsers.json is damaged, so your browsers cannot be shown. Their data is still on this computer. (EOF while parsing an object at line 1 column 1)",
        },
        scheme,
        width,
      );
      await page.getByRole("button", { name: "Try again" }).click();
      await page.getByRole("alert").waitFor();
      await shoot(page, name("broken"));
      await page.context().close();

      // Connecting, disconnecting and what can go wrong.
      const one = { id: "claude-code", name: "Claude Code", entry: null, stale: false, problem: null };
      for (const [part, connect, apps] of [
        ["connecting", "slow", [one]],
        [
          "no-node",
          "Node.js 20 or later is needed, and it was not found on this computer. Install it from https://nodejs.org, then try again.",
          [one],
        ],
        ["no-apps", null, []],
        ["connected", null, [one]],
      ]) {
        page = await open(
          { browsers: [{ ...none, id: "3", name: "Scratch" }], signedIn: false, download: null, apps, connect },
          scheme,
          width,
        );
        await page.getByRole("button", { name: "Connect an agent to Scratch" }).click();
        if (apps.length) await page.getByRole("button", { name: "Connect Claude Code" }).click();
        const expected = {
          connecting: "Getting the Playwright MCP server",
          "no-node": "Node.js 20 or later",
          "no-apps": "No AI app was found",
          connected: "Start a new Claude Code session",
        }[part];
        await page.getByText(expected).last().waitFor();
        await shoot(page, name(part));
        if (part === "connected") {
          await page.getByRole("button", { name: "Disconnect Claude Code" }).click();
          await page.getByText("Disconnected from Claude Code.").waitFor();
          assert.deepEqual(
            (await calls(page)).map(([command]) => command),
            ["connect_app", "disconnect_app"],
          );
        }
        await page.context().close();
      }

      // The dialog follows the browser from stopped to running.
      page = await open(
        { browsers: [{ ...none, id: "3", name: "Scratch" }], signedIn: false, download: null, canStart: true },
        scheme,
        width,
      );
      await page.getByRole("button", { name: "Connect an agent to Scratch" }).click();
      await page.locator("summary", { hasText: "Set it up yourself" }).click();
      await page.getByRole("button", { name: "Start browser" }).click();
      await page.locator("summary", { hasText: "Claude Code" }).last().click();
      await page
        .getByText("claude mcp add tabkoala-9224 -- npx -y @playwright/mcp@latest --cdp-endpoint http://127.0.0.1:9224", {
          exact: true,
        })
        .waitFor();
      await page.context().close();
    }),
  );
  // The picture in README.md: the connect dialog with every AI app, one of them connected, and nothing wrong.
  const [first, ...others] = browsers;
  const apps = ["Claude Code", "Claude Desktop", "Codex", "Cursor"].map((title) => ({
    id: title.toLowerCase().replace(" ", "-"),
    name: title,
    entry: title === "Claude Code" ? "tabkoala-research" : null,
    stale: false,
    problem: null,
  }));
  const shown = [{ ...first, name: "Research", page: { ...first.page, title: "Product pages" } }, ...others];
  const readme = await open({ ...start, browsers: shown, apps }, "light", 880);
  await readme.getByRole("button", { name: "Connect an agent to Research" }).click();
  await readme.getByText("Connected as tabkoala-research").waitFor();
  await shoot(readme, "readme");
  await readme.context().close();

  // Without macOS window buttons the tab lines up with the content.
  for (const width of [380, 880, 1400]) {
    const page = await open(start, "light", width, "Windows");
    const left = (selector) => page.locator(selector).evaluate((element) => element.getBoundingClientRect().left);
    assert.equal(await left(".tab"), await left("h1"), `tab at ${width}`);
    await shoot(page, `windows-${width}`);
    await page.getByRole("button", { name: "Connect an agent to Research agent" }).click();
    await page.locator("summary", { hasText: "Set it up yourself" }).click();
    await page.locator("summary", { hasText: "Claude Code" }).last().click();
    await page.getByText("tabkoala-9223 -- cmd /c npx -y").waitFor();
    await page.getByRole("button", { name: "Close" }).click();
    const hint = page.getByText("The time zone does not work on Windows yet");
    await page.getByRole("button", { name: "Edit Scratch" }).click();
    assert.equal(await hint.count(), 0);
    await page.getByLabel("Time zone").selectOption("Asia/Tokyo");
    await hint.waitFor();
    await shoot(page, `windows-time-zone-${width}`);
    await page.context().close();
  }
  await connectAgents();
  assert.deepEqual(problems, []);
  console.log(`Window checks passed. Screenshots: ${folder}`);
} finally {
  await browser.close();
  await server.close();
}
