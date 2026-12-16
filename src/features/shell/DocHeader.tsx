import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useId, useRef, useState, type KeyboardEvent } from "react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { useRecordGate, useServerActionGate } from "@/features/collab/useSync";
import { RecordDialog } from "@/features/record/RecordDialog";
import { useEditPermission, useServerLink } from "@/features/server/useServerLink";
import { parentOf } from "@/features/tree/useTree";
import { getTree, renameEntry, toAppError, type TreeNode } from "@/lib/ipc";
import { queryKeys } from "@/lib/queryKeys";
import { useSaveGuard } from "@/lib/saveGuard";
import { useCurrentDoc, useDocRename } from "./CurrentDocContext";
import { useStatus } from "./useStatus";

type DocHeaderProps = {
  focusAfterRecord?: () => HTMLElement | null;
};

export function DocHeader({ focusAfterRecord }: DocHeaderProps) {
  const { path } = useCurrentDoc();
  const [recordOpen, setRecordOpen] = useState(false);

  return (
    <header className="flex items-start gap-4 border-b px-6 py-3">
      <div className="grid min-w-0 flex-1 gap-1">
        <LinkNotice />
        {path && <DocTitle path={path} />}
      </div>
      <RecordStatus onRecord={() => setRecordOpen(true)} />
      <RecordDialog open={recordOpen} onOpenChange={setRecordOpen} focusAfterRecord={focusAfterRecord} />
    </header>
  );
}

// Why: 권한을 잃었거나 링크 파일을 읽지 못하면 모든 문서가 읽기 전용이다. 이유를 문서 머리에 알린다.
function LinkNotice() {
  const link = useServerLink();
  let text: string | null = null;
  if (link.isError) text = "서버 연결 정보를 읽지 못했습니다. 읽기 전용입니다";
  else if (link.data?.state === "revoked") text = "이 프로젝트의 권한이 없습니다";
  // Why: 권한이 바뀌는 순간 화면 읽기 프로그램이 읽도록 항상 그린 상태 영역의 내용만 바꾼다.
  return (
    <p role="status" className="px-2 text-sm text-destructive">
      {text}
    </p>
  );
}

function RecordStatus({ onRecord }: { onRecord: () => void }) {
  const status = useStatus();
  const reasonId = useId();
  const data = status.data;
  // Why: 연결된 프로젝트의 기록은 서버가 한다. 권한이 없거나 서버에 닿지 않으면 누를 수 없다.
  const blocked = useRecordGate();

  let text: string | null = null;
  if (data) {
    text =
      data.changedDocs.length === 0 && data.hasChanges
        ? "문서 외 변경 있음"
        : `기록 안 한 변경 ${data.changedDocs.length}건`;
  } else if (status.isError) {
    text = "변경 상태를 확인하지 못했습니다";
  }
  const noChanges = data !== undefined && !data.hasChanges;
  // Why: 상태를 읽지 못했을 때는 기록을 막지 않는다. 변경이 없으면 기록 명령이 NO_CHANGES로 거부한다.
  const disabled = noChanges || status.isPending || blocked !== null;
  const reason = blocked ?? (noChanges ? "기록할 변경이 없습니다" : null);

  return (
    <div className="flex shrink-0 flex-col items-end gap-1">
      {text && <p className="text-sm text-muted-foreground">{text}</p>}
      <div className="flex items-center gap-2">
        {reason && (
          <span id={reasonId} className="text-xs text-muted-foreground">
            {reason}
          </span>
        )}
        <Button disabled={disabled} aria-describedby={reason ? reasonId : undefined} onClick={onRecord}>
          변경 기록
        </Button>
      </div>
    </div>
  );
}

function findDocTitle(nodes: TreeNode[], path: string): string | null {
  for (const node of nodes) {
    if (node.kind === "doc" && node.path === path) return node.title;
    if (node.children) {
      const found = findDocTitle(node.children, path);
      if (found !== null) return found;
    }
  }
  return null;
}

function fileTitle(path: string): string {
  return (path.split("/").pop() ?? path).replace(/\.md$/i, "");
}

