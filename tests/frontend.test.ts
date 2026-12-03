// Run with `pnpm test` (needs bun). These cover the interface's pure logic;
// the backend's tests live with the Rust code and run with `cargo test`.
import { describe, expect, test } from "bun:test";
import { rankFiles, tokenAt } from "../src/components/Composer";
import { prChips } from "../src/components/PrStatusMarks";
import { buildItems, groupWork } from "../src/components/Transcript";
import { parseDiff, showsLine } from "../src/diff";
import { splitBriefs, splitReplies, splitReviews, splitVideos } from "../src/replies";
import { conversationMarkdown } from "../src/exportChat";
import { highlightLine, languageFor } from "../src/highlight";
import { configOf, EMPTY_FORM, formFromJson, formOf, joinCommand, splitCommand } from "../src/mcp";
import type { AgentEvent, Chat, InboxItem, PrStatus, Workspace } from "../src/types";

describe("composer completions", () => {
  test("finds the file or command being typed at the caret", () => {
    expect(tokenAt("look at @src/ma", 15)).toEqual({ kind: "file", query: "src/ma", start: 8 });
    expect(tokenAt("@", 1)).toEqual({ kind: "file", query: "", start: 0 });
    expect(tokenAt("/rev", 4)).toEqual({ kind: "command", query: "rev", start: 0 });
  });

  test("ignores an @ inside a word and a slash that is not first", () => {
    expect(tokenAt("mail me@example", 15)).toBeNull();
    expect(tokenAt("see /review", 11)).toBeNull();
    expect(tokenAt("/review this", 12)).toBeNull();
  });

  test("ranks a matching file name above a matching directory", () => {
    const files = ["login/helpers.py", "views/login.py", "docs/guide.md", "views/relogin.py"];
    expect(rankFiles(files, "login")).toEqual(["views/login.py", "views/relogin.py", "login/helpers.py"]);
    expect(rankFiles(files, "zzz")).toEqual([]);
  });
});

describe("diff parsing", () => {
  const diff = [
    "diff --git a/a.txt b/a.txt",
    "index 1..2 100644",
    "--- a/a.txt",
    "+++ b/a.txt",
    "@@ -1,3 +1,4 @@",
    " one",
    "-two",
    "+TWO",
    " three",
    "+four",
    "diff --git a/old name.txt b/new.txt",
    "similarity index 100%",
    "rename from old name.txt",
    "rename to new.txt",
    "diff --git a/img.png b/img.png",
    "Binary files a/img.png and b/img.png differ",
  ].join("\n");

  test("numbers lines on both sides and counts changes", () => {
    const [file] = parseDiff(diff);
    expect(file.path).toBe("a.txt");
    expect([file.additions, file.deletions]).toEqual([2, 1]);
    expect(file.hunks[0].lines.map((l) => [l.kind, l.oldNo, l.newNo])).toEqual([
      ["ctx", 1, 1],
      ["del", 2, undefined],
      ["add", undefined, 2],
      ["ctx", 3, 3],
      ["add", undefined, 4],
    ]);
  });

  test("recognises renames and binary files", () => {
    const [, renamed, binary] = parseDiff(diff);
    expect([renamed.status, renamed.oldPath, renamed.path]).toEqual(["renamed", "old name.txt", "new.txt"]);
    expect(binary.binary).toBe(true);
  });
});

