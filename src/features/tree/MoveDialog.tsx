import { useId, useState, type FormEvent } from "react";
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
import { useServerActionGate } from "@/features/collab/useSync";
import { toAppError, type TreeNode } from "@/lib/ipc";
import { displayName, folderPaths, parentOf, useEntryActions, useTree, type EntryResult } from "./useTree";

type MoveDialogProps = {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  node: TreeNode | null;
  onMoved: (newPath: string) => void;
  finalFocus?: () => HTMLElement | boolean;
};

export function MoveDialog({ open, onOpenChange, node, onMoved, finalFocus }: MoveDialogProps) {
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
          <DialogTitle>이동</DialogTitle>
          <DialogDescription>{node ? `"${displayName(node)}" 문서를 옮길 폴더를 고르십시오.` : null}</DialogDescription>
        </DialogHeader>
        {node && (
          <MoveForm node={node} busy={busy} setBusy={setBusy} onMoved={onMoved} onDone={() => onOpenChange(false)} />
        )}
      </DialogContent>
    </Dialog>
  );
}

type MoveFormProps = {
  node: TreeNode;
  busy: boolean;
  setBusy: (busy: boolean) => void;
  onMoved: (newPath: string) => void;
  onDone: () => void;
};

const ROOT_LABEL = "최상위";

function MoveForm({ node, busy, setBusy, onMoved, onDone }: MoveFormProps) {
  const id = useId();
  const tree = useTree();
  const actions = useEntryActions();
  const [target, setTarget] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  const gate = useServerActionGate();
  const here = parentOf(node.path);
  // Why: 연결된 프로젝트에서는 편집 권한이 있는 폴더로만 옮길 수 있다. 지금 위치는 보여 주기만 한다.
  const choices = ["", ...folderPaths(tree.data ?? [])].filter((folder) => folder === here || gate(folder) === null);
  const hereId = `${id}-here`;
  const reasonId = `${id}-reason`;

  async function submit(event: FormEvent) {
    event.preventDefault();
    if (busy || target === null) return;
    setBusy(true);
    setError(null);
    let result: EntryResult;
    try {
      result = await actions.move(node, target);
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
    if (result.status === "done") onMoved(result.path);
    onDone();
  }

  return (
    <form className="grid gap-4" onSubmit={(e) => void submit(e)}>
      <fieldset className="grid max-h-64 gap-1 overflow-auto">
        <legend className="sr-only">옮길 폴더</legend>
        {choices.map((folder, index) => {
          const inputId = `${id}-${index}`;
          const isHere = folder === here;
          return (
            <div key={folder} className="flex items-center gap-2 rounded-md px-1 py-1 has-disabled:opacity-60">
              <input
                id={inputId}
                type="radio"
                name={`${id}-target`}
                value={folder}
                checked={target === folder}
                disabled={isHere}
                aria-describedby={isHere ? hereId : undefined}
                onChange={() => setTarget(folder)}
                className="size-4 accent-primary"
              />
              <label htmlFor={inputId} className="min-w-0 flex-1 truncate">
                {folder || ROOT_LABEL}
              </label>
              {isHere && (
                <span id={hereId} className="text-xs text-muted-foreground">
                  현재 위치
                </span>
              )}
            </div>
          );
        })}
      </fieldset>
      {error && (
        <p role="alert" className="text-sm text-destructive">
          {error}
        </p>
      )}
      <DialogFooter className="items-center">
        {target === null && (
          <span id={reasonId} className="text-xs text-muted-foreground sm:mr-auto">
            옮길 폴더를 고르십시오
          </span>
        )}
        <DialogClose render={<Button type="button" variant="outline" disabled={busy} />}>취소</DialogClose>
        <Button type="submit" disabled={busy || target === null} aria-describedby={target === null ? reasonId : undefined}>
          이동
        </Button>
      </DialogFooter>
    </form>
  );
}
