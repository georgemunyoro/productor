import { createContext, useContext, useState } from "react";
import Markdown from "react-markdown";
import remarkGfm from "remark-gfm";
import { api } from "../api";
import { highlightLine, languageFor } from "../highlight";
import { findingComment, type Finding, type Review } from "../replies";
import { useStore } from "../store";
import type { Verdict } from "../types";

/** The chat a piece of the transcript belongs to. */
export const ChatContext = createContext<string | null>(null);

const SEVERITY: Record<Finding["severity"], string> = {
  bug: "Bug",
  risk: "Risk",
  question: "Question",
  nit: "Small thing",
};

const VERDICT: Record<Review["verdict"], string> = {
  approve: "Would approve",
  request_changes: "Would request changes",
  comment: "Wants a closer look",
};

function Text({ children }: { children: string }) {
  return (
    <div className="prose">
      <Markdown remarkPlugins={[remarkGfm]}>{children}</Markdown>
    </div>
  );
}

function FindingCard(props: {
  finding: Finding;
  busy: boolean;
  onExplain: () => void;
  /** The comment to post for this finding; null when it is not included. */
  comment: string | null;
  onComment?: (text: string | null) => void;
}) {
  const { finding, busy, onExplain, comment, onComment } = props;
  const language = languageFor(finding.path);
  const place = finding.path && (finding.line ? `${finding.path}:${finding.line}` : finding.path);
  return (
    <li className={`finding ${finding.severity}`}>
      <div className="finding-head">
        <span className="finding-severity">{SEVERITY[finding.severity]}</span>
        <strong>{finding.title}</strong>
      </div>
      {place && <span className="finding-place">{place}</span>}
      {finding.code && (
        <pre className="finding-code hljs">
          {finding.code.split("\n").map((line, i) => (
            // highlightLine escapes the text, so this is markup we made ourselves.
            <div key={i} dangerouslySetInnerHTML={{ __html: highlightLine(line, language) || " " }} />
          ))}
        </pre>
      )}
      {finding.explanation && <Text>{finding.explanation}</Text>}
      {finding.suggestion && (
        <div className="finding-fix">
          <span>What to do</span>
          <Text>{finding.suggestion}</Text>
        </div>
      )}
      <div className="finding-actions">
        <button
          className="button small"
          disabled={busy}
          title={busy ? "Wait for the agent to finish its turn" : "Ask for a step-by-step example"}
          onClick={onExplain}
        >
          Explain further
        </button>
        {onComment && (
          <button className="button small" onClick={() => onComment(comment === null ? findingComment(finding) : null)}>
            {comment === null ? "Add to my review" : "In my review · leave out"}
          </button>
        )}
      </div>
    </li>
  );
}

const POST_LABEL: Record<Verdict, string> = {
  approve: "Approve",
  request_changes: "Request changes",
  comment: "Comment",
  pending: "Draft review",
};

/** A comment on one line, to post; `from` is the finding it came from, if any. */
interface LineDraft {
  path: string;
  line: number;
  body: string;
  from?: number;
}

