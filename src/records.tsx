import { useCallback, useEffect, useState } from "react";
import { type Browser, deleteRecords, type Entry, listRecords, recordPicture } from "./backend";
import { Dialog } from "./dialogs";

const date = new Intl.DateTimeFormat("en", { dateStyle: "medium", timeStyle: "short" });

function Item({ id, entry, remove }: { id: string; entry: Entry; remove: () => void }) {
  const [picture, setPicture] = useState<string | null>(null);
  const last = entry.steps.findLast((step) => step.address)?.address;
  return (
    <li>
      <details onToggle={(event) => event.currentTarget.open && recordPicture(id, entry.name).then(setPicture, () => {})}>
        <summary>
          {date.format(entry.started)}, {entry.steps.length === 1 ? "1 step" : `${entry.steps.length} steps`}
          {!entry.finished && ", not finished"}
        </summary>
        {last && <p className="address">{last}</p>}
        {picture && <img src={`data:image/jpeg;base64,${picture}`} alt="The browser at the end of the task" />}
        <ol>
          {entry.steps.map((step, at) => (
            <li key={at}>
              <code>{step.tool}</code> {step.address}
            </li>
          ))}
        </ol>
        <button type="button" onClick={remove} aria-label={`Delete the record of ${date.format(entry.started)}`}>
          Delete
        </button>
      </details>
    </li>
  );
}

/** What agents have done in a browser. */
export function RecordsDialog({ browser, close }: { browser: Browser; close: () => void }) {
  const [entries, setEntries] = useState<Entry[] | null>(null);
  const [error, setError] = useState("");
  const fail = useCallback((reason: unknown) => setError(String(reason)), []);
  const load = useCallback(() => listRecords(browser.id).then(setEntries, fail), [browser.id, fail]);
  useEffect(() => void load(), [load]);
  const remove = (name: string | null) => deleteRecords(browser.id, name).then(load, fail);
  return (
    <Dialog title={`History of ${browser.name}`} close={close}>
      <p className="hint">
        Kept on this computer for 30 days, 200 MB at most. A screenshot can show secrets that were on the screen, such as an API
        key. To keep none, edit the browser.
      </p>
      {entries?.length === 0 && <p>No agent has done anything here yet.</p>}
      <ul className="records">
        {entries?.map((entry) => (
          <Item key={entry.name} id={browser.id} entry={entry} remove={() => remove(entry.name)} />
        ))}
      </ul>
      {error && (
        <p className="error" role="alert">
          {error}
        </p>
      )}
      <div className="buttons">
        {!!entries?.length && (
          <button type="button" className="danger" onClick={() => remove(null)}>
            Delete all
          </button>
        )}
        <button type="button" onClick={close}>
          Close
        </button>
      </div>
    </Dialog>
  );
}
