/**
 * Uploads: OS-desktop drops and terminal image pastes send a file to the
 * daemon that OWNS the session (for remote windows the requests ride the
 * ssh tunnel, so the file lands on the remote host), then the returned
 * absolute path is inserted into that session's input. A drop onto a
 * file-manager folder lands the file in that folder instead.
 *
 * The bytes move through `chunkedUpload.ts` (one piece at a time, resumed
 * after a dropped link, verified before the daemon publishes the file); this
 * module owns what the workbench sees of it.
 *
 * The path INSERTION is registered by App (same one-handler pattern as
 * reference.ts): only App knows session kinds, cwds, and the chat-composer
 * vs PTY routing. A small store tracks in-flight jobs so the workbench can
 * show quiet progress/error chrome.
 */

import { writable } from "svelte/store";
import type { ImageAttachment } from "../chat/images";
import type { UploadDestination, UploadResult } from "./chunkedUpload";

export type { UploadResult } from "./chunkedUpload";

type Transport = typeof import("./chunkedUpload");
let transport: Promise<Transport> | null = null;

/** The transport rides its own chunk, off the always-loaded entry. App calls
 *  this once the window is idle, so an upload started later (even while the
 *  link is down: a chunk can't load then) finds it already here. A failed
 *  load is forgotten, so the next upload asks again. */
export function loadUploadTransport(): Promise<Transport> {
  transport ??= import("./chunkedUpload").catch((err: unknown) => {
    transport = null;
    console.error("Upload transport failed to load", err);
    throw new Error("upload couldn't start — reload the window and try again");
  });
  return transport;
}

export interface UploadJob {
  id: number;
  name: string;
  /** Non-null once the job failed; the chip lingers briefly to say why. */
  error: string | null;
  /** 0…1 while bytes are moving; null for non-upload file operations. */
  progress: number | null;
  /** Present only while an operation can be cancelled safely. */
  cancel: (() => void) | null;
  /** A notice about an operation that succeeded but not wholly: `error`
   *  holds its text, which wraps instead of being cut off. */
  notice?: boolean;
}

/** In-flight (and briefly, failed) uploads, for the status chrome. */
export const uploadJobs = writable<UploadJob[]>([]);

let jobSeq = 0;
/** How long a failed job's chip stays visible. */
const ERROR_LINGER_MS = 5000;

function finishJob(id: number, error: string | null): void {
  if (error === null) {
    uploadJobs.update((jobs) => jobs.filter((j) => j.id !== id));
    return;
  }
  uploadJobs.update((jobs) =>
    jobs.map((j) => (j.id === id ? { ...j, error, cancel: null } : j)),
  );
  setTimeout(() => {
    uploadJobs.update((jobs) => jobs.filter((j) => j.id !== id));
  }, ERROR_LINGER_MS);
}

function updateJob(id: number, patch: Partial<UploadJob>): void {
  uploadJobs.update((jobs) => jobs.map((job) => (job.id === id ? { ...job, ...patch } : job)));
}

/** Surface an upload-adjacent failure (e.g. a folder drop) in the same
 *  chrome as a failed upload. */
export function reportUploadError(message: string): void {
  const id = ++jobSeq;
  uploadJobs.update((jobs) => [
    ...jobs,
    { id, name: message, error: message, progress: null, cancel: null },
  ]);
  setTimeout(() => {
    uploadJobs.update((jobs) => jobs.filter((j) => j.id !== id));
  }, ERROR_LINGER_MS);
}

/** How long a file operation's notice (a copy that left links out) stays. */
const NOTICE_LINGER_MS = 12000;

/** Say something about a file operation that succeeded but not wholly (a
 *  copy that had to leave links out) in the same chrome, for longer than an
 *  error so a list of names can be read. */
export function reportFileNotice(message: string): void {
  const id = ++jobSeq;
  uploadJobs.update((jobs) => [
    ...jobs,
    { id, name: message, error: message, progress: null, cancel: null, notice: true },
  ]);
  setTimeout(() => {
    uploadJobs.update((jobs) => jobs.filter((j) => j.id !== id));
  }, NOTICE_LINGER_MS);
}

export interface UploadProgress {
  /** 0…1 of the file the host has confirmed. */
  onProgress?: (progress: number) => void;
  onCancelReady?: (cancel: () => void) => void;
  /** true while the upload waits for the connection to come back. */
  onWaiting?: (waiting: boolean) => void;
}