describe("transcript", () => {
  const assistant = (content: unknown[], parent: string | null = null): AgentEvent => ({
    type: "assistant",
    parent_tool_use_id: parent,
    message: { content, usage: { input_tokens: 10, cache_read_input_tokens: 990 } },
  });
  const events: AgentEvent[] = [
    { type: "productor_user", text: "do it", attachments: [] },
    assistant([{ type: "tool_use", id: "task", name: "Task", input: { description: "look around" } }]),
    assistant([{ type: "tool_use", id: "inner", name: "Grep", input: { pattern: "x" } }], "task"),
    { type: "user", parent_tool_use_id: null, message: { content: [{ type: "tool_result", tool_use_id: "task", content: "found", is_error: false }] } },
    assistant([{ type: "tool_use", id: "todo", name: "TodoWrite", input: { todos: [{ content: "a", status: "completed" }] } }]),
    assistant([{ type: "text", text: "Done." }]),
    { type: "result", subtype: "success", is_error: false, duration_ms: 65_000, modelUsage: { m: { contextWindow: 100_000 } } },
    { type: "productor_snapshot", turn: 1 },
    { type: "productor_user", text: "again", attachments: [] },
    { type: "productor_interrupted" },
  ];
  const items = buildItems(events);

  test("nests a subagent's steps under the tool call that started it", () => {
    const task = items.find((i) => i.kind === "tool" && i.name === "Task");
    expect(task?.kind === "tool" && task.steps.map((s) => s.kind)).toEqual(["tool"]);
    expect(task?.kind === "tool" && task.result).toBe("found");
    expect(items.filter((i) => i.kind === "tool")).toHaveLength(1);
  });

  test("turns a task list into a checklist and a result into a turn end", () => {
    expect(items.some((i) => i.kind === "todos")).toBe(true);
    const end = items.find((i) => i.kind === "turnEnd");
    expect(end).toMatchObject({ turn: 1, hasSnapshot: true, meta: "1m 5s · 1k of 100k context (1%)" });
  });

  test("folds runs of tool calls into one unit, leaving what was said in place", () => {
    const kinds = groupWork(items).map((i) => i.kind);
    expect(kinds).toEqual(["user", "work", "todos", "text", "turnEnd", "user", "notice"]);
    const thinkingOnly = groupWork([{ kind: "thinking", key: "t", text: "hm" }, { kind: "text", key: "x", text: "hi" }]);
    expect(thinkingOnly.map((i) => i.kind)).toEqual(["thinking", "text"]);
  });

  test("numbers each message by the turn it starts, and marks a cut-off turn", () => {
    expect(items.filter((i) => i.kind === "user").map((i) => i.kind === "user" && i.turn)).toEqual([1, 2]);
    expect(items[items.length - 1]).toMatchObject({ kind: "notice", error: true });
  });
});

describe("pull request chips", () => {
  const pr: PrStatus = {
    number: 1, title: "t", url: "u", state: "OPEN", draft: false, ci: "failing", failingChecks: ["lint"],
    review: "changes_requested", unresolvedThreads: ["a", "b"], mergeable: "conflicting", headSha: "x",
  };

  test("lists everything standing in the way of a merge", () => {
    expect(prChips(pr).map((c) => c.label)).toEqual(["CI failing", "Changes requested", "2 unresolved", "Conflicts"]);
  });

  test("a merged or closed pull request shows only that", () => {
    expect(prChips({ ...pr, state: "MERGED" }).map((c) => c.label)).toEqual(["Merged"]);
  });
});

test("exports a conversation without its tool calls", () => {
  const markdown = conversationMarkdown("Fix it", [
    { type: "productor_user", text: "please fix" },
    { type: "assistant", parent_tool_use_id: null, message: { content: [{ type: "tool_use", id: "t", name: "Bash", input: {} }] } },
    { type: "assistant", parent_tool_use_id: null, message: { content: [{ type: "text", text: "Looking." }] } },
    { type: "assistant", parent_tool_use_id: null, message: { content: [{ type: "text", text: "Fixed." }] } },
  ]);
  expect(markdown).toBe("# Fix it\n\n## You\n\nplease fix\n\n## Agent\n\nLooking.\n\nFixed.\n");
});

test("highlights known languages and escapes everything else", () => {
  expect(languageFor("src/app.tsx")).toBe("tsx");
  expect(languageFor("notes.unknownext")).toBeUndefined();
  expect(highlightLine("const a = 1;", "ts")).toContain("hljs-keyword");
  expect(highlightLine("<b>&", undefined)).toBe("&lt;b&gt;&amp;");
});

test("drafted review replies are taken out of the message and counted", () => {
  const block = '```productor-replies\n[{"thread": "T1", "reply": "Done."}, {"thread": "T2", "reply": "No."}]\n```';
  expect(splitReplies(`I fixed both.\n\n${block}`)).toEqual({ text: "I fixed both.", drafted: 2 });
  expect(splitReplies("Nothing drafted.")).toEqual({ text: "Nothing drafted.", drafted: 0 });
  // Half-streamed: the block is hidden but offers nothing yet.
  expect(splitReplies('Working.\n\n```productor-replies\n[{"thread": "T1", "re')).toEqual({ text: "Working.", drafted: 0 });
});

test("a thread is placed on the diff line it was written on", () => {
  const [file] = parseDiff("diff --git a/a.py b/a.py\n--- a/a.py\n+++ b/a.py\n@@ -10,3 +10,3 @@\n keep\n-old\n+new\n keep\n");
  expect(showsLine(file, "new", 11)).toBe(true);
  expect(showsLine(file, "old", 11)).toBe(true);
  expect(showsLine(file, "old", 10)).toBe(false);
  expect(showsLine(file, "new", 40)).toBe(false);
});

