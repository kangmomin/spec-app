import { EditorContent, useEditor } from "@tiptap/react";
import { useEffect, useId, useLayoutEffect, useMemo, useRef, useState, type RefObject } from "react";
import type * as Y from "yjs";
import { EditorToolbar } from "@/features/editor/EditorToolbar";
import { EDITOR_PROPS, readOnlyProps } from "@/features/editor/editorProps";
import { RawDocView } from "@/features/editor/RawDocView";
import { PropertiesPanel } from "@/features/properties/PropertiesPanel";
import { useEditPermission } from "@/features/server/useServerLink";
import { useCurrentDoc } from "@/features/shell/CurrentDocContext";
import { requestMainFocus } from "@/features/shell/mainFocus";
import { collabExtensions } from "@/lib/editorExtensions";
import { DOC_STATUSES, toAppError, type CollabReason, type DocFile, type DocMeta, type DocStatus, type SyncState } from "@/lib/ipc";
import { serializeMarkdown, toFileBody } from "@/lib/markdown";
import { registerSaveGuard } from "@/lib/saveGuard";
import "@/features/editor/editor.css";
import { announce } from "./notices";
import { Presence } from "./Presence";
import { setOpenDocPresence } from "./presenceStore";
import { useCollabDoc, type GoneReason } from "./useCollabDoc";
import { useLinkedSync } from "./useSync";

export type CollabEditorProps = {
  path: string;
  docId: string | null;
  /** 로컬 파일. 편집기로 열 수 없는 문서의 원문을 보일 때 쓴다 */
  file?: DocFile | null;
  /** 로컬 파일을 아직 읽는 중이다 */
  fileLoading?: boolean;
};

const UNSUPPORTED_TEXT = "이 문서에는 편집기가 지원하지 않는 내용이 있어 읽기 전용입니다";

const RAW_NOTICES: Partial<Record<CollabReason, string>> = {
  unsupported: UNSUPPORTED_TEXT,
  notInManifest: "서버에 없는 파일입니다. 읽기 전용입니다",
  metaError: "속성을 읽을 수 없는 파일입니다. 읽기 전용입니다",
};

const VIEWER_TEXT = "읽기 전용입니다. 이 문서를 바꿀 권한이 없습니다";
const TOO_LARGE_TEXT = "문서가 너무 커서 더 편집할 수 없습니다. 기록한 뒤 다시 여십시오";
const ACCESS_LOST_TEXT = "편집 권한이 없어져 읽기 전용이 되었습니다";
const SIGNED_OUT_TEXT = "서버에 로그인하면 함께 편집할 수 있습니다";
const REVOKED_TEXT = "이 프로젝트의 권한이 없습니다";
const LOADING_TEXT = "문서를 읽는 중입니다";

const GONE_TEXT: Record<GoneReason, string> = {
  deleted: "이 문서가 삭제되었습니다",
  hidden: "이 문서를 볼 권한이 없어졌습니다",
  unsupported: UNSUPPORTED_TEXT,
};

function reasonText(reason: CollabReason | null, state: SyncState | null): string {
  switch (reason) {
    case "noLocalState":
      if (state === "signedOut") return SIGNED_OUT_TEXT;
      if (state === "revoked") return REVOKED_TEXT;
      return "sync를 켜면 편집할 수 있습니다";
    case "connecting":
      return state === "offline" || state === "disabled"
        ? "서버에 연결되면 이 문서를 편집할 수 있습니다"
        : "서버에 연결하는 중입니다. 잠시 뒤 편집할 수 있습니다";
    case "tooLarge":
      return TOO_LARGE_TEXT;
    default:
      return (reason && RAW_NOTICES[reason]) ?? VIEWER_TEXT;
  }
}

