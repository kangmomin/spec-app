import type { Editor } from "@tiptap/react";
import { useCallback, useEffect, useRef } from "react";
import { RawDocView } from "@/features/editor/RawDocView";
import { PropertiesPanel } from "@/features/properties/PropertiesPanel";
import { useEditPermission } from "@/features/server/useServerLink";
import { useCurrentDoc } from "@/features/shell/CurrentDocContext";
import { requestMainFocus } from "@/features/shell/mainFocus";
import { collabExtensions } from "@/lib/collabExtensions";
import { toAppError, type CollabReason, type DocFile, type DocMeta, type SyncState } from "@/lib/ipc";
import { serializeMarkdown, toFileBody } from "@/lib/markdown";
import { registerSaveGuard } from "@/lib/saveGuard";
import "@/features/editor/editor.css";
import { CollabBody, type LeftFocus } from "./CollabBody";
import { announce } from "./notices";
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
  const flush = collab.flush;
  // Why: 문서 바꾸기·창 닫기·프로젝트 전환은 로컬 저장까지만 기다린다. 서버 저장 대기는 기록할 때 Rust가 한다.
  const guardSave = useCallback(
    (editor: Editor) =>
      registerSaveGuard({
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
      }),
    [flush],
  );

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
      notice={!readOnly && sync?.state === "signedOut" ? SIGNED_OUT_TEXT : null}
      presence={collab.presence}
      fromReset={collab.source === "reset"}
      rootRef={bodyRef}
      leftFocus={leftFocus}
      onEditor={guardSave}
      extensions={collabExtensions}
      renderProperties={renderProperties}
    />
  );
}

// Why: 앱은 트리로 관련 문서 ID를 확인하는 PropertiesPanel을 쓴다.
function renderProperties(meta: DocMeta, onChange: (meta: DocMeta) => void) {
  return <PropertiesPanel meta={meta} onChange={onChange} />;
}
