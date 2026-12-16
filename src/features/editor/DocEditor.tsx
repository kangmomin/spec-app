import { useQuery, useQueryClient, type UseQueryResult } from "@tanstack/react-query";
import { EditorContent, useEditor, type Editor } from "@tiptap/react";
import { useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from "react";
import { Button } from "@/components/ui/button";
import { CollabEditor } from "@/features/collab/CollabEditor";
import { useSyncStatus } from "@/features/collab/useSync";
import { PropertiesPanel } from "@/features/properties/PropertiesPanel";
import { useEditPermission, useServerLink } from "@/features/server/useServerLink";
import { useDocRename } from "@/features/shell/CurrentDocContext";
import { useOpenDocChanged } from "@/features/shell/useDocsChanged";
import { getProject, toAppError, type AppError, type DocFile, type DocMeta } from "@/lib/ipc";
import { editorExtensions, hasUnsupportedMarkdown, parseMarkdown, serializeMarkdown, toFileBody } from "@/lib/markdown";
import { queryKeys } from "@/lib/queryKeys";
import { EditorToolbar } from "./EditorToolbar";
import { EDITOR_PROPS, readOnlyProps } from "./editorProps";
import { RawDocView } from "./RawDocView";
import { SaveConflictDialog } from "./SaveConflictDialog";
import { useAutosave, type AutosaveView, type DocContent } from "./useAutosave";
import { useDoc } from "./useDoc";
import "./editor.css";

export type DocEditorProps = {
  /** Why: 편집기는 처음 그릴 때만 초기화한다. 부모가 key를 projectPath + path(연결된 프로젝트는 + docId)로 주어 문서마다 새로 그린다 */
  path: string;
  /** 연결된 프로젝트에서 문서를 찾는 1차 키. 모르면 파일의 front matter id를 쓴다 */
  docId?: string | null;
};

function causeText(error: AppError): string {
  if (error.code === "NOT_FOUND") return "문서가 삭제되었습니다";
  if (error.code === "CONFLICT") return "다른 프로그램이 이 문서를 바꾸었습니다";
  return error.message;
}

function bodyOf(editor: Editor): string {
  return toFileBody(serializeMarkdown(editor.getJSON()));
}

export function DocEditor({ path, docId = null }: DocEditorProps) {
  const project = useQuery({ queryKey: queryKeys.project, queryFn: getProject });
  const sync = useSyncStatus();
  const link = useServerLink();
  const doc = useDoc(path);

  if (sync.isPending) {
    return (
      <p role="status" className="px-6 py-4 text-sm text-muted-foreground">
        문서를 읽는 중입니다
      </p>
    );
  }
  if (sync.isSuccess && sync.data !== null) {
    return <LinkedDoc path={path} docId={docId} doc={doc} />;
  }
  // Why: 연결된 프로젝트인데 sync 상태를 읽지 못했다. 로컬 저장은 Rust가 거부하므로 오류와 다시 읽기를 함께 보인다.
  const syncFailed =
    sync.isError && link.isSuccess && link.data !== null ? (
      <SyncReadFailed error={toAppError(sync.error)} onRetry={() => void sync.refetch()} />
    ) : null;
  if (doc.isError) {
    return (
      <p role="alert" className="px-6 py-4 text-sm text-destructive">
        문서를 읽지 못했습니다. {causeText(toAppError(doc.error))}
      </p>
    );
  }
  if (doc.isPending || project.isPending) {
    return (
      <p role="status" className="px-6 py-4 text-sm text-muted-foreground">
        문서를 읽는 중입니다
      </p>
    );
  }
  return (
    <>
      {syncFailed}
      <DocView path={path} file={doc.data} />
    </>
  );
}

type LinkedDocProps = { path: string; docId: string | null; doc: UseQueryResult<DocFile> };

// Why: 연결된 프로젝트의 본문 출처는 Y다. 로컬 파일은 docId를 모를 때와 읽기 전용 원문을 보일 때만 쓴다.
function LinkedDoc({ path, docId, doc }: LinkedDocProps) {
  // Why: 한 번 정한 docId는 바꾸지 않는다. 이름 변경 뒤 새 경로를 다시 읽는 동안 편집기가 내려가지 않게 한다.
  const [resolved, setResolved] = useState<{ docId: string | null } | null>(docId ? { docId } : null);
  if (resolved === null && !doc.isPending) setResolved({ docId: doc.data?.meta?.id ?? null });

  if (resolved === null) {
    return (
      <p role="status" className="px-6 py-4 text-sm text-muted-foreground">
        문서를 읽는 중입니다
      </p>
    );
  }
  return <CollabEditor path={path} docId={resolved.docId} file={doc.data ?? null} fileLoading={doc.isPending} />;
}

function SyncReadFailed({ error, onRetry }: { error: AppError; onRetry: () => void }) {
  return (
    <div className="flex flex-wrap items-center gap-3 px-6 pt-4">
      <p role="alert" className="text-sm text-destructive">
        sync 상태를 읽지 못했습니다. {error.message}
      </p>
      <Button type="button" variant="outline" size="sm" onClick={onRetry}>
        다시 읽기
      </Button>
    </div>
  );
}

function DocView({ path, file }: { path: string; file: DocFile }) {
  // Why: 앱이 저장한 본문으로 다시 판정하면 입력 중에 편집기가 사라질 수 있다. 판정은 파일에서 읽은 본문으로만 한다.
  const [unsupported, setUnsupported] = useState(() => hasUnsupportedMarkdown(file.body));

  if (file.meta === null || file.metaError !== null) {
    return (
      <RawDocView path={path} file={file} notice="속성을 읽을 수 없는 파일입니다. 읽기 전용입니다" cause={file.metaError} />
    );
  }
  if (unsupported) {
    return <RawDocView path={path} file={file} notice="이 앱이 표시할 수 없는 내용이 있습니다. 읽기 전용입니다" />;
  }
  return <EditorBody path={path} file={file} meta={file.meta} onUnsupported={() => setUnsupported(true)} />;
}

type EditorBodyProps = { path: string; file: DocFile; meta: DocMeta; onUnsupported: () => void };

function EditorBody({ path, file, meta: openedMeta, onUnsupported }: EditorBodyProps) {
  const queryClient = useQueryClient();
  const { renaming } = useDocRename();
  // Why: 서버 권한이 편집이 아니면 읽기 전용이다. 남은 입력은 자동 저장이 로컬 파일에 그대로 쓴다.
  const { writable, reason: readOnlyReason } = useEditPermission(path);
  const editable = !renaming && writable;
  const readOnlyId = useId();
  const renamingId = useId();
  // Why: 이름 변경 중에도 본문은 읽기 전용이다. aria-readonly는 실제 편집 가능 여부(editable)를 따른다.
  const reasonId = writable ? renamingId : readOnlyId;
  const editorProps = useMemo(() => (editable ? EDITOR_PROPS : readOnlyProps(reasonId)), [editable, reasonId]);
  const controlsRef = useRef<HTMLDivElement>(null);
  const [shownWritable, setShownWritable] = useState(writable);
  const [permissionNotice, setPermissionNotice] = useState("");

  // Why: 편집 중에 권한을 잃으면 알린다. 처음 열 때(권한 확인 전 → 결과)는 바뀐 것이 아니므로 알리지 않는다.
  if (writable !== shownWritable) {
    setShownWritable(writable);
    setPermissionNotice(writable ? "" : "편집 권한이 없어져 읽기 전용이 되었습니다");
  }
  // Why: 문서마다 1번만 초기화한다. 저장 뒤 캐시가 바뀌어도 편집기 내용을 다시 넣지 않는다.
  const [content] = useState(() => parseMarkdown(file.body));
  const [meta, setMeta] = useState(openedMeta);
  const [panelVersion, setPanelVersion] = useState(0);

  const editor = useEditor({
    extensions: editorExtensions,
    content,
    editable,
    editorProps,
    onUpdate: ({ editor: changed }) => {
      latest.current = { meta: latest.current.meta, body: bodyOf(changed) };
      autosave.edit(latest.current);
    },
  });

  const [opened] = useState(() => ({ meta: openedMeta, body: bodyOf(editor), hash: file.hash }));
  const latest = useRef<DocContent>(opened);
  const autosave = useAutosave({ path, opened });

  useEffect(() => {
    // Why: 이름 변경 중의 입력은 옮기기 전 경로에 저장된다. 읽기 전용 전환은 변경이 아니므로 update를 보내지 않는다.
    editor.setEditable(editable, false);
  }, [editor, editable]);

  // Why: 속성·도구가 비활성이 되면 그 안의 포커스를 잃는다. 브라우저가 포커스를 치우기 전에 본문으로 옮긴다.
  useLayoutEffect(() => {
    if (editable || editor.isDestroyed) return;
    if (controlsRef.current?.contains(document.activeElement)) editor.view.dom.focus();
  }, [editor, editable]);

  function changeMeta(next: DocMeta) {
    setMeta(next);
    latest.current = { meta: next, body: latest.current.body };
    autosave.edit(latest.current);
  }

  function applyFile(next: DocFile): DocContent | null {
    queryClient.setQueryData(queryKeys.doc(path), next);
    // Why: 속성을 읽을 수 없게 바뀐 파일은 DocEditor가 읽기 전용 화면으로 바꾼다.
    if (next.meta === null || next.metaError !== null) return null;
    if (hasUnsupportedMarkdown(next.body)) {
      onUnsupported();
      return null;
    }
    editor.commands.setContent(parseMarkdown(next.body), { emitUpdate: false });
    const reloaded = { meta: next.meta, body: bodyOf(editor) };
    latest.current = reloaded;
    setMeta(next.meta);
    setPanelVersion((v) => v + 1);
    return reloaded;
  }

  function takeFile() {
    void autosave.takeFile(applyFile);
  }

  useOpenDocChanged(path, () => {
    // Why: 한글 조합 중에 내용을 바꾸면 조합 중인 글자를 잃는다. 내려간 편집기에는 쓰지 않는다.
    void autosave.reloadFromFile(() => !editor.isDestroyed && !editor.view.composing, applyFile);
  });

  return (
    <div className="flex flex-col">
      <SaveStatus
        view={autosave.view}
        renaming={renaming}
        renamingId={renamingId}
        onChooseConflict={autosave.reopenConflict}
      />
      <p role="status" className="sr-only">
        {permissionNotice}
      </p>
      {!writable && (
        <p id={readOnlyId} className="px-6 text-sm text-muted-foreground">
          {readOnlyReason}
        </p>
      )}
      <div ref={controlsRef}>
        <fieldset
          disabled={!editable}
          aria-describedby={editable ? undefined : reasonId}
          className="m-0 min-w-0 border-0 p-0"
        >
          <PropertiesPanel key={panelVersion} meta={meta} onChange={changeMeta} />
        </fieldset>
        <EditorToolbar editor={editor} disabled={!editable} describedBy={editable ? undefined : reasonId} />
      </div>
      <EditorContent editor={editor} className="doc-editor" />
      <SaveConflictDialog
        open={autosave.view.conflictOpen}
        busy={autosave.view.resolving}
        onKeepApp={() => void autosave.keepApp(latest.current)}
        onUseFile={takeFile}
        onDefer={autosave.deferConflict}
        // Why: `선택하기`로 연 다음 고르면 그 버튼이 사라진다. 고른 뒤에는 이어서 입력할 본문으로 간다.
        finalFocus={() => (autosave.view.conflictPending ? true : editor.view.dom)}
      />
    </div>
  );
}

type SaveStatusProps = { view: AutosaveView; renaming: boolean; renamingId: string; onChooseConflict: () => void };

function SaveStatus({ view, renaming, renamingId, onChooseConflict }: SaveStatusProps) {
  const failure = view.saving ? null : view.error;
  const saved = view.saved && !view.dirty && !view.saving && !failure;

  return (
    <div className="flex min-h-8 flex-wrap items-center justify-end gap-x-3 px-6 pt-2 text-sm">
      {renaming && (
        <span id={renamingId} className="text-muted-foreground">
          이름을 바꾸는 중입니다. 끝날 때까지 읽기 전용입니다
        </span>
      )}
      {view.saving && <span className="text-muted-foreground">저장 중</span>}
      <span aria-live="polite" className="text-muted-foreground">
        {saved ? "저장됨" : ""}
      </span>
      {failure && (
        <p role="alert" className="text-destructive">
          저장하지 못했습니다. {causeText(failure)}
        </p>
      )}
      {/* Why: 대화 상자가 열린 동안에도 그린다. 보류해서 닫히면 포커스가 같은 버튼으로 돌아온다. */}
      {view.conflictPending && (
        <Button type="button" variant="outline" size="sm" onClick={onChooseConflict}>
          선택하기
        </Button>
      )}
    </div>
  );
}
