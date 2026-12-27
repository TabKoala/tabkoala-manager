import { useCallback, useEffect, useState } from "react";
import { ConnectDialog, CopyButton } from "./agents";
import { type Browser, deleteBrowser, getState, type State, showBrowser, signOut, startBrowser, stopBrowser } from "./backend";
import { ConfirmDialog, EditDialog, SignInDialog } from "./dialogs";
import { Koala } from "./Koala";
import { RecordsDialog } from "./records";

type Open =
  | { kind: "edit"; browser?: Browser }
  | { kind: "delete" | "connect" | "history"; browser: Browser }
  | { kind: "sign-in" | "sign-out" }
  | null;

const statusText = { stopped: "Stopped", starting: "Starting", running: "Running", stopping: "Stopping" };

function Row({
  browser,
  act,
  open,
  fail,
  busy,
}: {
  busy: boolean;
  browser: Browser;
  act: (work: Promise<void>) => void;
  open: (dialog: Open) => void;
  fail: (reason: string) => void;
}) {
  const { id, name, color, note, status, endpoint, page } = browser;
  const details = [browser.proxy, browser.language, browser.timezone].filter(Boolean);

  return (
    <li className="row" data-status={status}>
      <div className="about">
        <h2>
          {color && <span className="swatch" style={{ background: color }} />}
          {name}
        </h2>
        <p className="status">{statusText[status]}</p>
        {status === "running" && page && (
          <p className="page" title={page.url}>
            On: {page.title || page.url}
          </p>
        )}
        {note && <p className="note">{note}</p>}
        {details.length > 0 && (
          <p className="details">
            {details.map((text) => (
              <span key={text}>{text}</span>
            ))}
          </p>
        )}
      </div>
      <div className="actions">
        <button
          type="button"
          className="quiet"
          onClick={() => open({ kind: "connect", browser })}
          aria-label={`Connect an agent to ${name}`}
        >
          Connect an agent
        </button>
        <button
          type="button"
          className="quiet"
          onClick={() => open({ kind: "history", browser })}
          aria-label={`History of ${name}`}
        >
          History
        </button>
        <button type="button" className="quiet" onClick={() => open({ kind: "edit", browser })} aria-label={`Edit ${name}`}>
          Edit
        </button>
        <button
          type="button"
          className="quiet"
          onClick={() => open({ kind: "delete", browser })}
          disabled={status !== "stopped"}
          aria-label={`Delete ${name}`}
        >
          Delete
        </button>
        {status === "stopped" ? (
          <button
            type="button"
            className="main"
            disabled={busy}
            onClick={() => act(startBrowser(id))}
            aria-label={`Start ${name}`}
          >
            Start
          </button>
        ) : (
          <button type="button" onClick={() => act(stopBrowser(id))} disabled={status === "stopping"} aria-label={`Stop ${name}`}>
            Stop
          </button>
        )}
        {status === "running" && (
          <button type="button" className="main" onClick={() => act(showBrowser(id))} aria-label={`Show ${name}`}>
            Show
          </button>
        )}
      </div>
      {endpoint && status === "running" && (
        <div className="endpoint">
          <span>CDP address</span>
          <code>{endpoint}</code>
          <CopyButton text={endpoint} label="Copy CDP address" fail={fail} />
        </div>
      )}
    </li>
  );
}

