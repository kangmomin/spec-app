import { useState } from "react";
import {
  AlertDialog,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@/components/ui/alert-dialog";
import { Button } from "@/components/ui/button";
import { useLinkedSync } from "@/features/collab/useSync";
import { toAppError, type TreeNode } from "@/lib/ipc";
import { displayName, useEntryActions, type EntryResult } from "./useTree";

type DeleteEntryDialogProps = {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  node: TreeNode | null;
  onDeleted: (path: string) => void;
  finalFocus?: () => HTMLElement | boolean;
};

export function DeleteEntryDialog({ open, onOpenChange, node, onDeleted, finalFocus }: DeleteEntryDialogProps) {
  const [busy, setBusy] = useState(false);

  return (
    <AlertDialog
      open={open}
      onOpenChange={(next) => {
        // Why: 실행 중에 닫으면 삭제가 끝나기 전의 편집기 입력이 삭제 뒤 cancel로 버려진다.
        if (next || !busy) onOpenChange(next);
      }}
    >
      <AlertDialogContent finalFocus={finalFocus}>
        {node && (
          <DeleteEntryBody
            node={node}
            busy={busy}
            setBusy={setBusy}
            onDeleted={onDeleted}
            onDone={() => onOpenChange(false)}
          />
        )}
      </AlertDialogContent>
    </AlertDialog>
  );
}

type DeleteEntryBodyProps = {
  node: TreeNode;
  busy: boolean;
  setBusy: (busy: boolean) => void;
  onDeleted: (path: string) => void;
  onDone: () => void;
};

function DeleteEntryBody({ node, busy, setBusy, onDeleted, onDone }: DeleteEntryBodyProps) {
  const actions = useEntryActions();
  // Why: 연결된 프로젝트에서 지우면 서버의 기록하지 않은 공동 편집 내용도 함께 사라진다.
  const linked = useLinkedSync() !== null;
  const [error, setError] = useState<string | null>(null);
  const isFolder = node.kind === "folder";
  const name = displayName(node);

  async function confirm() {
    if (busy) return;
    setBusy(true);
    setError(null);
    let result: EntryResult;
    try {
      result = await actions.remove(node);
    } catch (e) {
      setError(toAppError(e).message);
      return;
    } finally {
      // Why: 예상하지 못한 오류에도 실행 중 상태를 풀어야 대화 상자를 닫을 수 있다.
      setBusy(false);
    }
    if (result.status === "failed") {
      setError(result.message);
      return;
    }
    onDeleted(node.path);
    onDone();
  }

  return (
    <>
      <AlertDialogHeader>
        <AlertDialogTitle>{isFolder ? "폴더를 삭제하시겠습니까?" : "문서를 삭제하시겠습니까?"}</AlertDialogTitle>
        <AlertDialogDescription>
          {isFolder ? `"${name}" 폴더와 그 안의 문서를 모두 삭제합니다.` : `"${name}" 문서를 삭제합니다.`}
          {linked && " 기록하지 않은 다른 사람의 변경도 사라집니다."}
        </AlertDialogDescription>
      </AlertDialogHeader>
      {error && (
        <p role="alert" className="text-sm text-destructive">
          {error}
        </p>
      )}
      <AlertDialogFooter>
        <AlertDialogCancel disabled={busy}>취소</AlertDialogCancel>
        <Button
          variant="destructive"
          className="bg-red-700 text-white hover:bg-red-800 focus-visible:border-ring focus-visible:ring-ring/50"
          disabled={busy}
          onClick={() => void confirm()}
        >
          삭제
        </Button>
      </AlertDialogFooter>
    </>
  );
}
