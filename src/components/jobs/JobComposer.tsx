/** The line that starts a job: type, paste or drop files, press Enter. */

import { useEffect, useRef, useState } from "react";

import type { Attachment, ProjectId } from "../../ipc/types";
import {
  contextAttachment,
  useAssistantContext,
} from "../../lib/assistantContext";
import { EXAMPLE_REQUESTS } from "../../lib/jobs";
import { setSelectedProject, useSelectionStore } from "../../lib/selection";
import { useAssistantStore } from "../../state/assistantStore";
import { keepDraft, useDraft, useDraftStore } from "../../state/draftStore";
import { useJobStore } from "../../state/jobStore";
import { useProjectStore } from "../../state/projectStore";
import { toastError } from "../../state/toastStore";
import { CloseIcon } from "../icons";
import { useAutoGrow } from "./useAutoGrow";
import styles from "./JobComposer.module.css";

// Both mirror the backend's caps.
const MAX_ATTACHMENTS = 5;
const MAX_INLINE_TEXT_BYTES = 100_000;
const TEXT_NAME =
  /\.(txt|md|log|json|ya?ml|toml|csv|tsx?|jsx?|rs|py|go|java|[ch](pp)?|css|html|xml|sh|conf|ini)$/i;

type Pending = Exclude<Attachment, { kind: "path" }> & { id: string };

function base64(file: File): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve((reader.result as string).split(",")[1]);
    reader.onerror = () => reject(reader.error as Error);
    reader.readAsDataURL(file);
  });
}

/** The attachment for a pasted or dropped file; `null` when an agent cannot read it. */
async function toPending(file: File): Promise<Pending | null> {
  const id = crypto.randomUUID();
  if (file.type.startsWith("image/")) {
    return {
      id,
      kind: "image",
      name: file.name || "pasted-image.png",
      mediaType: file.type,
      data: await base64(file),
    };
  }
  const textual =
    file.type.startsWith("text/") ||
    file.type === "application/json" ||
    TEXT_NAME.test(file.name);
  if (!textual || file.size > MAX_INLINE_TEXT_BYTES) return null;
  return {
    id,
    kind: "text",
    name: file.name || "pasted-text.txt",
    text: await file.text(),
  };
}

const TEXT = "job:text";
const FILES = "job:files";
const NO_FILES: Pending[] = [];

/** Up to date between two renders, when files come in at once. */
const filesNow = () =>
  (useDraftStore.getState()[FILES] as Pending[] | undefined) ?? NO_FILES;

