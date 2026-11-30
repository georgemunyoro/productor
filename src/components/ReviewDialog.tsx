import { useState } from "react";
import { useStore } from "../store";
import { useUi } from "../ui";

/** ⌘R: paste a pull request, several, or a Slack thread pointing at some, and an agent reviews them by your rules. */
export function ReviewDialog() {
  const open = useUi((s) => s.reviewOpen);
  if (!open) return null;
  return <Dialog />;
}

function Dialog() {
  const [text, setText] = useState("");
  const [starting, setStarting] = useState(false);
  const close = () => useUi.getState().setReviewOpen(false);
  const start = async () => {
    if (!text.trim() || starting) return;
    setStarting(true);
    const ok = await useStore.getState().startLinkReview(text);
    setStarting(false);
    if (ok) close();
  };
  return (
    <div className="palette-backdrop" onMouseDown={(e) => e.target === e.currentTarget && close()}>
      <div className="palette review-dialog" role="dialog" aria-label="Review">
        <h3>Review</h3>
        <textarea
          autoFocus
          rows={4}
          placeholder="Paste a pull request link, several, or a Slack thread that points at some"
          value={text}
          onChange={(e) => setText(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Escape") close();
            if (e.key === "Enter" && (e.metaKey || !e.shiftKey)) {
              e.preventDefault();
              void start();
            }
          }}
        />
        <div className="review-dialog-actions">
          <span className="hint">Reviewed by your rules in Settings. Each pull request gets its own review.</span>
          <button className="button primary small" disabled={!text.trim() || starting} onClick={() => void start()}>
            {starting ? "Starting…" : "Review"}
          </button>
        </div>
      </div>
    </div>
  );
}
