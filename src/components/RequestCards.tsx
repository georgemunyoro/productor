import { useState } from "react";
import Markdown from "react-markdown";
import remarkGfm from "remark-gfm";
import { AGENT_NAMES, type AgentKind, type PermissionRequest } from "../types";

interface Question {
  question: string;
  header?: string;
  options: { label: string; description?: string }[];
  multiSelect?: boolean;
}

/** A tool the agent may only run with the user's say-so. */
function PermissionCard(props: { request: PermissionRequest; agent: AgentKind; onAnswer: (allow: boolean) => void }) {
  const { request, agent, onAnswer } = props;
  const input = request.input;
  const path = typeof input.file_path === "string" ? input.file_path : null;
  const edit = path && (request.toolName === "Edit" || request.toolName === "Write" || request.toolName === "MultiEdit");
  const detail =
    typeof input.command === "string" ? input.command : edit ? null : JSON.stringify(input, null, 2);
  // An edit is shown as the lines it takes out and puts in.
  const changes: { old: string; new: string }[] = !edit
    ? []
    : request.toolName === "Write"
      ? [{ old: "", new: String(input.content ?? "") }]
      : request.toolName === "MultiEdit" && Array.isArray(input.edits)
        ? (input.edits as { old_string?: string; new_string?: string }[]).map((e) => ({ old: e.old_string ?? "", new: e.new_string ?? "" }))
        : [{ old: String(input.old_string ?? ""), new: String(input.new_string ?? "") }];
  const lines = (text: string, kind: "add" | "del") =>
    text ? text.split("\n").map((line, i) => <div key={`${kind}${i}`} className={`diff-row ${kind}`}><span className="line-text">{line || " "}</span></div>) : [];
  return (
    <div className="permission">
      <div className="permission-title">
        {edit
          ? `${AGENT_NAMES[agent]} wants to ${request.toolName === "Write" ? "write" : "edit"} ${path.split("/").pop()}`
          : `${AGENT_NAMES[agent]} wants to run ${request.toolName}`}
      </div>
      {edit && <span className="permission-path">{path}</span>}
      {detail !== null && <pre>{detail}</pre>}
      {edit && (
        <div className="permission-diff">
          {changes.map((change, i) => (
            <div key={i}>
              {lines(change.old, "del")}
              {lines(change.new, "add")}
            </div>
          ))}
        </div>
      )}
      <div className="permission-actions">
        <button className="button" onClick={() => onAnswer(false)}>
          Deny
        </button>
        <button className="button primary" onClick={() => onAnswer(true)}>
          Allow
        </button>
      </div>
    </div>
  );
}

/** A plan the agent has drawn up and wants approved before it starts. */
function PlanCard(props: { request: PermissionRequest; onAnswer: (allow: boolean) => void }) {
  const plan = typeof props.request.input.plan === "string" ? props.request.input.plan : "";
  return (
    <div className="permission plan">
      <div className="permission-title">Plan ready for your approval</div>
      <div className="prose plan-text">
        <Markdown remarkPlugins={[remarkGfm]}>{plan}</Markdown>
      </div>
      <div className="permission-actions">
        <button
          className="button"
          title="Stay in plan mode; tell the agent what to change"
          onClick={() => props.onAnswer(false)}
        >
          Keep planning
        </button>
        <button className="button primary" onClick={() => props.onAnswer(true)}>
          Approve and start
        </button>
      </div>
    </div>
  );
}

/** Questions the agent is asking; each takes a listed option or a typed answer. */
function QuestionCard(props: {
  request: PermissionRequest;
  onAnswer: (answers: Record<string, string>) => void;
  onDismiss: () => void;
}) {
  const questions = (props.request.input.questions as Question[] | undefined) ?? [];
  const [chosen, setChosen] = useState<Record<string, string[]>>({});
  const [typed, setTyped] = useState<Record<string, string>>({});

  const answerFor = (q: Question) => typed[q.question]?.trim() || (chosen[q.question] ?? []).join(", ");
  const complete = questions.every((q) => answerFor(q));

  const pick = (q: Question, label: string) => {
    const current = chosen[q.question] ?? [];
    const next = q.multiSelect
      ? current.includes(label)
        ? current.filter((l) => l !== label)
        : [...current, label]
      : [label];
    setChosen({ ...chosen, [q.question]: next });
    setTyped({ ...typed, [q.question]: "" });
  };

  return (
    <div className="permission question">
      {questions.map((q) => (
        <fieldset key={q.question}>
          <legend className="permission-title">{q.question}</legend>
          <div className="question-options">
            {q.options.map((option) => {
              const on = (chosen[q.question] ?? []).includes(option.label) && !typed[q.question];
              return (
                <button
                  key={option.label}
                  type="button"
                  className={"question-option" + (on ? " selected" : "")}
                  aria-pressed={on}
                  onClick={() => pick(q, option.label)}
                >
                  <strong>{option.label}</strong>
                  {option.description && <span>{option.description}</span>}
                </button>
              );
            })}
          </div>
          <input
            aria-label={`Another answer to: ${q.question}`}
            placeholder="Or type another answer…"
            value={typed[q.question] ?? ""}
            onChange={(e) => setTyped({ ...typed, [q.question]: e.target.value })}
          />
        </fieldset>
      ))}
      <div className="permission-actions">
        <button className="button" title="Decline to answer" onClick={props.onDismiss}>
          Skip
        </button>
        <button
          className="button primary"
          disabled={!complete}
          onClick={() => props.onAnswer(Object.fromEntries(questions.map((q) => [q.question, answerFor(q)])))}
        >
          Answer
        </button>
      </div>
    </div>
  );
}

/** Whatever the agent is waiting on the user for. */
export function RequestCard(props: {
  request: PermissionRequest;
  agent: AgentKind;
  onRespond: (allow: boolean) => void;
  onAnswer: (answers: Record<string, string>) => void;
}) {
  const { request, agent, onRespond, onAnswer } = props;
  if (request.toolName === "AskUserQuestion") {
    return <QuestionCard request={request} onAnswer={onAnswer} onDismiss={() => onRespond(false)} />;
  }
  if (request.toolName === "ExitPlanMode") return <PlanCard request={request} onAnswer={onRespond} />;
  return <PermissionCard request={request} agent={agent} onAnswer={onRespond} />;
}
