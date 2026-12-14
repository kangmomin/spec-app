import { useRef } from "react";
import {
  AlertDialog,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@/components/ui/alert-dialog";
import { Button } from "@/components/ui/button";

export type SaveConflictDialogProps = {
  open: boolean;
  busy: boolean;
  onKeepApp: () => void;
  onUseFile: () => void;
  onDefer: () => void;
  finalFocus?: () => HTMLElement | boolean;
};

export function SaveConflictDialog({ open, busy, onKeepApp, onUseFile, onDefer, finalFocus }: SaveConflictDialogProps) {
  // Why: 두 선택 모두 한쪽 내용을 버린다. 처음 포커스는 아무것도 버리지 않는 버튼에 둔다.
  const deferRef = useRef<HTMLButtonElement>(null);

  return (
    <AlertDialog
      open={open}
      onOpenChange={(next) => {
        if (!next && !busy) onDefer();
      }}
    >
      <AlertDialogContent initialFocus={deferRef} finalFocus={finalFocus}>
        <AlertDialogHeader>
          <AlertDialogTitle>다른 프로그램이 이 문서를 바꾸었습니다</AlertDialogTitle>
          <AlertDialogDescription>
            앱에서 입력한 내용과 파일의 내용 중 하나를 고르십시오. 고르기 전에는 파일에 저장하지 않습니다.
          </AlertDialogDescription>
        </AlertDialogHeader>
        <p role="status" className="min-h-5 text-sm">
          {busy ? "처리하는 중입니다" : null}
        </p>
        <AlertDialogFooter>
          <Button ref={deferRef} variant="ghost" disabled={busy} onClick={onDefer}>
            나중에 고르기
          </Button>
          <Button variant="outline" disabled={busy} onClick={onUseFile}>
            파일 내용 사용
          </Button>
          <Button disabled={busy} onClick={onKeepApp}>
            앱 내용 유지
          </Button>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}
