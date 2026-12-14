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
import type { TreeNode } from "@/lib/ipc";
import { displayName, useEntryActions } from "./useTree";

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
  const [error, setError] = useState<string | null>(null);
  const isFolder = node.kind === "folder";
  const name = displayName(node);

  async function confirm() {
    if (busy) return;
    setBusy(true);
    setError(null);
    const result = await actions.remove(node);
    setBusy(false);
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
        </AlertDialogDescription>
      </AlertDialogHeader>
      {error && (
        <p role="alert" className="text-sm text-destructive">
          {error}
        </p>
      )}
      <AlertDialogFooter>
        <AlertDialogCancel disabled={busy}>취소</AlertDialogCancel>
        <Button variant="destructive" disabled={busy} onClick={() => void confirm()}>
          삭제
        </Button>
      </AlertDialogFooter>
    </>
  );
}
