import { type FormEvent, type ReactNode, useEffect, useRef, useState } from "react";
import { type Browser, cancelSignIn, openSignInPage, type Settings, saveBrowser, signIn } from "./backend";

export function Dialog({ title, close, children }: { title: string; close: () => void; children: ReactNode }) {
  const ref = useRef<HTMLDialogElement>(null);
  useEffect(() => ref.current?.showModal(), []);
  return (
    <dialog
      ref={ref}
      aria-labelledby="dialog-title"
      onCancel={(event) => {
        event.preventDefault();
        close();
      }}
    >
      <h2 id="dialog-title">{title}</h2>
      {children}
    </dialog>
  );
}

/** False once the dialog is gone, so that a late answer does not close or change the next one. */
function useStillOpen() {
  const open = useRef(true);
  useEffect(() => {
    open.current = true;
    return () => {
      open.current = false;
    };
  }, []);
  return open;
}

const colors: [string, string][] = [
  ["#2f7d5b", "Green"],
  ["#1f6fb2", "Blue"],
  ["#6c4fb8", "Purple"],
  ["#b83a7a", "Pink"],
  ["#c0392b", "Red"],
  ["#d9731a", "Orange"],
  ["#c9a20c", "Yellow"],
  ["#4a5560", "Grey"],
];

const languages = [
  "ar",
  "cs-CZ",
  "da-DK",
  "de-DE",
  "el-GR",
  "en-AU",
  "en-CA",
  "en-GB",
  "en-US",
  "es-ES",
  "es-MX",
  "fi-FI",
  "fr-CA",
  "fr-FR",
  "he-IL",
  "hi-IN",
  "hu-HU",
  "id-ID",
  "it-IT",
  "ja-JP",
  "ko-KR",
  "nb-NO",
  "nl-NL",
  "pl-PL",
  "pt-BR",
  "pt-PT",
  "ro-RO",
  "ru-RU",
  "sv-SE",
  "th-TH",
  "tr-TR",
  "uk-UA",
  "vi-VN",
  "zh-CN",
  "zh-TW",
];
const languageNames = new Intl.DisplayNames("en", { type: "language" });
const timezones = Intl.supportedValuesOf("timeZone");

function Choice({
  name,
  label,
  value,
  options,
  onChange,
}: {
  name: string;
  label: string;
  value: string;
  options: [string, string][];
  onChange?: (value: string) => void;
}) {
  const known = !value || options.some(([option]) => option === value);
  return (
    <label>
      {label}
      <select name={name} defaultValue={value} onChange={(event) => onChange?.(event.target.value)}>
        <option value="">Same as this computer</option>
        {!known && <option value={value}>{value}</option>}
        {options.map(([option, text]) => (
          <option key={option} value={option}>
            {text}
          </option>
        ))}
      </select>
    </label>
  );
}