export function JobComposer({
  projectId,
  onCreated,
  autoFocus,
}: {
  projectId?: ProjectId;
  onCreated?: (id: string) => void;
  autoFocus?: boolean;
}) {
  const create = useJobStore((s) => s.create);
  const enabled = useAssistantStore((s) => s.enabled);
  const [text, setText] = useDraft(TEXT, "");
  const [files, setFiles] = useDraft(FILES, NO_FILES);
  const [busy, setBusy] = useState(false);
  const [dragOver, setDragOver] = useState(false);
  const inFlight = useRef(false);
  const ref = useRef<HTMLTextAreaElement>(null);
  useAutoGrow(ref, text);

  const context = useAssistantContext();
  const [dismissed, setDismissed] = useState<string[]>([]);
  // The last project picked is where the job goes; an explicit one wins.
  const picked = [...context]
    .reverse()
    .find((c) => c.key.startsWith("project:"));
  const projects = useProjectStore((s) => s.projects);
  const target = projectId
    ? undefined
    : projects.find((p) => `project:${p.id}` === picked?.key);
  const chips = context.filter(
    (c) =>
      !dismissed.includes(c.key) &&
      !(c.key.startsWith("project:") && (projectId || c === picked)),
  );

  const incoming = useAssistantStore((s) => s.draft);
  const focusRequest = useAssistantStore((s) => s.focusRequest);
  const [focusTick, setFocusTick] = useState(0);
  useEffect(() => {
    // Read fresh, so a repeated effect run cannot append it twice.
    const { draft, setDraft } = useAssistantStore.getState();
    if (draft === null) return;
    setDraft(null);
    // One example takes the place of another; anything typed stays.
    const current = useDraftStore.getState()[TEXT] as string | undefined;
    keepDraft(
      TEXT,
      current && !EXAMPLE_REQUESTS.includes(current)
        ? `${current}\n${draft}`
        : draft,
    );
    setFocusTick((n) => n + 1);
  }, [incoming]);
  useEffect(() => {
    if (focusRequest > 0) setFocusTick((n) => n + 1);
  }, [focusRequest]);
  useEffect(() => {
    const el = ref.current;
    if (focusTick === 0 || !el) return;
    el.focus();
    el.setSelectionRange(el.value.length, el.value.length);
  }, [focusTick]);

  async function add(dropped: File[]) {
    const tooMany: string[] = [];
    for (const file of dropped) {
      // One that cannot be read must not take the rest along.
      const item = await toPending(file).catch(() => null);
      if (!item) {
        toastError(
          "File not added",
          `${file.name || "What you pasted"}: only images and small text files.`,
        );
      } else if (filesNow().length < MAX_ATTACHMENTS) {
        setFiles([...filesNow(), item]);
      } else {
        tooMany.push(item.name);
      }
    }
    if (tooMany.length > 0) {
      toastError(
        tooMany.length === 1 ? "File not added" : "Files not added",
        `${tooMany.join(", ")}: at most ${MAX_ATTACHMENTS} files go with a job.`,
      );
    }
  }

  async function submit() {
    const request = text.trim();
    if (!request || inFlight.current) return;
    inFlight.current = true;
    setBusy(true);
    const sent = files;
    // Files first: past the backend's cap they outrank the ambient context.
    const id = await create(request, projectId ?? target?.id, [
      ...sent.map(({ id: _, ...attachment }) => attachment),
      ...chips.map(contextAttachment),
    ]);
    inFlight.current = false;
    setBusy(false);
    if (id === null) return;
    setText(undefined);
    // An attached project is for one job.
    const stillAttached = useSelectionStore
      .getState()
      .items.some((i) => i.kind === "project" && i.id === target?.id);
    if (stillAttached) setSelectedProject(null);
    // Files added while it was being created stay for the next job.
    setFiles(filesNow().filter((f) => !sent.includes(f)));
    onCreated?.(id);
  }

  return (
    <form
      className={styles.composer}
      // Typing here must not drop the text selected elsewhere.
      data-assistant-pane="true"
      data-dragover={dragOver || undefined}
      onSubmit={(e) => {
        e.preventDefault();
        void submit();
      }}
      // The webview's own drag-drop is off, so these are the HTML5 events.
      onDragOver={(e) => {
        e.preventDefault();
        setDragOver(true);
      }}
      onDragLeave={(e) => {
        if (!e.currentTarget.contains(e.relatedTarget as Node | null))
          setDragOver(false);
      }}
      onDrop={(e) => {
        e.preventDefault();
        setDragOver(false);
        void add(Array.from(e.dataTransfer.files));
      }}
    >
      {(target || chips.length > 0) && (
        <ul className={styles.files} aria-label="Context">
          {target && (
            <li>
              <span>In {target.name}</span>
              <button
                type="button"
                className="ghost"
                aria-label={`Detach ${target.name}`}
                onClick={() => setSelectedProject(null)}
              >
                <CloseIcon />
              </button>
            </li>
          )}
          {chips.map((c) => (
            <li key={c.key}>
              <span title={c.text}>{c.label}</span>
              <button
                type="button"
                className="ghost"
                aria-label={`Remove ${c.label} from context`}
                onClick={() => {
                  // Detached for good, so + can attach it anew.
                  if (c.key.startsWith("project:")) setSelectedProject(null);
                  else setDismissed((d) => [...d, c.key]);
                }}
              >
                <CloseIcon />
              </button>
            </li>
          ))}
        </ul>
      )}
      {files.length > 0 && (
        <ul className={styles.files} aria-label="Attachments">
          {files.map((f) => (
            <li key={f.id}>
              <span>{f.name}</span>
              <button
                type="button"
                className="ghost"
                aria-label={`Remove ${f.name}`}
                onClick={() => setFiles(filesNow().filter((c) => c !== f))}
              >
                <CloseIcon />
              </button>
            </li>
          ))}
        </ul>
      )}
      <div className={styles.row}>
        <textarea
          ref={ref}
          rows={1}
          value={text}
          readOnly={busy}
          autoFocus={autoFocus}
          aria-label="Give a job"
          placeholder="What needs doing?"
          onChange={(e) => setText(e.target.value)}
          onPaste={(e) => {
            const pasted = Array.from(e.clipboardData.files);
            if (pasted.length === 0) return;
            e.preventDefault();
            void add(pasted);
          }}
          onKeyDown={(e) => {
            if (e.key !== "Enter" || e.shiftKey || e.nativeEvent.isComposing)
              return;
            e.preventDefault();
            void submit();
          }}
        />
        <button
          type="submit"
          className="primary"
          disabled={busy || !text.trim()}
        >
          Start
        </button>
      </div>
      {!enabled && (
        <p className={styles.off}>
          The assistant is off: nothing comes in or goes out by itself. A job
          you type still runs.
        </p>
      )}
    </form>
  );
}