/** Send `blob` through the chunked transport, wiring the caller's cancel. */
async function send(
  destination: UploadDestination,
  blob: Blob,
  name: string,
  progress: UploadProgress,
): Promise<UploadResult> {
  const controller = new AbortController();
  progress.onCancelReady?.(() => controller.abort());
  // A cancel while the transport loads lands as an aborted signal, which
  // uploadChunked answers with UploadCancelled before sending a byte.
  const { uploadChunked } = await loadUploadTransport();
  return uploadChunked(destination, blob, name, {
    onProgress: progress.onProgress,
    onWaiting: progress.onWaiting,
    signal: controller.signal,
  });
}

/** Upload the blob to the session's landing pad on its host. */
export async function uploadToSession(
  sessionId: string,
  blob: Blob,
  name: string,
  progress: UploadProgress = {},
): Promise<UploadResult> {
  return send({ session: sessionId }, blob, name, progress);
}

/** Upload the blob into `dir` on the host (an OS-desktop drop onto a Finder
 *  pane or the FILES tree); returns the daemon-absolute path it landed at. */
export async function uploadToDir(
  dir: string,
  blob: Blob,
  name: string,
  progress: UploadProgress = {},
): Promise<UploadResult> {
  return send({ dir }, blob, name, progress);
}

/** What leads a job's chip while its upload waits for the link. In front of
 *  the label, because the chip cuts a long line at its end. */
const WAITING_PREFIX = "Waiting for the connection · ";

/** The chip-side half of an upload's callbacks: progress, cancel, and the
 *  label's waiting note. */
function jobReporter(id: number, label: string, onCancel: () => void): UploadProgress {
  return {
    onProgress: (progress) => updateJob(id, { progress }),
    onCancelReady: (cancel) =>
      updateJob(id, {
        cancel: () => {
          onCancel();
          cancel();
        },
      }),
    onWaiting: (waiting) => updateJob(id, { name: waiting ? `${WAITING_PREFIX}${label}` : label }),
  };
}

/**
 * Run a file operation (copy/move/folder-upload) behind a transient chip in
 * the same chrome as uploads: `label` shows while it runs, clears on success,
 * lingers with the error on failure. Returns the result, or null on failure
 * (the chip already surfaced why). Never throws.
 */
export async function trackFileOp<T>(
  label: string,
  run: (progress: UploadProgress) => Promise<T>,
): Promise<T | null> {
  const id = ++jobSeq;
  let cancelled = false;
  uploadJobs.update((jobs) => [
    ...jobs,
    { id, name: label, error: null, progress: null, cancel: null },
  ]);
  const reporter = jobReporter(id, label, () => {
    cancelled = true;
  });
  try {
    const result = await run(reporter);
    finishJob(id, null);
    return result;
  } catch (e) {
    if (cancelled) {
      finishJob(id, null);
      return null;
    }
    finishJob(id, e instanceof Error ? e.message : "operation failed");
    return null;
  }
}

type PathInserter = (sessionId: string, absPath: string, image?: ImageAttachment) => void;
let pathInserter: PathInserter | null = null;

/** App-level wiring: the one function that composes + types an uploaded
 *  path into a session's input (agent @mention / shell-escaped path). */
export function setUploadPathInserter(fn: PathInserter | null): void {
  pathInserter = fn;
}

/**
 * Upload `blob` for `sessionId` under `name`, tracking a job chip, then hand
 * the resulting path — and `image`, the picture's pixels for a chat composer
 * — to the registered inserter in one delivery. Errors surface on the chip;
 * nothing is ever typed for a failed upload.
 */
export async function uploadAndInsert(
  sessionId: string,
  blob: Blob,
  name: string,
  image?: ImageAttachment,
): Promise<void> {
  const id = ++jobSeq;
  let cancelled = false;
  const label = `Uploading ${name}…`;
  uploadJobs.update((jobs) => [...jobs, { id, name: label, error: null, progress: 0, cancel: null }]);
  try {
    const result = await uploadToSession(
      sessionId,
      blob,
      name,
      jobReporter(id, label, () => {
        cancelled = true;
      }),
    );
    finishJob(id, null);
    pathInserter?.(sessionId, result.path, image);
  } catch (e) {
    if (cancelled) {
      finishJob(id, null);
      return;
    }
    finishJob(id, e instanceof Error ? e.message : "upload failed");
  }
}

/** Filename for a pasted clipboard image, from its mime type. */
export function pastedImageName(mediaType: string): string {
  const ext = mediaType === "image/jpeg" ? "jpg" : (mediaType.split("/")[1] ?? "png");
  const stamp = new Date()
    .toISOString()
    .replace(/[-:]/g, "")
    .replace(/\..+$/, "")
    .replace("T", "-");
  return `pasted-${stamp}.${ext}`;
}
