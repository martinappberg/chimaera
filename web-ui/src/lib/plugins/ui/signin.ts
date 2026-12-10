/**
 * The `signin` node's wire: a plugin job's question to the user (its
 * program asks through `SSH_ASKPASS`; daemon side `plugins/asks.rs`). The
 * question arrives in the `job` frame's `question` and from
 * `GET …/jobs/{job}/question`; the answer goes back on `POST` of the same
 * route and nowhere else; this module keeps no copy of it. The
 * plugin chooses the program's options (and ssh's options run commands), so
 * nothing here tells the user the plugin can't see the answer.
 */
import { api, ApiError } from "../../net/api";

export type QuestionKind = "secret" | "confirm" | "notice";

export interface JobQuestion {
  id: string;
  kind: QuestionKind;
  /** Plain text the daemon bounded and stripped; may hold line breaks. */
  text: string;
  /** The program that asks (`ssh`). */
  program: string;
}

/** A question from the wire, or null (none pending, or not one we can draw). */
export function parseJobQuestion(raw: unknown): JobQuestion | null {
  if (typeof raw !== "object" || raw === null) return null;
  const q = raw as Record<string, unknown>;
  if (typeof q.id !== "string" || q.id === "" || typeof q.text !== "string") return null;
  const kind: QuestionKind = q.kind === "confirm" || q.kind === "notice" ? q.kind : "secret";
  return { id: q.id, kind, text: q.text, program: typeof q.program === "string" ? q.program : "" };
}

/** The node's heading: always the program's name and that this plugin runs
 *  it, whatever the plugin's `label` adds beside it. */
export function signinHeading(q: Pick<JobQuestion, "kind" | "program">): string {
  const program = q.program.trim() || "A program";
  const asks =
    q.kind === "confirm" ? "asks you to confirm" : q.kind === "notice" ? "asks for your attention" : "asks you to sign in";
  return `${program}, run by this plugin, ${asks}`;
}

const route = (ws: string, pid: string, job: string): string =>
  `/workspaces/${encodeURIComponent(ws)}/plugins/${encodeURIComponent(pid)}/jobs/${encodeURIComponent(job)}/question`;

async function errorOf(res: Response): Promise<ApiError> {
  let message = `request failed with status ${res.status}`;
  try {
    const b = (await res.json()) as { error?: unknown };
    if (typeof b.error === "string") message = b.error;
  } catch {
    // keep the generic message
  }
  return new ApiError(res.status, message);
}

/** The job's pending question (null: none, or the job is gone). */
export async function fetchJobQuestion(ws: string, pid: string, job: string): Promise<JobQuestion | null> {
  const res = await api(route(ws, pid, job));
  if (res.status === 404) return null;
  if (!res.ok) throw await errorOf(res);
  const b = (await res.json()) as { question?: unknown };
  return parseJobQuestion(b.question);
}

export type JobAnswer = { answer: string } | { yes: boolean } | { cancel: true };

/** Answer question `id` of `job`. */
export async function answerJobQuestion(ws: string, pid: string, job: string, id: string, answer: JobAnswer): Promise<void> {
  const res = await api(route(ws, pid, job), {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ id, ...answer }),
  });
  if (!res.ok) throw await errorOf(res);
}