test("a review block is read out of the agent's message", () => {
  const review = {
    background: "B", change: "C", verdict: "request_changes", reason: "R",
    findings: [
      { severity: "nit", title: "Small" },
      { severity: "bug", title: "Big", path: "a.py", line: 3, code: "```py\nx = 1\n```" },
    ],
  };
  const found = splitReviews("Done.\n\n```productor-review\n" + JSON.stringify(review) + "\n```");
  expect(found.text).toBe("Done.");
  expect(found.reviews[0].findings.map((f) => f.title)).toEqual(["Big", "Small"]);
  expect(found.reviews[0].findings[0]).toMatchObject({ line: 3, code: "x = 1", suggestion: "" });
  expect(found.reviews[0]).toMatchObject({ verdict: "request_changes", post: null, posted: false, repo: "" });
  expect(splitReviews('Soon.\n```productor-review\n{"background": "Half')).toEqual({ text: "Soon.", reviews: [], writing: true });
  expect(splitReviews("Just prose.").reviews).toEqual([]);
});

test("a message can hold one review per pull request, each with what to post", () => {
  const block = (number: number, post: unknown) =>
    "```productor-review\n" + JSON.stringify({ repo: "PostHog/posthog", number, verdict: "approve", post, posted: number === 2 }) + "\n```";
  const message = `Two pull requests.\n\n${block(1, { verdict: "pending", body: "", comments: [{ path: "a.py", line: 3, body: "Drops rows." }, { path: "b.py", body: "no line" }] })}\n\n${block(2, { verdict: "approve" })}`;
  const found = splitReviews(message);
  expect(found.text).toBe("Two pull requests.");
  expect(found.reviews.map((r) => [r.repo, r.number, r.post?.verdict, r.posted])).toEqual([
    ["posthog/posthog", 1, "pending", false],
    ["posthog/posthog", 2, "approve", true],
  ]);
  expect(found.reviews[0].post?.comments).toEqual([{ path: "a.py", line: 3, body: "Drops rows." }]);
});

test("videos an agent rendered are taken out of its message", () => {
  const block = '```productor-video\n{"path": "/Users/me/productor/videos/c1/media/flow.mp4", "title": "How a query is parsed"}\n```';
  const found = splitVideos(`Here's the flow.\n\n${block}\n\nAsk if any step is unclear.`);
  expect(found.text).toBe("Here's the flow.\n\nAsk if any step is unclear.");
  expect(found.videos).toEqual([{ path: "/Users/me/productor/videos/c1/media/flow.mp4", title: "How a query is parsed" }]);
  expect(splitVideos("Rendering…\n```productor-video\n{\"pa").text).toBe("Rendering…");
  expect(splitVideos("```productor-video\nnot json\n```").videos).toEqual([]);
});

