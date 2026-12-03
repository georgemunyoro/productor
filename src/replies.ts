const FENCE = "```productor-replies";

/**
 * Separates an agent's message from the block of drafted review replies it
 * was asked to end with. `drafted` is how many replies the block holds.
 */
export function splitReplies(text: string): { text: string; drafted: number } {
  const start = text.lastIndexOf(FENCE);
  if (start < 0) return { text, drafted: 0 };
  const rest = text.slice(start + FENCE.length);
  const end = rest.indexOf("```");
  // While the block is still streaming in, hide what there is of it.
  const body = end < 0 ? rest : rest.slice(0, end);
  const after = end < 0 ? "" : rest.slice(end + 3);
  let drafted = 0;
  try {
    const parsed: unknown = JSON.parse(body);
    if (Array.isArray(parsed)) drafted = parsed.length;
  } catch {
    // Unfinished or malformed: nothing to offer yet.
  }
  return { text: (text.slice(0, start) + after).trim(), drafted };
}

const REVIEW_FENCE = "```productor-review";

export type Severity = "bug" | "risk" | "question" | "nit";

export interface Finding {
  severity: Severity;
  title: string;
  path: string;
  line: number | null;
  code: string;
  explanation: string;
  suggestion: string;
}

/** What the user's rules say to post: a verdict, an overall comment and comments on lines. */
export interface ReviewPost {
  verdict: "approve" | "request_changes" | "comment" | "pending";
  body: string;
  comments: { path: string; line: number; body: string }[];
}

/** An agent's review of a pull request, as it was asked to structure it. */
export interface Review {
  /** `owner/name`; empty in reviews written before it was asked for. */
  repo: string;
  number: number | null;
  title: string;
  background: string;
  change: string;
  walkthrough: { path: string; what: string }[];
  findings: Finding[];
  verdict: "approve" | "request_changes" | "comment";
  reason: string;
  /** Null in reviews written before rules said what to post. */
  post: ReviewPost | null;
  /** The agent posted it itself. */
  posted: boolean;
}

/** Where the JSON value starting at `from` ends, or -1 if it is unfinished. */
function jsonEnd(text: string, from: number): number {
  let depth = 0;
  let inString = false;
  for (let i = from; i < text.length; i++) {
    const c = text[i];
    if (inString) {
      if (c === "\\") i++;
      else if (c === '"') inString = false;
    } else if (c === '"') inString = true;
    else if (c === "{" || c === "[") depth++;
    else if ((c === "}" || c === "]") && --depth === 0) return i + 1;
  }
  return -1;
}

const str = (v: unknown) => (typeof v === "string" ? v.trim() : "");
const list = (v: unknown): Record<string, unknown>[] =>
  Array.isArray(v) ? v.filter((x) => x && typeof x === "object") : [];

function readReview(raw: Record<string, unknown>): Review {
  const severities: Severity[] = ["bug", "risk", "question", "nit"];
  const verdict = str(raw.verdict);
  const post = raw.post && typeof raw.post === "object" ? (raw.post as Record<string, unknown>) : null;
  const postVerdict = str(post?.verdict);
  return {
    repo: str(raw.repo).toLowerCase(),
    number: typeof raw.number === "number" ? raw.number : null,
    title: str(raw.title),
    background: str(raw.background),
    change: str(raw.change),
    walkthrough: list(raw.walkthrough).map((w) => ({ path: str(w.path), what: str(w.what) })),
    findings: list(raw.findings)
      .map((f) => ({
        severity: severities.find((s) => s === str(f.severity)) ?? "risk",
        title: str(f.title),
        path: str(f.path),
        line: typeof f.line === "number" ? f.line : null,
        code: typeof f.code === "string" ? f.code.replace(/^```.*\n|\n```\s*$/g, "") : "",
        explanation: str(f.explanation),
        suggestion: str(f.suggestion),
      }))
      // Worst first, in the order they were given within a severity.
      .sort((a, b) => severities.indexOf(a.severity) - severities.indexOf(b.severity)),
    verdict: verdict === "approve" || verdict === "request_changes" ? verdict : "comment",
    reason: str(raw.reason),
    post: post && {
      verdict:
        postVerdict === "approve" || postVerdict === "request_changes" || postVerdict === "pending" ? postVerdict : "comment",
      body: str(post.body),
      comments: list(post.comments)
        .filter((c) => str(c.path) && typeof c.line === "number" && str(c.body))
        .map((c) => ({ path: str(c.path), line: c.line as number, body: str(c.body) })),
    },
    posted: raw.posted === true,
  };
}

/**
 * Takes the JSON blocks marked by `fence` out of an agent's message, read
 * by `read`. `writing` is set while a block is still arriving.
 */