/** 연결된 프로젝트의 문서 편집기 */
export function CollabEditor({ path, docId, file = null, fileLoading = false }: CollabEditorProps) {
  const { writable, reason: permissionReason } = useEditPermission(path);
  const collab = useCollabDoc(path, docId, writable);
  const sync = useLinkedSync();
  const { closeDoc } = useCurrentDoc();
  const open = collab.status === "open" && collab.doc !== null;
  const raw = collab.gone === "unsupported" ? UNSUPPORTED_TEXT : collab.reason ? RAW_NOTICES[collab.reason] : undefined;
  const readOnly = !writable || !collab.editable;
  const shownReadOnly = useRef<boolean | null>(null);
  const bodyRef = useRef<HTMLDivElement>(null);
  const leftFocus = useRef<LeftFocus>({ inside: false, idle: false });

  // Why: 편집 중에 권한을 잃은 순간만 알린다. 처음 열 때(확인 전 → 결과)와 문서가 사라진 경우는 따로다.
  useEffect(() => {
    if (!open || raw) return;
    const was = shownReadOnly.current;
    shownReadOnly.current = readOnly;
    if (was === false && readOnly && collab.gone === null) {
      announce(collab.reason === "tooLarge" ? TOO_LARGE_TEXT : ACCESS_LOST_TEXT);
    }
  }, [open, raw, readOnly, collab.gone, collab.reason]);

  useEffect(() => {
    if (!collab.gone) return;
    announce(GONE_TEXT[collab.gone]);
    // Why: 지워졌거나 볼 수 없게 된 문서는 편집기를 닫는다. 포커스가 편집기·트리에 있었으면 사라지므로 주 영역으로 옮긴다.
    if (collab.gone !== "unsupported") {
      const active = document.activeElement;
      const idle = active === null || active === document.body;
      if (idle || bodyRef.current?.contains(active) || active?.closest('[role="tree"]')) requestMainFocus();
      closeDoc();
    }
  }, [collab.gone, closeDoc]);

  useEffect(() => setOpenDocPresence(collab.presence), [collab.presence]);
  useEffect(() => () => setOpenDocPresence([]), []);

  if (collab.status === "error") {
    return (
      <p role="alert" className="px-6 py-4 text-sm text-destructive">
        문서를 읽지 못했습니다. {collab.error?.message}
      </p>
    );
  }
  if (!open || !collab.doc) {
    return (
      <p role="status" className="px-6 py-4 text-sm text-muted-foreground">
        {LOADING_TEXT}
      </p>
    );
  }
  if (raw) {
    if (!file && fileLoading) {
      return (
        <p role="status" className="px-6 py-4 text-sm text-muted-foreground">
          {LOADING_TEXT}
        </p>
      );
    }
    if (!file) {
      return (
        <p role="alert" className="px-6 py-4 text-sm text-destructive">
          {raw} 내 PC의 파일을 읽지 못했습니다.
        </p>
      );
    }
    return <RawDocView path={path} file={file} notice={raw} cause={collab.reason === "metaError" ? file.metaError : null} />;
  }

  let text = permissionReason;
  if (collab.gone) text = GONE_TEXT[collab.gone];
  else if (!collab.editable) text = reasonText(collab.reason, sync?.state ?? null);
  return (
    <CollabBody
      // Why: reset·ready는 새 Y.Doc이다. Collaboration 확장은 처음 받은 문서에 묶이므로 편집기를 새로 만든다.
      key={collab.doc.guid}
      doc={collab.doc}
      docId={collab.docId ?? docId ?? ""}
      title={collab.title ?? ""}
      readOnly={readOnly}
      reason={readOnly ? text : null}
      signedOut={!readOnly && sync?.state === "signedOut"}
      presence={collab.presence}
      fromReset={collab.source === "reset"}
      rootRef={bodyRef}
      leftFocus={leftFocus}
      flush={collab.flush}
    />
  );
}

type CollabBodyProps = {
  doc: Y.Doc;
  docId: string;
  title: string;
  readOnly: boolean;
  reason: string | null;
  signedOut: boolean;
  presence: { id: string; name: string }[];
  fromReset: boolean;
  rootRef: RefObject<HTMLDivElement | null>;
  /** 이 편집기가 내려가는 순간의 포커스 위치. 다음 편집기가 읽는다 */
  leftFocus: RefObject<LeftFocus>;
  flush: () => Promise<void>;
};

type LeftFocus = { inside: boolean; idle: boolean };