function DocTitle({ path }: { path: string }) {
  const queryClient = useQueryClient();
  const guard = useSaveGuard();
  const { replacePath } = useCurrentDoc();
  const { renaming, beginRename } = useDocRename();
  const permission = useEditPermission(path);
  // Why: 연결된 프로젝트의 이름 변경은 서버가 한다. sync가 꺼졌거나 끊겼으면 바꿀 수 없다.
  const gate = useServerActionGate();
  // Why: 이름 변경은 상위 폴더를 바꾸는 일이다. 서버는 상위 폴더 편집 권한도 본다.
  const blocked = gate(path) ?? gate(parentOf(path));
  const writable = permission.writable && blocked === null;
  const reason = blocked ?? permission.reason;
  const tree = useQuery({ queryKey: queryKeys.tree, queryFn: getTree });
  const errorId = useId();
  const reasonId = useId();
  // Why: 이름 변경 후에도 같은 입력란에 포커스를 두려고 key로 다시 만들지 않는다. 대신 값마다 경로를 함께 저장한다.
  const [edit, setEdit] = useState<{ path: string; draft: string } | null>(null);
  const [error, setError] = useState<{ path: string; message: string } | null>(null);
  const committing = useRef(false);
  const [shownWritable, setShownWritable] = useState(writable);

  // Why: 편집 권한을 잃으면 작성 중인 제목을 버린다. 남겨 두면 권한이 돌아왔을 때 다른 사람이 바꾼 제목을 덮는다.
  if (writable !== shownWritable) {
    setShownWritable(writable);
    if (!writable) setEdit(null);
  }

  const title = (tree.data && findDocTitle(tree.data, path)) ?? fileTitle(path);
  const draft = edit?.path === path ? edit.draft : null;
  const shownError = error?.path === path ? error.message : null;

  async function commit() {
    if (committing.current || draft === null || !writable) return;
    if (draft === title) {
      setEdit(null);
      return;
    }
    committing.current = true;
    const finish = beginRename();
    try {
      const flushed = await guard.flush();
      if (!flushed.ok) {
        setEdit(null);
        // Why: CONFLICT는 편집기의 SaveConflictDialog가 알린다.
        if (flushed.error.code !== "CONFLICT") {
          setError({ path, message: "저장하지 못해서 이름을 바꾸지 않았습니다" });
        }
        return;
      }
      const newPath = await renameEntry(path, draft);
      void queryClient.invalidateQueries({ queryKey: queryKeys.tree });
      void queryClient.invalidateQueries({ queryKey: queryKeys.status });
      if (newPath !== path) queryClient.removeQueries({ queryKey: queryKeys.doc(path), exact: true });
      replacePath(path, newPath);
      setEdit(null);
    } catch (e) {
      setEdit(null);
      setError({ path, message: toAppError(e).message });
    } finally {
      committing.current = false;
      finish();
    }
  }

  function onKeyDown(event: KeyboardEvent<HTMLInputElement>) {
    // Why: 한글 조합 중의 Enter·Esc는 조합을 끝내는 키이다.
    if (event.nativeEvent.isComposing) return;
    if (event.key === "Enter") {
      event.preventDefault();
      void commit();
    } else if (event.key === "Escape") {
      event.preventDefault();
      setEdit(null);
      setError(null);
    }
  }

  return (
    <div className="grid gap-1">
      <Input
        aria-label="문서 제목"
        value={draft ?? title}
        readOnly={renaming || !writable}
        onChange={(e) => {
          setEdit({ path, draft: e.target.value });
          setError(null);
        }}
        onKeyDown={onKeyDown}
        onBlur={() => void commit()}
        aria-invalid={shownError ? true : undefined}
        aria-describedby={[shownError ? errorId : null, writable ? null : reasonId].filter(Boolean).join(" ") || undefined}
        className="h-9 border-transparent px-2 font-heading text-lg font-semibold hover:border-input"
      />
      {shownError && (
        <p id={errorId} role="alert" className="px-2 text-sm text-destructive">
          {shownError}
        </p>
      )}
      {!writable && (
        <span id={reasonId} className="sr-only">
          {reason}
        </span>
      )}
    </div>
  );
}
