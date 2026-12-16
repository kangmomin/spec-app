import { useQueryClient } from "@tanstack/react-query";
import { useEffect, useId, useRef, useState, type FormEvent } from "react";
import { createPortal } from "react-dom";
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
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { useLinkedSync } from "@/features/collab/useSync";
import { AuthorFields } from "@/features/project/AuthorFields";
import { useFlushBeforeAction } from "@/features/shell/SaveFailedDialog";
import { recordChanges, setAuthor, toAppError, type AppError, type RecordSkipped } from "@/lib/ipc";
import { queryKeys } from "@/lib/queryKeys";

export type RecordDialogProps = {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  focusAfterRecord?: () => HTMLElement | null;
};

const AUTHOR_PROMPT = "작성자 이름과 이메일을 입력하십시오";
const NOTICE_MS = 4000;

function skippedTexts(skipped: RecordSkipped[]): string[] {
  const unsupported = skipped.filter((s) => s.code === "UNSUPPORTED");
  const tooLarge = skipped.filter((s) => s.code !== "UNSUPPORTED");
  const texts: string[] = [];
  if (tooLarge.length > 0) {
    texts.push(`${tooLarge.length}개 문서는 너무 커서 기록하지 않았습니다: ${tooLarge.map((s) => s.path).join(", ")}`);
  }
  if (unsupported.length > 0) {
    texts.push(
      `${unsupported.length}개 문서는 편집기가 지원하지 않는 형식이라 기록하지 않았습니다: ${unsupported.map((s) => s.path).join(", ")}`,
    );
  }
  return texts;
}

export function RecordDialog({ open, onOpenChange, focusAfterRecord }: RecordDialogProps) {
  const [busy, setBusy] = useState(false);
  // Why: 같은 알림을 연달아 띄워도 다시 읽히도록 문구 대신 표시 시각을 key로 쓴다.
  const [noticeAt, setNoticeAt] = useState<number | null>(null);
  // Why: 너무 커서 빠진 문서가 있으면 잠깐 뜨는 알림 대신 대화 상자에 남겨 사용자가 닫을 때까지 보인다.
  const [skipped, setSkipped] = useState<RecordSkipped[] | null>(null);
  const [seenOpen, setSeenOpen] = useState(open);
  const recorded = useRef(false);
  const resultId = useId();
  // Why: 연결된 프로젝트는 서버가 로그인한 사람을 작성자로 기록한다. 다른 사람의 저장 안 된 변경도 같은 기록에 들어간다.
  const linked = useLinkedSync() !== null;

  if (open !== seenOpen) {
    setSeenOpen(open);
    if (open) setSkipped(null);
  }

  useEffect(() => {
    if (noticeAt === null) return;
    const timer = setTimeout(() => setNoticeAt(null), NOTICE_MS);
    return () => clearTimeout(timer);
  }, [noticeAt]);

  return (
    <>
      <Dialog
        open={open}
        onOpenChange={(next) => {
          // Why: flush·기록 중에 닫으면 결과(작성자 입력 요청, 오류)를 보여 줄 곳이 없다.
          if (next || !busy) onOpenChange(next);
        }}
      >
        <DialogContent
          showCloseButton={false}
          className="sm:max-w-md"
          // Why: 기록이 끝나면 변경이 없어져 `변경 기록` 버튼이 비활성이 되고, 그 버튼으로 돌아간 포커스가 사라진다.
          finalFocus={() => {
            const moveFocus = recorded.current;
            recorded.current = false;
            return (moveFocus && focusAfterRecord?.()) || true;
          }}
        >
          <DialogHeader>
            <DialogTitle>변경 기록</DialogTitle>
            <DialogDescription>
              기록 안 한 변경을 모두 1개의 기록으로 저장합니다. 무엇을 왜 바꾸었는지 적으십시오.
              {linked && " 다른 사람의 저장 안 된 변경도 함께 기록됩니다."}
            </DialogDescription>
          </DialogHeader>
          {/* Why: 내용과 함께 생긴 status는 읽히지 않을 수 있다. 빈 영역을 먼저 두고 내용만 채운다. */}
          <div className="grid">
            <div id={resultId} role="status" className="grid gap-1 text-sm not-empty:mb-4">
              {skipped && <SkippedText skipped={skipped} />}
            </div>
            {skipped ? (
              <DialogFooter>
                {/* Why: 기록 버튼이 사라지므로 포커스를 닫기 버튼으로 옮긴다. 결과는 버튼 설명으로도 읽는다. */}
                <DialogClose render={<Button type="button" autoFocus aria-describedby={resultId} />}>닫기</DialogClose>
              </DialogFooter>
            ) : (
              <RecordForm
                busy={busy}
                setBusy={setBusy}
                askAuthorOnError={!linked}
                onRecorded={(left) => {
                  recorded.current = true;
                  if (left.length > 0) {
                    setSkipped(left);
                    return;
                  }
                  setNoticeAt(Date.now());
                  onOpenChange(false);
                }}
              />
            )}
          </div>
        </DialogContent>
      </Dialog>
      {createPortal(
        <div role="status" className="pointer-events-none fixed right-4 bottom-4 z-50">
          {noticeAt !== null && (
            <p key={noticeAt} className="rounded-lg bg-foreground px-4 py-2 text-sm text-background shadow-md">
              변경을 기록했습니다
            </p>
          )}
        </div>,
        document.body,
      )}
    </>
  );
}

