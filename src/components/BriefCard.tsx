import { useContext } from "react";
import Markdown from "react-markdown";
import remarkGfm from "remark-gfm";
import { api } from "../api";
import type { Brief, Risk, TourStop } from "../replies";
import { useStore } from "../store";
import { briefOnly } from "../types";
import { ChatContext } from "./ReviewCard";

const LEVEL: Record<Risk["level"], string> = { high: "High risk", medium: "Medium risk", low: "Low risk" };

function Text({ children }: { children: string }) {
  return (
    <div className="prose">
      <Markdown remarkPlugins={[remarkGfm]}>{children}</Markdown>
    </div>
  );
}

const place = (r: { path: string; line: number | null }) => r.path && (r.line ? `${r.path}:${r.line}` : r.path);

/**
 * An agent's brief on a pull request, laid out to stand in for reading the
 * code: what it changes, where the risks are, and a walk through it in the
 * order that makes sense. Each part can be taken further in the chat.
 */
export function BriefCard({ brief }: { brief: Brief }) {
  const chatId = useContext(ChatContext);
  const chat = useStore((s) => s.chats.find((c) => c.id === chatId));
  const busy = useStore((s) => (chatId ? (s.statuses[chatId] ?? "idle") !== "idle" : true));
  const item = useStore((s) => s.inbox.find((i) => i.id === chat?.inboxId));
  const reviewing = useStore((s) => s.reviewingItemId !== null);
  const repo = brief.repo || chat?.linkedPr?.repo || "";
  const number = brief.number ?? chat?.linkedPr?.number ?? null;
  const url = number ? `https://github.com/${repo}/pull/${number}` : "";
  const { sendMessage, reviewInboxItem } = useStore.getState();
  const ask = (text: string) => chatId && void sendMessage(chatId, text);
  const prose = " Answer in plain prose, not as a brief or review block.";

  const review = () => {
    // Through the inbox item when there is one, so it shows the review.
    if (item && briefOnly(item)) void reviewInboxItem(item);
    else ask(`Now review pull request #${number} in ${repo}, building on what you read for the brief.`);
  };
  const check = (risk: Risk) =>
    ask(
      `Find out whether this risk from your brief is real: "${risk.title}"${risk.path ? ` (${place(risk)})` : ""}. ` +
        "Read whatever code you need, follow it through, and look for tests or callers that settle it. " +
        "Say plainly whether it can happen, how you know, and, if it can, a concrete case that triggers it." +
        prose,
    );
  const showCode = (stop: TourStop) =>
    ask(
      `Show me the code behind "${stop.title}" in your brief. Quote only the few lines that matter most from the ` +
        "pull request's version, and explain each one in a sentence: what it does and why it changed." +
        prose,
    );

  const high = brief.risks.filter((r) => r.level === "high").length;
  const mechanical = brief.tour.filter((t) => t.kind === "mechanical");
  const stops = brief.tour.filter((t) => t.kind !== "mechanical");

  return (
    <article className="review brief">
      {url && (
        <a
          className="review-pr"
          href={url}
          onClick={(e) => {
            e.preventDefault();
            void api.openUrl(url);
          }}
        >
          {repo} #{number}
          {brief.title && ` · ${brief.title}`}
        </a>
      )}
      <header className="brief-gist">
        <span className="brief-kicker">
          Brief
          {brief.size &&
            ` · ${brief.size.files} file${brief.size.files === 1 ? "" : "s"}` +
              (brief.size.meaningful < brief.size.files ? `, ${brief.size.meaningful} with real changes` : "")}
          {brief.risks.length > 0 &&
            ` · ${brief.risks.length} risk${brief.risks.length === 1 ? "" : "s"}` +
              (high > 0 ? `, ${high} high` : "")}
        </span>
        {brief.gist && <strong>{brief.gist}</strong>}
      </header>

      {brief.focus && (
        <section className="brief-focus">
          <h4>If you have five minutes</h4>
          <Text>{brief.focus}</Text>
        </section>
      )}

      {brief.background && (
        <section>
          <h4>Background</h4>
          <Text>{brief.background}</Text>
        </section>
      )}

      {brief.behaviour.length > 0 && (
        <section>
          <h4>What changes</h4>
          <ul className="brief-behaviour">
            {brief.behaviour.map((b, i) => (
              <li key={i}>
                {b.who && <span className="brief-who">{b.who}</span>}
                <div className="brief-before-after">
                  <span className="brief-label">Before</span>
                  <Text>{b.before || "—"}</Text>
                  <span className="brief-label">Now</span>
                  <Text>{b.after || "—"}</Text>
                </div>
              </li>
            ))}
          </ul>
        </section>
      )}

      <section>
        <h4>{brief.risks.length ? `Risks (${brief.risks.length})` : "Risks"}</h4>
        {brief.risks.length === 0 && <p className="hint">Nothing worth raising.</p>}
        <ul className="findings">
          {brief.risks.map((risk, i) => (
            <li key={i} className={`finding risk-${risk.level}`}>
              <div className="finding-head">
                <span className="finding-severity">{LEVEL[risk.level]}</span>
                <strong>{risk.title}</strong>
              </div>
              {risk.path && <span className="finding-place">{place(risk)}</span>}
              {risk.explanation && <Text>{risk.explanation}</Text>}
              {risk.check && (
                <div className="finding-fix">
                  <span>How to check</span>
                  <Text>{risk.check}</Text>
                </div>
              )}
              <div className="finding-actions">
                <button
                  className="button small"
                  disabled={busy}
                  title={busy ? "Wait for the agent to finish its turn" : "Have the agent read the code and settle it"}
                  onClick={() => check(risk)}
                >
                  Check if it's real
                </button>
              </div>
            </li>
          ))}
        </ul>
      </section>

      {stops.length > 0 && (
        <section>
          <h4>Walkthrough</h4>
          <ol className="brief-tour">
            {stops.map((stop, i) => (
              <Stop key={i} stop={stop} busy={busy} onShowCode={() => showCode(stop)} />
            ))}
          </ol>
          {mechanical.length > 0 && (
            <details className="brief-mechanical">
              <summary>
                Mechanical changes ({mechanical.reduce((n, s) => n + Math.max(1, s.files.length), 0)} files)
              </summary>
              <ol className="brief-tour">
                {mechanical.map((stop, i) => (
                  <Stop key={i} stop={stop} busy={busy} onShowCode={() => showCode(stop)} />
                ))}
              </ol>
            </details>
          )}
        </section>
      )}

      {brief.blastRadius && (
        <section>
          <h4>What else it touches</h4>
          <Text>{brief.blastRadius}</Text>
        </section>
      )}

      {(brief.tests.covered || brief.tests.missing) && (
        <section>
          <h4>Tests</h4>
          {brief.tests.covered && <Text>{brief.tests.covered}</Text>}
          {brief.tests.missing && (
            <div className="finding-fix">
              <span>Not covered</span>
              <Text>{brief.tests.missing}</Text>
            </div>
          )}
        </section>
      )}

      <footer className="brief-actions">
        <button
          className="button small primary"
          disabled={busy || reviewing || !number}
          title={busy ? "Wait for the agent to finish its turn" : "The agent reviews it by your rules, building on what it read"}
          onClick={review}
        >
          Review it
        </button>
        <button
          className="button small"
          disabled={busy}
          onClick={() =>
            ask(
              "I still don't follow this pull request. Explain it again from the start, more simply: what the " +
                "feature is, what was wrong or missing, and how the change deals with it. Use an everyday analogy " +
                "if it helps." +
                prose,
            )
          }
        >
          Explain it more simply
        </button>
        {url && (
          <button className="button small" onClick={() => void api.openUrl(url)}>
            Open on GitHub
          </button>
        )}
      </footer>
    </article>
  );
}

function Stop(props: { stop: TourStop; busy: boolean; onShowCode: () => void }) {
  const { stop } = props;
  return (
    <li className={"brief-stop" + (stop.lookClosely ? " look-closely" : "")}>
      <div className="finding-head">
        <strong>{stop.title}</strong>
        {stop.lookClosely && <span className="finding-severity">Look closely</span>}
      </div>
      {stop.explanation && <Text>{stop.explanation}</Text>}
      {stop.lookClosely && <p className="brief-why">{stop.lookClosely}</p>}
      <div className="brief-stop-foot">
        {stop.files.length > 0 && <span className="finding-place">{stop.files.join(", ")}</span>}
        <button
          className="link-button"
          disabled={props.busy}
          title={props.busy ? "Wait for the agent to finish its turn" : undefined}
          onClick={props.onShowCode}
        >
          Show me the code
        </button>
      </div>
    </li>
  );
}