describe("MCP server settings", () => {
  test("a command line splits into words like a shell would and reads back the same", () => {
    expect(splitCommand(`npx -y  @scope/server "/Users/me/My Notes" --name='a "b"' c\\ d ""`)).toEqual([
      "npx", "-y", "@scope/server", "/Users/me/My Notes", `--name=a "b"`, "c d", "",
    ]);
    const words = ["uvx", "server", "/My Notes", "it's", "", "--k=v"];
    expect(splitCommand(joinCommand(words))).toEqual(words);
    expect(joinCommand(["npx", "-y", "@scope/server"])).toBe("npx -y @scope/server");
  });

  test("the form turns into the settings Claude Code keeps, and says what is missing", () => {
    const local = { ...EMPTY_FORM, name: "notes", command: 'uvx notes-server "/My Notes"', env: "API_KEY=a=b\n\n REGION = eu " };
    expect(configOf(local)).toEqual({
      config: { type: "stdio", command: "uvx", args: ["notes-server", "/My Notes"], env: { API_KEY: "a=b", REGION: "eu" } },
    });
    const remote = { ...EMPTY_FORM, name: "sentry", kind: "http" as const, url: " https://mcp.sentry.dev/mcp ", headers: "Authorization: Bearer a:b" };
    expect(configOf(remote)).toEqual({
      config: { type: "http", url: "https://mcp.sentry.dev/mcp", headers: { Authorization: "Bearer a:b" } },
    });
    expect(configOf({ ...remote, headers: "" })).toEqual({ config: { type: "http", url: "https://mcp.sentry.dev/mcp" } });

    const wrong = (form: typeof local) => "error" in configOf(form);
    expect(wrong({ ...local, name: "my notes" })).toBe(true);
    expect(wrong({ ...local, command: "  " })).toBe(true);
    expect(wrong({ ...local, env: "API_KEY" })).toBe(true);
    expect(wrong({ ...remote, url: "mcp.sentry.dev" })).toBe(true);
    expect(wrong({ ...remote, headers: "Bearer abc" })).toBe(true);
  });

  test("changing a server keeps the settings the form has no field for", () => {
    const original = { name: "docs", config: { type: "http", url: "https://a.test/mcp", headers: { "X-Key": "k" }, oauth: { clientId: "c" } } };
    const form = formOf(original);
    expect(form).toEqual({ name: "docs", kind: "http", command: "", env: "", url: "https://a.test/mcp", headers: "X-Key: k" });
    expect(configOf({ ...form, url: "https://b.test/mcp" }, original)).toEqual({
      config: { oauth: { clientId: "c" }, type: "http", url: "https://b.test/mcp", headers: { "X-Key": "k" } },
    });
    // They would mean nothing to a different kind of server.
    expect(configOf({ ...form, kind: "stdio", command: "docs-server" }, original)).toEqual({
      config: { type: "stdio", command: "docs-server", args: [], env: {} },
    });
    // A server written without a type is a command.
    expect(formOf({ name: "g", config: { command: "/bin/mcp-grafana", args: ["-t", "stdio"], env: { URL: "https://g.test" } } })).toMatchObject({
      kind: "stdio", command: "/bin/mcp-grafana -t stdio", env: "URL=https://g.test",
    });
  });

  test("pasted JSON settings fill the form in", () => {
    const wrapped = '{ "mcpServers": { "my.files": { "command": "npx", "args": ["-y", "files", "/tmp/a b"], "env": { "K": "v" } } } }';
    expect(formFromJson(wrapped)).toEqual({ name: "my-files", kind: "stdio", command: "npx -y files '/tmp/a b'", env: "K=v", url: "", headers: "" });
    expect(formFromJson('{ "sentry": { "type": "sse", "url": "https://s.test/sse" } }')).toMatchObject({ name: "sentry", kind: "sse", url: "https://s.test/sse" });
    expect(formFromJson('{ "url": "https://s.test/mcp" }')).toMatchObject({ name: "", kind: "http" });
    expect(formFromJson("https://s.test/mcp")).toBeNull();
    expect(formFromJson('{ "mcpServers": {} }')).toBeNull();
    expect(formFromJson('["a"]')).toBeNull();
  });
});

describe("briefs", () => {
  test("lay out risks worst first and mechanical changes last", () => {
    const block = {
      repo: "PostHog/posthog",
      number: 7,
      gist: "Caches cohort lookups.",
      tour: [
        { title: "Snapshots", kind: "mechanical", files: ["a.ambr"] },
        { title: "The cache", kind: "core", files: ["cache.py"], look_closely: "Invalidation is new." },
      ],
      risks: [
        { level: "low", title: "Slower first load" },
        { level: "high", title: "Stale cohorts", path: "cache.py", line: 12 },
        { level: "medium", title: "" },
      ],
      blast_radius: "Every insight with a cohort filter.",
      size: { files: 9, meaningful: 2 },
    };
    const { text, briefs, writing } = splitBriefs("Here it is.\n\n```productor-brief\n" + JSON.stringify(block) + "\n```");
    expect(text).toBe("Here it is.");
    expect(writing).toBe(false);
    const [brief] = briefs;
    expect(brief.repo).toBe("posthog/posthog");
    expect(brief.tour.map((t) => t.title)).toEqual(["The cache", "Snapshots"]);
    expect(brief.tour[0].lookClosely).toBe("Invalidation is new.");
    expect(brief.risks.map((r) => r.title)).toEqual(["Stale cohorts", "Slower first load"]);
    expect(brief.blastRadius).toBe("Every insight with a cohort filter.");
    expect(brief.size).toEqual({ files: 9, meaningful: 2 });
  });

  test("hide a brief while it is still arriving", () => {
    const { text, briefs, writing } = splitBriefs('Reading it now.\n\n```productor-brief\n{"gist": "Cach');
    expect([text, briefs.length, writing]).toEqual(["Reading it now.", 0, true]);
  });
});
