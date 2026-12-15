import { useQueryClient } from "@tanstack/react-query";
import { useEffect, useRef, useState } from "react";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { useFlushBeforeAction } from "@/features/shell/SaveFailedDialog";
import { toAppError, uploadProject, type AppError } from "@/lib/ipc";
import { queryKeys } from "@/lib/queryKeys";
import { useApplyServerLink } from "./useServerLink";

export type UploadDialogProps = {
  open: boolean;
  onOpenChange: (open: boolean) => void;
};

type Phase = { kind: "confirm"; error: AppError | null } | { kind: "uploading" } | { kind: "done" };

export function UploadDialog({ open, onOpenChange }: UploadDialogProps) {
  const [phase, setPhase] = useState<Phase>({ kind: "confirm", error: null });
  const busy = phase.kind === "uploading";

  // Why: 올리는 중에 닫으면 결과를 받을 곳이 없다. 끝날 때까지 Esc·닫기를 막는다.
  function changeOpen(next: boolean) {
    if (busy) return;
    if (!next) setPhase({ kind: "confirm", error: null });
    onOpenChange(next);
  }

  return (
    <Dialog open={open} onOpenChange={changeOpen}>
      <DialogContent showCloseButton={false} className="sm:max-w-md">
        <DialogHeader>
          <DialogTitle>서버에 올리기</DialogTitle>
          <DialogDescription>
            이 프로젝트와 변경 기록 전체를 서버에 올립니다. 올린 뒤에는 설정에서 사람을 초대할 수 있습니다.
          </DialogDescription>
        </DialogHeader>
        <UploadBody phase={phase} setPhase={setPhase} onClose={() => changeOpen(false)} />
      </DialogContent>
    </Dialog>
  );
}

type UploadBodyProps = { phase: Phase; setPhase: (phase: Phase) => void; onClose: () => void };

function UploadBody({ phase, setPhase, onClose }: UploadBodyProps) {
  const queryClient = useQueryClient();
  const { apply: applyServerLink } = useApplyServerLink();
  const flushBeforeAction = useFlushBeforeAction();
  const closeRef = useRef<HTMLButtonElement>(null);
  const busy = phase.kind === "uploading";
  const done = phase.kind === "done";

  // Why: 끝나면 누른 `올리기` 버튼이 사라진다. 포커스를 남은 `닫기` 버튼으로 옮긴다.
  useEffect(() => {
    if (done) closeRef.current?.focus();
  }, [done]);

  // Why: 호출 중 버튼을 disabled로 바꾸면 키보드 포커스를 잃는다. 대신 aria-disabled로 알리고 중복 호출만 막는다.
  async function upload() {
    if (busy) return;
    setPhase({ kind: "uploading" });
    // Why: 저장하지 않은 입력이 있으면 기록 안 한 변경으로 거부된다. 먼저 저장한다(실패하면 저장 실패 대화 상자가 묻는다).
    if (!(await flushBeforeAction())) {
      setPhase({ kind: "confirm", error: null });
      return;
    }
    try {
      await applyServerLink(uploadProject);
      void queryClient.invalidateQueries({ queryKey: queryKeys.serverProjects });
      setPhase({ kind: "done" });
    } catch (e) {
      setPhase({ kind: "confirm", error: toAppError(e) });
    }
  }

  const statusText = phase.kind === "uploading" ? "올리는 중입니다" : done ? "서버에 올렸습니다" : "";

  return (
    <div className="grid gap-4">
      <p role="status" className="min-h-5 text-sm text-muted-foreground">
        {statusText}
      </p>
      {phase.kind === "confirm" && phase.error && (
        <p role="alert" className="text-sm text-destructive">
          {phase.error.message}
        </p>
      )}
      <DialogFooter>
        <Button
          ref={closeRef}
          type="button"
          variant="outline"
          aria-disabled={busy || undefined}
          onClick={() => !busy && onClose()}
        >
          {done ? "닫기" : "취소"}
        </Button>
        {!done && (
          <Button type="button" aria-disabled={busy || undefined} onClick={() => void upload()}>
            올리기
          </Button>
        )}
      </DialogFooter>
    </div>
  );
}
