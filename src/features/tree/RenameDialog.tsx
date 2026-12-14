import { useState, type FormEvent } from "react";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogClose,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { toAppError, type TreeNode } from "@/lib/ipc";
import { TextField } from "./TextField";
import { displayName, useEntryActions, type EntryResult } from "./useTree";

type RenameDialogProps = {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  node: TreeNode | null;
  onRenamed: (oldPath: string, newPath: string) => void;
  finalFocus?: () => HTMLElement | boolean;
};

export function RenameDialog({ open, onOpenChange, node, onRenamed, finalFocus }: RenameDialogProps) {
  const [busy, setBusy] = useState(false);

  return (
    <Dialog
      open={open}
      onOpenChange={(next) => {
        // Why: 실행 중에 닫으면 flush와 경로 변경 사이에 편집기 입력이 생겨 이전 경로에 저장된다.
        if (next || !busy) onOpenChange(next);
      }}
    >
      <DialogContent showCloseButton={false} finalFocus={finalFocus}>
        <DialogHeader>
          <DialogTitle>이름 변경</DialogTitle>
          <DialogDescription>{node ? `"${displayName(node)}"의 새 이름을 입력하십시오.` : null}</DialogDescription>
        </DialogHeader>
        {node && (
          <RenameForm
            node={node}
            busy={busy}
            setBusy={setBusy}
            onRenamed={onRenamed}
            onDone={() => onOpenChange(false)}
          />
        )}
      </DialogContent>
    </Dialog>
  );
}

type RenameFormProps = {
  node: TreeNode;
  busy: boolean;
  setBusy: (busy: boolean) => void;
  onRenamed: (oldPath: string, newPath: string) => void;
  onDone: () => void;
};

function RenameForm({ node, busy, setBusy, onRenamed, onDone }: RenameFormProps) {
  const actions = useEntryActions();
  const current = displayName(node);
  const [name, setName] = useState(current);
  const [error, setError] = useState<string | null>(null);

  async function submit(event: FormEvent) {
    event.preventDefault();
    if (busy) return;
    if (name === current) {
      onDone();
      return;
    }
    setBusy(true);
    setError(null);
    let result: EntryResult;
    try {
      result = await actions.rename(node, name);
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
    if (result.status === "done") onRenamed(node.path, result.path);
    onDone();
  }

  return (
    <form className="grid gap-4" onSubmit={(e) => void submit(e)}>
      <TextField label="새 이름" value={name} onChange={setName} error={error} />
      <DialogFooter>
        <DialogClose render={<Button type="button" variant="outline" disabled={busy} />}>취소</DialogClose>
        <Button type="submit" disabled={busy}>
          변경
        </Button>
      </DialogFooter>
    </form>
  );
}
