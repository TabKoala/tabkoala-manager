import { useEffect, useState } from "react";
import { type Question as Asked, answerQuestion, getQuestion, showBrowser } from "./backend";

/** The small window in which the person answers an agent. */
export function Question() {
  const [question, setQuestion] = useState<Asked | null>(null);
  const [error, setError] = useState("");
  useEffect(() => {
    const look = () => getQuestion().then(setQuestion, (reason) => setError(String(reason)));
    void look();
    const timer = window.setInterval(look, 500);
    return () => clearInterval(timer);
  }, []);
  if (!question) return null;

  const fail = (reason: unknown) => setError(String(reason));
  const answer = (done: boolean) => answerQuestion(question.id, done).catch(fail);
  return (
    <main className="question">
      <h1>
        {question.color && <span className="swatch" style={{ background: question.color }} />}
        {question.name}
      </h1>
      <p>The agent asks: {question.reason}</p>
      <p className="hint">Type passwords and codes only into the browser. The agent waits until you press Done.</p>
      {error && (
        <p className="error" role="alert">
          {error}
        </p>
      )}
      <div className="buttons">
        <button type="button" className="quiet" onClick={() => showBrowser(question.browser).catch(fail)}>
          Show browser
        </button>
        <button type="button" onClick={() => answer(false)}>
          I can't
        </button>
        <button type="button" className="main" onClick={() => answer(true)}>
          Done
        </button>
      </div>
    </main>
  );
}