function CollabBody({
  doc,
  docId,
  title,
  readOnly,
  reason,
  signedOut,
  presence,
  fromReset,
  rootRef,
  leftFocus,
  flush,
}: CollabBodyProps) {
  const reasonId = useId();
  const editable = !readOnly;
  const editorProps = useMemo(() => (editable ? EDITOR_PROPS : readOnlyProps(reasonId)), [editable, reasonId]);
  const [extensions] = useState(() => collabExtensions(doc));
  const controlsRef = useRef<HTMLDivElement>(null);
  const [meta, setMeta] = useState(() => readMeta(doc, docId, title));

  const editor = useEditor({ extensions, editable, editorProps });

  useEffect(() => {
    // Why: 읽기 전용 전환은 변경이 아니므로 update를 보내지 않는다.
    editor.setEditable(editable, false);
  }, [editor, editable]);

  // Why: 속성·도구가 비활성이 되면 그 안의 포커스를 잃는다. 브라우저가 포커스를 치우기 전에 본문으로 옮긴다.
  useLayoutEffect(() => {
    if (editable || editor.isDestroyed) return;
    if (controlsRef.current?.contains(document.activeElement)) editor.view.dom.focus();
  }, [editor, editable]);

  const fromResetRef = useRef(fromReset);
  // Why: 옛 편집기 안에 있던 포커스만 되돌린다. reset은 아무 곳에도 포커스가 없을 때도 본문에 준다. 다른 곳의 포커스는 빼앗지 않는다.
  useEffect(() => {
    const left = leftFocus.current;
    leftFocus.current = { inside: false, idle: false };
    if ((left.inside || (fromResetRef.current && left.idle)) && !editor.isDestroyed) editor.view.dom.focus();
  }, [editor, leftFocus]);

  // Why: reset·ready로 편집기를 새로 그리면 옛 DOM과 함께 포커스가 사라진다. DOM을 떼기 전에 포커스 위치를 남긴다.
  useLayoutEffect(() => {
    const root = rootRef.current;
    return () => {
      const active = document.activeElement;
      leftFocus.current = { inside: root?.contains(active) ?? false, idle: active === null || active === document.body };
    };
  }, [rootRef, leftFocus]);

  useEffect(() => {
    // Why: 문서 바꾸기·창 닫기·프로젝트 전환은 로컬 저장까지만 기다린다. 서버 저장 대기는 기록할 때 Rust가 한다.
    return registerSaveGuard({
      flush: async () => {
        try {
          await flush();
          return { ok: true };
        } catch (e) {
          return { ok: false, error: toAppError(e) };
        }
      },
      cancel: () => {},
      pause: async () => {},
      resume: () => {},
      getPendingBody: () => (editor.isDestroyed ? null : toFileBody(serializeMarkdown(editor.getJSON()))),
    });
  }, [editor, flush]);

  // Why: 남의 속성 변경은 패널을 새로 그리지 않고 값만 바꾼다. 입력 중인 칸의 포커스와 글자를 지킨다.
  useEffect(() => {
    const map = doc.getMap("meta");
    const reread = () => setMeta(readMeta(doc, docId, title));
    reread();
    map.observe(reread);
    return () => map.unobserve(reread);
  }, [doc, docId, title]);

  function changeMeta(next: DocMeta) {
    const map = doc.getMap("meta");
    // Why: 바뀐 키만 쓴다. 다른 사람이 동시에 바꾼 다른 키를 덮지 않는다.
    doc.transact(() => {
      for (const key of META_KEYS) {
        if (!sameValue(next[key], meta[key])) map.set(key, next[key]);
      }
    });
  }

  return (
    <div ref={rootRef} className="flex flex-col">
      <Presence users={presence} />
      {signedOut && <p className="px-6 pt-2 text-sm text-muted-foreground">{SIGNED_OUT_TEXT}</p>}
      {reason && (
        <p id={reasonId} className="px-6 pt-2 text-sm text-muted-foreground">
          {reason}
        </p>
      )}
      <div ref={controlsRef}>
        <fieldset disabled={!editable} aria-describedby={editable ? undefined : reasonId} className="m-0 min-w-0 border-0 p-0">
          <PropertiesPanel meta={meta} onChange={changeMeta} />
        </fieldset>
        <EditorToolbar editor={editor} disabled={!editable} describedBy={editable ? undefined : reasonId} />
      </div>
      <EditorContent editor={editor} className="doc-editor" />
    </div>
  );
}

const META_KEYS = ["status", "version", "features", "related", "qa"] as const;

function sameValue(a: unknown, b: unknown): boolean {
  if (Array.isArray(a) && Array.isArray(b)) return a.length === b.length && a.every((item, i) => item === b[i]);
  return a === b;
}

function stringList(value: unknown): string[] {
  return Array.isArray(value) ? value.filter((item): item is string => typeof item === "string") : [];
}

function readMeta(doc: Y.Doc, docId: string, title: string): DocMeta {
  const map = doc.getMap("meta");
  const status = map.get("status");
  const version = map.get("version");
  return {
    id: docId,
    title,
    status: DOC_STATUSES.includes(status as DocStatus) ? (status as DocStatus) : "draft",
    version: typeof version === "string" ? version : "",
    features: stringList(map.get("features")),
    related: stringList(map.get("related")),
    qa: stringList(map.get("qa")),
  };
}