function splitBlocks<T>(text: string, fence: string, read: (raw: Record<string, unknown>) => T) {
  const blocks: T[] = [];
  const kept: string[] = [];
  let from = 0;
  let writing = false;
  for (;;) {
    const start = text.indexOf(fence, from);
    if (start < 0) {
      kept.push(text.slice(from));
      break;
    }
    kept.push(text.slice(from, start));
    const open = text.indexOf("{", start);
    const end = open < 0 ? -1 : jsonEnd(text, open);
    if (end < 0) {
      writing = true;
      break;
    }
    try {
      blocks.push(read(JSON.parse(text.slice(open, end))));
    } catch {
      // Not what was asked for; show it as it was written.
      kept.push(text.slice(start, end));
    }
    from = end;
    const close = text.slice(from).match(/^\s*```/);
    if (close) from += close[0].length;
  }
  return { text: kept.map((t) => t.trim()).filter(Boolean).join("\n\n"), blocks, writing };
}

/**
 * Separates an agent's message from the review blocks it ends with, one per
 * pull request. `writing` is set while a block is still arriving.
 */
export function splitReviews(text: string): { text: string; reviews: Review[]; writing: boolean } {
  const { blocks, ...rest } = splitBlocks(text, REVIEW_FENCE, readReview);
  return { ...rest, reviews: blocks };
}

const BRIEF_FENCE = "```productor-brief";

export type RiskLevel = "high" | "medium" | "low";

/** Something in a pull request that could go wrong, and how to find out. */
export interface Risk {
  level: RiskLevel;
  title: string;
  explanation: string;
  path: string;
  line: number | null;
  check: string;
}

/** One stop on a walk through a pull request. */
export interface TourStop {
  title: string;
  explanation: string;
  files: string[];
  kind: "core" | "supporting" | "mechanical";
  /** Why this stop deserves a careful look; empty if it does not. */
  lookClosely: string;
}

/** An agent's brief on a pull request: enough to review it without reading the code. */
export interface Brief {
  repo: string;
  number: number | null;
  title: string;
  gist: string;
  background: string;
  behaviour: { who: string; before: string; after: string }[];
  tour: TourStop[];
  risks: Risk[];
  blastRadius: string;
  tests: { covered: string; missing: string };
  focus: string;
  size: { files: number; meaningful: number } | null;
}

function readBrief(raw: Record<string, unknown>): Brief {
  const levels: RiskLevel[] = ["high", "medium", "low"];
  const kinds: TourStop["kind"][] = ["core", "supporting", "mechanical"];
  const tests = raw.tests && typeof raw.tests === "object" ? (raw.tests as Record<string, unknown>) : {};
  const size = raw.size && typeof raw.size === "object" ? (raw.size as Record<string, unknown>) : null;
  const tour = list(raw.tour).map((t) => ({
    title: str(t.title),
    explanation: str(t.explanation),
    files: Array.isArray(t.files) ? t.files.map(str).filter(Boolean) : [],
    kind: kinds.find((k) => k === str(t.kind)) ?? "supporting",
    lookClosely: str(t.look_closely ?? t.lookClosely),
  }));
  return {
    repo: str(raw.repo).toLowerCase(),
    number: typeof raw.number === "number" ? raw.number : null,
    title: str(raw.title),
    gist: str(raw.gist),
    background: str(raw.background),
    behaviour: list(raw.behaviour)
      .map((b) => ({ who: str(b.who), before: str(b.before), after: str(b.after) }))
      .filter((b) => b.before || b.after),
    // Mechanical stops go last whatever order they came in.
    tour: [...tour.filter((t) => t.kind !== "mechanical"), ...tour.filter((t) => t.kind === "mechanical")],
    risks: list(raw.risks)
      .map((r) => ({
        level: levels.find((l) => l === str(r.level)) ?? "medium",
        title: str(r.title),
        explanation: str(r.explanation),
        path: str(r.path),
        line: typeof r.line === "number" ? r.line : null,
        check: str(r.check),
      }))
      .filter((r) => r.title)
      .sort((a, b) => levels.indexOf(a.level) - levels.indexOf(b.level)),
    blastRadius: str(raw.blast_radius ?? raw.blastRadius),
    tests: { covered: str(tests.covered), missing: str(tests.missing) },
    focus: str(raw.focus),
    size:
      size && typeof size.files === "number"
        ? { files: size.files, meaningful: typeof size.meaningful === "number" ? size.meaningful : size.files }
        : null,
  };
}

/** Separates an agent's message from the brief blocks in it. */
export function splitBriefs(text: string): { text: string; briefs: Brief[]; writing: boolean } {
  const { blocks, ...rest } = splitBlocks(text, BRIEF_FENCE, readBrief);
  return { ...rest, briefs: blocks };
}

/** What a finding says as a comment on the pull request. */
export function findingComment(finding: Finding): string {
  return [finding.title, finding.explanation, finding.suggestion].filter(Boolean).join("\n\n");
}

const VIDEO_FENCE = "```productor-video";

/** A video an agent rendered to explain something. */
export interface Video {
  path: string;
  title: string;
}

/**
 * Takes the videos an agent offered out of its message. A block holds one
 * video, or a list of them.
 */
export function splitVideos(text: string): { text: string; videos: Video[] } {
  const videos: Video[] = [];
  const kept: string[] = [];
  let from = 0;
  for (;;) {
    const start = text.indexOf(VIDEO_FENCE, from);
    if (start < 0) {
      kept.push(text.slice(from));
      break;
    }
    kept.push(text.slice(from, start));
    const close = text.indexOf("```", start + VIDEO_FENCE.length);
    // Still arriving: hide what there is of it.
    if (close < 0) break;
    try {
      const parsed: unknown = JSON.parse(text.slice(start + VIDEO_FENCE.length, close));
      for (const v of list(Array.isArray(parsed) ? parsed : [parsed])) {
        if (str(v.path)) videos.push({ path: str(v.path), title: str(v.title) });
      }
    } catch {
      kept.push(text.slice(start, close + 3));
    }
    from = close + 3;
  }
  return { text: kept.map((t) => t.trim()).filter(Boolean).join("\n\n"), videos };
}