export function EditDialog({ browser, close }: { browser?: Browser; close: () => void }) {
  const [error, setError] = useState("");
  const [timezone, setTimezone] = useState(browser?.timezone ?? "");
  const submit = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const settings = Object.fromEntries(new FormData(event.currentTarget)) as Settings;
    saveBrowser(browser?.id ?? null, settings).then(close, (reason) => setError(String(reason)));
  };
  return (
    <Dialog title={browser ? "Edit browser" : "New browser"} close={close}>
      <form onSubmit={submit}>
        <label>
          Name
          <input name="name" defaultValue={browser?.name} required maxLength={60} autoComplete="off" autoFocus />
        </label>
        <fieldset className="colors">
          <legend>Window colour</legend>
          {colors.map(([color, text]) => (
            <input
              key={color}
              type="radio"
              name="color"
              value={color}
              aria-label={text}
              title={text}
              defaultChecked={color === (browser?.color || colors[0]?.[0])}
              style={{ background: color }}
            />
          ))}
        </fieldset>
        <label className="check">
          <input type="checkbox" name="screenshots" value="off" defaultChecked={browser?.screenshots === "off"} />
          Keep no screenshots of what agents do
        </label>
        <label>
          Note
          <textarea name="note" defaultValue={browser?.note} maxLength={500} rows={2} />
        </label>
        <div className="field">
          <label>
            Proxy
            <input
              name="proxy"
              defaultValue={browser?.proxy}
              placeholder="http://host:port"
              maxLength={300}
              autoComplete="off"
              autoCapitalize="off"
              spellCheck={false}
              aria-describedby="proxy-help"
            />
          </label>
          <small id="proxy-help">http, https, socks4 or socks5. Leave empty for a direct connection.</small>
        </div>
        <div className="pair">
          <Choice
            name="language"
            label="Language"
            value={browser?.language ?? ""}
            options={languages.map((code) => [code, languageNames.of(code) ?? code])}
          />
          <Choice
            name="timezone"
            label="Time zone"
            value={browser?.timezone ?? ""}
            options={timezones.map((zone) => [zone, zone.replaceAll("_", " ")])}
            onChange={setTimezone}
          />
        </div>
        {timezone && navigator.userAgent.includes("Windows") && (
          <p className="hint" role="status">
            The time zone does not work on Windows yet. Websites see the time zone of this computer.
          </p>
        )}
        {browser && browser.status !== "stopped" && (
          <p className="hint">Proxy, language and time zone change the next time this browser starts.</p>
        )}
        {error && (
          <p className="error" role="alert">
            {error}
          </p>
        )}
        <div className="buttons">
          <button type="button" onClick={close}>
            Cancel
          </button>
          <button type="submit" className="main">
            {browser ? "Save" : "Create"}
          </button>
        </div>
      </form>
    </Dialog>
  );
}

export function ConfirmDialog({
  title,
  action,
  work,
  close,
  children,
}: {
  title: string;
  action: string;
  work: () => Promise<void>;
  close: () => void;
  children: ReactNode;
}) {
  const [error, setError] = useState("");
  const open = useStillOpen();
  const run = () =>
    work().then(
      () => open.current && close(),
      (reason) => open.current && setError(String(reason)),
    );
  return (
    <Dialog title={title} close={close}>
      <p>{children}</p>
      {error && (
        <p className="error" role="alert">
          {error}
        </p>
      )}
      <div className="buttons">
        {/* biome-ignore lint/a11y/noAutofocus: Enter must not delete. */}
        <button type="button" onClick={close} autoFocus>
          Cancel
        </button>
        <button type="button" className="danger" onClick={run}>
          {action}
        </button>
      </div>
    </Dialog>
  );
}

export function SignInDialog({ close }: { close: () => void }) {
  const [started, setStarted] = useState(false);
  const [code, setCode] = useState("");
  const [error, setError] = useState("");
  const open = useStillOpen();
  const start = () => {
    setStarted(true);
    setError("");
    signIn(setCode).then(
      () => open.current && close(),
      (reason) => {
        if (!open.current) return;
        setStarted(false);
        setCode("");
        setError(String(reason));
      },
    );
  };
  const cancel = () => {
    if (started) void cancelSignIn();
    close();
  };
  return (
    <Dialog title="Sign in with GitHub" close={cancel}>
      {code ? (
        <>
          <p>Your web browser opened a TabKoala page. Approve there if it shows this code:</p>
          <p className="code">{code}</p>
          <p className="hint" role="status">
            Waiting for you to approve...
          </p>
        </>
      ) : (
        <p>
          This opens a TabKoala page in your web browser. Signing in replaces your API key, so other computers need to sign in
          again.
        </p>
      )}
      {error && (
        <p className="error" role="alert">
          {error}
        </p>
      )}
      <div className="buttons">
        <button type="button" onClick={cancel}>
          Cancel
        </button>
        {code && (
          <button type="button" onClick={() => openSignInPage().catch((reason) => setError(String(reason)))}>
            Open the page again
          </button>
        )}
        {!code && (
          <button type="button" className="main" onClick={start} disabled={started}>
            {error ? "Try again" : "Continue"}
          </button>
        )}
      </div>
    </Dialog>
  );
}