/** An agent's review of a pull request, laid out to be read top to bottom. */
export function ReviewCard({ review }: { review: Review }) {
  const chatId = useContext(ChatContext);
  const chat = useStore((s) => s.chats.find((c) => c.id === chatId));
  const busy = useStore((s) => (chatId ? (s.statuses[chatId] ?? "idle") !== "idle" : true));
  // The pull request: as the review names it, else the one the chat is about.
  const repo = review.repo || chat?.linkedPr?.repo || "";
  const number = review.number ?? chat?.linkedPr?.number ?? null;
  const postedHere = useStore((s) =>
    Boolean(
      chatId &&
        s.transcripts[chatId]?.some((e) => e.type === "productor_review_posted" && e.repo === repo && e.number === number),
    ),
  );
  const [verdict, setVerdict] = useState<Verdict>(review.post?.verdict ?? review.verdict);
  const [body, setBody] = useState(review.post?.body ?? "");
  // Comments the rules chose are tied to the finding on the same line, so
  // the finding shows it is in the review.
  const [lines, setLines] = useState<LineDraft[]>(() =>
    (review.post?.comments ?? []).map((c) => {
      const from = review.findings.findIndex((f) => f.path === c.path && f.line === c.line);
      return from < 0 ? c : { ...c, from };
    }),
  );
  // Findings without a line go in the overall comment when added.
  const [loose, setLoose] = useState<Record<number, string>>({});
  const [posting, setPosting] = useState(false);
  const { sendMessage, reportError } = useStore.getState();
  const posted = review.posted || postedHere;
  const canPost = Boolean(repo && number && chatId) && !posted;

  const ask = (text: string) => chatId && void sendMessage(chatId, text);
  const explain = (finding: Finding) =>
    ask(
      `Explain this finding from your review in more depth, for someone new to this code: "${finding.title}"` +
        `${finding.path ? ` (${finding.path}${finding.line ? `:${finding.line}` : ""})` : ""}. ` +
        "Walk through one concrete example step by step: what situation triggers it, what the code does, " +
        "and what should happen instead. Define any term you use. Answer in plain prose, not as a review block.",
    );

  const commentFor = (i: number): string | null => {
    const onLine = lines.find((l) => l.from === i);
    return onLine ? onLine.body : (loose[i] ?? null);
  };
  const setComment = (i: number, text: string | null) => {
    const finding = review.findings[i];
    if (finding.path && finding.line) {
      setLines((all) => {
        const rest = all.filter((l) => l.from !== i);
        return text === null ? rest : [...rest, { path: finding.path, line: finding.line!, body: text, from: i }];
      });
    } else {
      setLoose((all) => {
        const next = { ...all };
        if (text === null) delete next[i];
        else next[i] = text;
        return next;
      });
    }
  };

  const toPost = lines.filter((l) => l.body.trim());
  const summary = [body.trim(), ...Object.values(loose).map((t) => t.trim())].filter(Boolean).join("\n\n");
  const nothingToSay = verdict !== "approve" && verdict !== "pending" && toPost.length === 0 && !summary;
  const post = async () => {
    if (!repo || !number || !chatId) return;
    setPosting(true);
    try {
      await api.postReview(chatId, repo, number, verdict, summary, toPost.map(({ path, line, body }) => ({ path, line, body })));
    } catch (e) {
      reportError(e);
    } finally {
      setPosting(false);
    }
  };
  const count = toPost.length;
  const postLabel =
    verdict === "approve" && count === 0
      ? `Approve #${number}`
      : `${POST_LABEL[verdict]}${count ? ` with ${count} comment${count === 1 ? "" : "s"}` : ""}`;

  return (
    <article className="review">
      {number && (
        <a className="review-pr" href={`https://github.com/${repo}/pull/${number}`} onClick={(e) => {
          e.preventDefault();
          void api.openUrl(`https://github.com/${repo}/pull/${number}`);
        }}>
          {repo} #{number}{review.title && ` · ${review.title}`}
        </a>
      )}
      <header className={`review-verdict is-${review.verdict}`}>
        <strong>{VERDICT[review.verdict]}</strong>
        {review.reason && <span>{review.reason}</span>}
      </header>

      {review.background && (
        <section>
          <h4>Background</h4>
          <Text>{review.background}</Text>
        </section>
      )}
      {review.change && (
        <section>
          <h4>What this pull request does</h4>
          <Text>{review.change}</Text>
        </section>
      )}
      {review.walkthrough.length > 0 && (
        <section>
          <h4>Where it changes things</h4>
          <dl className="review-files">
            {review.walkthrough.map((file, i) => (
              <div key={i}>
                <dt>{file.path}</dt>
                <dd>{file.what}</dd>
              </div>
            ))}
          </dl>
        </section>
      )}
      <div className="finding-actions">
        <button
          className="button small"
          disabled={busy}
          onClick={() =>
            ask(
              "I still don't follow what this pull request is about. Explain it again from the start, more simply: " +
                "what the feature is, what a user would have seen go wrong, and how the change fixes it. " +
                "Use an everyday analogy if it helps. Answer in plain prose, not as a review block.",
            )
          }
        >
          Explain it more simply
        </button>
      </div>

      <section>
        <h4>{review.findings.length === 0 ? "Findings" : `Findings (${review.findings.length})`}</h4>
        {review.findings.length === 0 && <p className="hint">Nothing to flag.</p>}
        <ul className="findings">
          {review.findings.map((finding, i) => (
            <FindingCard
              key={i}
              finding={finding}
              busy={busy}
              onExplain={() => explain(finding)}
              comment={commentFor(i)}
              onComment={canPost ? (text) => setComment(i, text) : undefined}
            />
          ))}
        </ul>
      </section>

      {(canPost || posted) && (
        <footer className="review-post">
          {posted ? (
            <span className="hint">Posted to #{number} on GitHub.</span>
          ) : (
            <>
              <h4>What goes to GitHub</h4>
              {lines.map((l, i) => (
                <div key={`${l.path}:${l.line}:${i}`} className="review-line">
                  <span className="finding-place">
                    {l.path}:{l.line}
                  </span>
                  <textarea
                    rows={3}
                    aria-label={`Comment on ${l.path} line ${l.line}`}
                    value={l.body}
                    onChange={(e) => setLines((all) => all.map((x, j) => (j === i ? { ...x, body: e.target.value } : x)))}
                  />
                  <button className="icon-button" title="Leave this comment out" onClick={() => setLines((all) => all.filter((_, j) => j !== i))}>
                    ×
                  </button>
                </div>
              ))}
              {Object.entries(loose).map(([i, text]) => (
                <div key={`loose:${i}`} className="review-line">
                  <span className="finding-place">In the overall comment: {review.findings[Number(i)].title}</span>
                  <textarea
                    rows={3}
                    aria-label="Comment for the overall review"
                    value={text}
                    onChange={(e) => setComment(Number(i), e.target.value)}
                  />
                  <button className="icon-button" title="Leave this comment out" onClick={() => setComment(Number(i), null)}>
                    ×
                  </button>
                </div>
              ))}
              <textarea
                rows={2}
                aria-label="Overall comment"
                placeholder="Overall comment (optional)"
                value={body}
                onChange={(e) => setBody(e.target.value)}
              />
              <div className="review-post-actions">
                <select aria-label="Verdict" value={verdict} onChange={(e) => setVerdict(e.target.value as Verdict)}>
                  <option value="approve">Approve</option>
                  <option value="pending">Draft review (you submit it on GitHub)</option>
                  <option value="comment">Comment</option>
                  <option value="request_changes">Request changes</option>
                </select>
                <button className="button primary small" disabled={posting || nothingToSay} onClick={post}>
                  {posting ? "Posting…" : postLabel}
                </button>
              </div>
            </>
          )}
        </footer>
      )}
    </article>
  );
}
