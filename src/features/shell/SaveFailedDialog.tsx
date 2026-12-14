import { createContext, useCallback, useContext, useRef, useState, type ReactNode } from "react";
import {
  AlertDialog,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@/components/ui/alert-dialog";
import { Button } from "@/components/ui/button";
import type { AppError } from "@/lib/ipc";
import { useSaveGuard } from "@/lib/saveGuard";

type SaveFailedDialogProps = {
  open: boolean;
  error: AppError | null;
  notice: string | null;
  onRetry: () => void;
  onCopy: () => void;
  onDiscard: () => void;
  onCancel: () => void;
};

function causeText(error: AppError): string {
  return error.code === "NOT_FOUND" ? "문서가 삭제되었습니다" : error.message;
}

export function SaveFailedDialog({ open, error, notice, onRetry, onCopy, onDiscard, onCancel }: SaveFailedDialogProps) {
  const retryRef = useRef<HTMLButtonElement>(null);

  return (
    <AlertDialog
      open={open}
      onOpenChange={(next) => {
        if (!next) onCancel();
      }}
    >
      <AlertDialogContent initialFocus={retryRef}>
        <AlertDialogHeader>
          <AlertDialogTitle>저장하지 못했습니다</AlertDialogTitle>
          <AlertDialogDescription>{error ? causeText(error) : null}</AlertDialogDescription>
        </AlertDialogHeader>
        <p role="status" className="min-h-5 text-sm">
          {notice}
        </p>
        <AlertDialogFooter>
          <Button variant="outline" onClick={onCopy}>
            내용 복사
          </Button>
          <Button
            variant="destructive"
            className="bg-red-700 text-white hover:bg-red-800 focus-visible:border-ring focus-visible:ring-ring/50"
            onClick={onDiscard}
          >
            저장하지 않고 계속
          </Button>
          <Button ref={retryRef} onClick={onRetry}>
            다시 시도
          </Button>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}

type Choice = "retry" | "discard" | "cancel";
type Prompt = { error: AppError; answer: (choice: Choice) => void };

type FlushBeforeAction = () => Promise<boolean>;

const FlushBeforeActionContext = createContext<FlushBeforeAction | null>(null);

// Why: 동작(문서 전환, 설정 화면, 프로젝트 생성·열기, 창 닫기, 변경 기록) 전 flush 실패의 선택 규칙을 1곳에 둔다.
export function SaveFailedProvider({ children }: { children: ReactNode }) {
  const guard = useSaveGuard();
  const promptRef = useRef<Prompt | null>(null);
  const retryingRef = useRef(false);
  const [view, setView] = useState<{ open: boolean; error: AppError | null }>({ open: false, error: null });
  const [notice, setNotice] = useState<string | null>(null);

  const showPrompt = useCallback((prompt: Prompt) => {
    promptRef.current = prompt;
    retryingRef.current = false;
    setView({ open: true, error: prompt.error });
    setNotice(null);
  }, []);

  const hidePrompt = useCallback((prompt: Prompt | null) => {
    if (!prompt || promptRef.current !== prompt) return;
    promptRef.current = null;
    retryingRef.current = false;
    // Why: 닫히는 동안에도 원인 문구가 보이도록 error는 남긴다.
    setView((current) => ({ ...current, open: false }));
    setNotice(null);
  }, []);

  const flushBeforeAction = useCallback(async () => {
    let own: Prompt | null = null;
    for (;;) {
      const result = await guard.flush();
      if (result.ok) {
        hidePrompt(own);
        return true;
      }
      // Why: CONFLICT는 편집기의 SaveConflictDialog가 선택을 받는다. 두 대화 상자를 함께 띄우지 않는다.
      if (result.error.code === "CONFLICT") {
        hidePrompt(own);
        return false;
      }
      const error = result.error;
      const choice = await new Promise<Choice>((resolve) => {
        const previous = promptRef.current;
        own = { error, answer: resolve };
        showPrompt(own);
        // Why: 대화 상자는 1개뿐이므로 먼저 기다리던 동작은 취소한다.
        previous?.answer("cancel");
      });
      if (choice === "retry") continue;
      hidePrompt(own);
      if (choice === "cancel") return false;
      guard.cancel();
      return true;
    }
  }, [guard, showPrompt, hidePrompt]);

  const answer = (choice: Choice) => {
    const prompt = promptRef.current;
    if (!prompt || retryingRef.current) return;
    if (choice === "retry") {
      retryingRef.current = true;
      setNotice("다시 저장하는 중입니다");
    }
    prompt.answer(choice);
  };

  async function copy() {
    const body = guard.getPendingBody();
    if (body === null) {
      setNotice("복사할 내용이 없습니다");
      return;
    }
    try {
      await navigator.clipboard.writeText(body);
      setNotice("내용을 복사했습니다");
    } catch {
      setNotice("내용을 복사하지 못했습니다");
    }
  }

  return (
    <FlushBeforeActionContext.Provider value={flushBeforeAction}>
      {children}
      <SaveFailedDialog
        open={view.open}
        error={view.error}
        notice={notice}
        onRetry={() => answer("retry")}
        onCopy={() => void copy()}
        onDiscard={() => answer("discard")}
        onCancel={() => answer("cancel")}
      />
    </FlushBeforeActionContext.Provider>
  );
}

// Why: provider 밖(단위 테스트)에서도 쓸 수 있게 대화 상자 없이 flush 결과만 돌려준다.
export function useFlushBeforeAction(): FlushBeforeAction {
  const fromProvider = useContext(FlushBeforeActionContext);
  const guard = useSaveGuard();
  const fallback = useCallback(async () => (await guard.flush()).ok, [guard]);
  return fromProvider ?? fallback;
}