function Dialogs({
  dialog,
  browsers,
  downloading,
  close,
  refresh,
}: {
  dialog: Open;
  browsers: Browser[];
  downloading: string;
  close: () => void;
  refresh: () => Promise<void>;
}) {
  switch (dialog?.kind) {
    case "connect": {
      // The newest state of the browser, not the one from when the window was opened.
      const browser = browsers.find((browser) => browser.id === dialog.browser.id);
      return browser && <ConnectDialog browser={browser} downloading={downloading} close={close} refresh={refresh} />;
    }
    case "history":
      return <RecordsDialog browser={dialog.browser} close={close} />;
    case "edit":
      return <EditDialog browser={dialog.browser} close={close} />;
    case "delete":
      return (
        <ConfirmDialog
          title={`Delete ${dialog.browser.name}?`}
          action="Delete"
          work={() => deleteBrowser(dialog.browser.id)}
          close={close}
        >
          This deletes its cookies, sign-ins and history from this computer. You cannot undo this.
        </ConfirmDialog>
      );
    case "sign-out":
      return (
        <ConfirmDialog title="Sign out?" action="Sign out" work={signOut} close={close}>
          This deletes your API key from this computer. The tabkoala command line uses the same key, so it is signed out too.
        </ConfirmDialog>
      );
    case "sign-in":
      return <SignInDialog close={close} />;
    default:
      return null;
  }
}

export function App() {
  const [state, setState] = useState<State | null>(null);
  const [error, setError] = useState("");
  const [dialog, setDialog] = useState<Open>(null);

  const refresh = useCallback(() => getState().then(setState, (reason) => setError(String(reason))), []);
  const act = (work: Promise<void>) => {
    setError("");
    work.catch((reason) => setError(String(reason))).finally(refresh);
    void refresh();
  };

  const active = state?.browsers.some((browser) => browser.status !== "stopped") ?? false;
  useEffect(() => void refresh(), [refresh]);
  const download = state?.download ?? null;
  const downloading = download === null ? "" : `Downloading the TabKoala browser (${download}%)...`;
  const often = active || download !== null;
  // The user can close a browser from its own window, and an AI app can start one, so the window keeps looking. The next
  // look waits for the last one, so that a slow one does not pile up.
  useEffect(() => {
    let timer = 0;
    let gone = false;
    const later = () => {
      timer = window.setTimeout(() => void refresh().finally(() => gone || later()), often ? 1000 : 3000);
    };
    later();
    return () => {
      gone = true;
      clearTimeout(timer);
    };
  }, [often, refresh]);

  const close = () => {
    setDialog(null);
    void refresh();
  };

  return (
    <>
      <header data-tauri-drag-region>
        <div className="tab" data-tauri-drag-region>
          TabKoala
          <Koala awake={active} />
        </div>
        {state && (
          <div className="account">
            {state.signedIn && <span>Signed in</span>}
            <button type="button" className="quiet" onClick={() => setDialog({ kind: state.signedIn ? "sign-out" : "sign-in" })}>
              {state.signedIn ? "Sign out" : "Sign in"}
            </button>
          </div>
        )}
      </header>
      <main>
        {error && (
          <p className="message error" role="alert">
            <span>{error}</span>
            <button type="button" className="quiet" onClick={() => setError("")}>
              Dismiss
            </button>
          </p>
        )}
        {downloading && (
          <p className="message" role="status">
            {downloading}
          </p>
        )}
        {!state &&
          (error ? (
            <button
              type="button"
              onClick={() => {
                setError("");
                void refresh();
              }}
            >
              Try again
            </button>
          ) : (
            <p className="loading" role="status">
              Loading your browsers...
            </p>
          ))}
        {state &&
          (state.browsers.length === 0 ? (
            <div className="empty">
              <h1>No browsers yet</h1>
              <p>
                Each browser keeps its own cookies and sign-ins on this computer. Start one, then connect your AI agent to it.
              </p>
              <button type="button" className="main" onClick={() => setDialog({ kind: "edit" })}>
                New browser
              </button>
            </div>
          ) : (
            <>
              <div className="title">
                <h1>Browsers</h1>
                <button type="button" onClick={() => setDialog({ kind: "edit" })}>
                  New browser
                </button>
              </div>
              <ul>
                {state.browsers.map((browser) => (
                  <Row key={browser.id} browser={browser} act={act} open={setDialog} fail={setError} busy={download !== null} />
                ))}
              </ul>
            </>
          ))}
      </main>
      <Dialogs dialog={dialog} browsers={state?.browsers ?? []} downloading={downloading} close={close} refresh={refresh} />
    </>
  );
}