function SkippedText({ skipped }: { skipped: RecordSkipped[] }) {
  return (
    <>
      <p>변경을 기록했습니다</p>
      {skippedTexts(skipped).map((text) => (
        <p key={text} className="text-destructive">
          {text}
        </p>
      ))}
    </>
  );
}

function errorText(error: AppError): string {
  return error.code === "NO_CHANGES" ? "기록할 변경이 없습니다" : error.message;
}

type RecordFormProps = {
  busy: boolean;
  setBusy: (busy: boolean) => void;
  /** 작성자 오류면 작성자 입력 단계를 보인다. 연결된 프로젝트는 단계가 없다 */
  askAuthorOnError: boolean;
  onRecorded: (skipped: RecordSkipped[]) => void;
};

function RecordForm({ busy, setBusy, askAuthorOnError, onRecorded }: RecordFormProps) {
  const id = useId();
  const queryClient = useQueryClient();
  const flushBeforeAction = useFlushBeforeAction();
  const [reason, setReason] = useState("");
  const [authorName, setAuthorName] = useState("");
  const [authorEmail, setAuthorEmail] = useState("");
  // Why: null이 아니면 작성자 입력 단계이다. 사유는 그대로 두고 작성자를 저장한 다음 다시 기록한다.
  const [authorStep, setAuthorStep] = useState<{ message: string; invalid: boolean } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const authorRef = useRef<HTMLDivElement>(null);

  const reasonId = `${id}-reason`;
  const hintId = `${id}-hint`;
  const authorMessageId = `${id}-author`;
  const blank = reason.trim() === "";
  const askAuthor = authorStep !== null;

  useEffect(() => {
    if (askAuthor) authorRef.current?.querySelector("input")?.focus();
  }, [askAuthor]);

  async function record() {
    if (!(await flushBeforeAction())) return;
    let skipped: RecordSkipped[];
    try {
      skipped = (await recordChanges(reason)).skipped ?? [];
    } catch (e) {
      const appError = toAppError(e);
      if (askAuthorOnError && (appError.code === "AUTHOR_MISSING" || appError.code === "AUTHOR_INVALID")) {
        setAuthorStep(
          appError.code === "AUTHOR_MISSING"
            ? { message: AUTHOR_PROMPT, invalid: false }
            : { message: appError.message, invalid: true },
        );
        return;
      }
      // Why: 머리말이 옛 상태로 변경이 있다고 보이면 사용자가 같은 오류를 반복한다.
      if (appError.code === "NO_CHANGES") void queryClient.invalidateQueries({ queryKey: queryKeys.status });
      setError(errorText(appError));
      return;
    }
    void queryClient.invalidateQueries({ queryKey: queryKeys.status });
    onRecorded(skipped);
  }

  async function submit(event: FormEvent) {
    event.preventDefault();
    if (busy || blank) return;
    setBusy(true);
    setError(null);
    try {
      if (askAuthor) {
        try {
          await setAuthor(authorName, authorEmail);
        } catch (e) {
          const appError = toAppError(e);
          setAuthorStep({ message: appError.message, invalid: appError.code === "AUTHOR_INVALID" });
          return;
        }
        void queryClient.invalidateQueries({ queryKey: queryKeys.author });
        setAuthorStep(null);
      }
      await record();
    } finally {
      setBusy(false);
    }
  }

  return (
    <form className="grid gap-4" onSubmit={(e) => void submit(e)}>
      <div className="grid gap-2">
        <Label htmlFor={reasonId}>변경 사유</Label>
        <Input
          id={reasonId}
          value={reason}
          onChange={(e) => {
            setReason(e.target.value);
            setError(null);
          }}
          autoComplete="off"
          aria-required="true"
          aria-describedby={blank ? hintId : undefined}
        />
        {blank && (
          <p id={hintId} className="text-sm text-muted-foreground">
            변경 사유를 입력하십시오
          </p>
        )}
      </div>
      {askAuthor && (
        <div ref={authorRef} className="grid gap-4 rounded-lg border p-3">
          <p id={authorMessageId} role="alert" className="text-sm text-destructive">
            {authorStep.message}
          </p>
          <AuthorFields
            name={authorName}
            email={authorEmail}
            onNameChange={setAuthorName}
            onEmailChange={setAuthorEmail}
            errorId={authorStep.invalid ? authorMessageId : undefined}
          />
        </div>
      )}
      {error && (
        <p role="alert" className="text-sm text-destructive">
          {error}
        </p>
      )}
      <DialogFooter>
        <DialogClose render={<Button type="button" variant="outline" disabled={busy} />}>취소</DialogClose>
        <Button type="submit" disabled={busy || blank} aria-describedby={blank ? hintId : undefined}>
          {askAuthor ? "저장" : "기록"}
        </Button>
      </DialogFooter>
    </form>
  );
}
