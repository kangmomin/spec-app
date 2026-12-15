import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useEffect, useId, useRef, useState, type FormEvent, type RefObject } from "react";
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
import { Textarea } from "@/components/ui/textarea";
import {
  createAccessKey,
  deleteAccessKey,
  getRemoteStatus,
  setRemoteEnabled,
  toAppError,
  type AccessKeyInfo,
  type CreatedAccessKey,
  type RemoteScope,
  type RemoteStatus,
} from "@/lib/ipc";
import { queryKeys } from "@/lib/queryKeys";
import { CopyBlock } from "./McpSection";

const MAX_NAME_CHARS = 40;
// Why: Rust의 NAME_INVALID 문구와 같게 둔다. 호출 전 검사와 Rust 검사의 결과가 같은 문구로 보인다.
const NAME_MESSAGE = "이름은 1~40자로 쓰세요. 줄바꿈·탭은 쓸 수 없습니다";
const EXE_PLACEHOLDER = "<연결 프로그램의 경로>";
const SCOPE_LABEL: Record<RemoteScope, string> = { read: "읽기만", full: "전체" };
const SCOPE_OPTIONS: { value: RemoteScope; description: string }[] = [
  { value: "read", description: "문서를 읽고 찾기만 합니다. 문서를 바꿀 수 없습니다." },
  { value: "full", description: "문서를 만들고, 바꾸고, 삭제하고, 변경을 기록할 수도 있습니다." },
];
const timeFormat = new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeStyle: "short" });

function localTime(iso: string): string {
  const date = new Date(iso);
  return Number.isNaN(date.getTime()) ? iso : timeFormat.format(date);
}

function nameProblem(name: string): string | null {
  const trimmed = name.trim();
  const ok = trimmed !== "" && [...trimmed].length <= MAX_NAME_CHARS && !/\p{Cc}/u.test(trimmed);
  return ok ? null : NAME_MESSAGE;
}

function statusText(status: RemoteStatus): string {
  if (status.running) return `켜짐 · 연결 ${status.connections}개`;
  if (!status.enabled) return "꺼짐";
  return "켜져 있지만 실행 중이 아닙니다";
}

export function RemoteSection() {
  const headingId = useId();
  const noticeId = useId();
  // Why: 연결 수와 마지막 사용 시각은 화면 밖에서 바뀐다. 설정 화면을 열 때마다 다시 읽는다.
  const status = useQuery({ queryKey: queryKeys.remote, queryFn: getRemoteStatus, refetchOnMount: "always" });

  return (
    <section aria-labelledby={headingId} className="grid gap-3">
      <div className="grid gap-1">
        <h3 id={headingId} className="font-medium">
          원격 연결
        </h3>
        <p className="text-sm text-muted-foreground">
          다른 PC의 AI 도구가 포트 포워딩 없이 이 앱에 연결합니다. 앱이 실행 중일 때만 동작합니다.
        </p>
      </div>
      {status.isPending ? (
        <>
          <p className="text-sm text-muted-foreground">원격 연결 상태를 읽는 중입니다</p>
          <Notice id={noticeId} />
        </>
      ) : status.isError ? (
        <>
          <p role="alert" className="text-sm text-destructive">
            원격 연결 상태를 읽지 못했습니다
          </p>
          <Notice id={noticeId} />
        </>
      ) : (
        <RemoteForm status={status.data} noticeId={noticeId} />
      )}
    </section>
  );
}

function Notice({ id }: { id: string }) {
  return (
    <ul id={id} className="grid list-disc gap-1 rounded-lg border border-amber-600/40 bg-amber-500/5 py-3 pr-3 pl-7 text-sm">
      <li>
        켜면 이 PC의 IP 주소와 앱의 공개 키가 iroh 운영사(n0)의 공개 서버에 전달됩니다. 문서 내용과 access key는
        암호화되어 그 서버가 읽을 수 없습니다.
      </li>
      <li>연결 문자열을 가진 사람은 그 key의 권한으로 문서를 읽거나 바꿀 수 있습니다. 비밀번호처럼 다루세요.</li>
      <li>access key는 프로젝트에 묶이지 않습니다. 연결한 AI 도구는 앱이 지금 연 프로젝트에 접근합니다.</li>
      <li>
        켜 두면 앱의 공개 키를 아는 사람(전에 연결 문자열을 받은 사람 포함)은 access key 없이도 이 PC의 IP 주소를 알 수
        있습니다.
      </li>
      <li>처음 켤 때 Windows 방화벽이 허용을 물을 수 있습니다.</li>
    </ul>
  );
}

type Action = "toggle" | "delete";
type Failure = { action: Action; message: string };

function RemoteForm({ status, noticeId }: { status: RemoteStatus; noticeId: string }) {
  const id = useId();
  const queryClient = useQueryClient();
  const [busy, setBusy] = useState(false);
  const [failure, setFailure] = useState<Failure | null>(null);
  // Why: 닫히는 동안(애니메이션)에도 확인 대화 상자가 key 이름을 그려야 하므로 open과 key를 따로 둔다.
  const [deleting, setDeleting] = useState<{ key: AccessKeyInfo; open: boolean } | null>(null);
  const createRef = useRef<HTMLButtonElement>(null);
  const openerRef = useRef<HTMLElement | null>(null);

  const keysHeadingId = `${id}-keys`;
  const failedToStart = status.enabled && !status.running;

  // Why: 켜기·끄기와 삭제를 1개씩 실행한다. 늦게 끝난 호출의 결과가 새 상태를 캐시에서 덮지 않게 한다.
  async function run(action: Action, call: () => Promise<RemoteStatus>) {
    if (busy) return;
    setBusy(true);
    setFailure(null);
    try {
      queryClient.setQueryData(queryKeys.remote, await call());
    } catch (e) {
      setFailure({ action, message: toAppError(e).message });
      // Why: Rust는 저장에 실패해도 끄기·삭제를 먼저 실행한다. 화면이 실제 상태를 보여 주도록 다시 읽는다.
      await queryClient.invalidateQueries({ queryKey: queryKeys.remote });
    } finally {
      setBusy(false);
    }
  }

  async function confirmDelete(key: AccessKeyInfo) {
    await run("delete", () => deleteAccessKey(key.id));
    setDeleting((d) => d && { ...d, open: false });
  }

  return (
    <div className="grid gap-4">
      <div className="grid gap-1">
        <div className="flex items-center gap-2">
          {/* Why: disabled로 바꾸면 키보드로 누른 직후 포커스를 잃는다. 호출 중에는 aria-disabled로 알리고 변경을 무시한다. */}
          <input
            id={`${id}-enabled`}
            type="checkbox"
            checked={status.enabled}
            aria-disabled={busy || undefined}
            aria-describedby={noticeId}
            onChange={() => {
              if (!busy) void run("toggle", () => setRemoteEnabled(!status.enabled));
            }}
            className="size-4 rounded-sm accent-primary outline-none focus-visible:ring-3 focus-visible:ring-ring/50 aria-disabled:cursor-not-allowed aria-disabled:opacity-50"
          />
          <Label htmlFor={`${id}-enabled`}>원격 연결 사용</Label>
        </div>
        <p role="status" className={failedToStart ? "text-sm text-destructive" : "text-sm text-muted-foreground"}>
          {statusText(status)}
        </p>
        {failedToStart && status.error && (
          <p role="alert" className="text-sm text-destructive">
            {status.error}
          </p>
        )}
        {failure?.action === "toggle" && (
          <p role="alert" className="text-sm text-destructive">
            {failure.message}
          </p>
        )}
      </div>

      <Notice id={noticeId} />

      <section aria-labelledby={keysHeadingId} className="grid gap-2">
        <div className="flex items-center justify-between gap-3">
          <h4 id={keysHeadingId} className="text-sm font-medium">
            access key
          </h4>
          <CreateKeyDialog triggerRef={createRef} />
        </div>
        <p className="text-sm text-muted-foreground">
          다른 PC는 access key의 연결 문자열로 연결합니다. 원격 연결이 꺼져 있어도 만들 수 있습니다.
        </p>
        {failure?.action === "delete" && (
          <p role="alert" className="text-sm text-destructive">
            {failure.message}
          </p>
        )}
        {status.keys.length === 0 ? (
          <p className="text-sm text-muted-foreground">만든 access key가 없습니다</p>
        ) : (
          <KeyList
            keys={status.keys}
            labelledBy={keysHeadingId}
            onDelete={(key, opener) => {
              openerRef.current = opener;
              setDeleting({ key, open: true });
            }}
          />
        )}
      </section>

      <AlertDialog
        open={deleting?.open ?? false}
        onOpenChange={(next) => {
          if (!next && !busy) setDeleting((d) => d && { ...d, open: false });
        }}
      >
        <AlertDialogContent
          // Why: 삭제하면 연 버튼이 목록에서 사라진다. 닫힐 때는 목록을 아직 다시 그리지 않았으므로 DOM 대신 캐시로 판단한다.
          finalFocus={() => {
            const keys = queryClient.getQueryData<RemoteStatus>(queryKeys.remote)?.keys ?? [];
            const kept = deleting !== null && keys.some((k) => k.id === deleting.key.id);
            return (kept ? openerRef.current : createRef.current) ?? true;
          }}
        >
          {deleting && (
            <>
              <AlertDialogHeader>
                <AlertDialogTitle>access key를 삭제하시겠습니까?</AlertDialogTitle>
                <AlertDialogDescription>
                  &quot;{deleting.key.name}&quot; key를 삭제합니다. 이 key로 열린 연결은 바로 끊기고, 이 key의 연결 문자열로
                  다시 연결할 수 없습니다. 이미 시작한 작업 1개는 끝까지 실행될 수 있습니다.
                </AlertDialogDescription>
              </AlertDialogHeader>
              <AlertDialogFooter>
                <AlertDialogCancel disabled={busy}>취소</AlertDialogCancel>
                <Button
                  variant="destructive"
                  className="bg-red-700 text-white hover:bg-red-800 focus-visible:border-ring focus-visible:ring-ring/50"
                  disabled={busy}
                  onClick={() => void confirmDelete(deleting.key)}
                >
                  삭제
                </Button>
              </AlertDialogFooter>
            </>
          )}
        </AlertDialogContent>
      </AlertDialog>
    </div>
  );
}

type KeyListProps = {
  keys: AccessKeyInfo[];
  labelledBy: string;
  onDelete: (key: AccessKeyInfo, opener: HTMLElement) => void;
};

function KeyList({ keys, labelledBy, onDelete }: KeyListProps) {
  return (
    <ul aria-labelledby={labelledBy} className="grid gap-2">
      {keys.map((key) => (
        <li key={key.id} className="flex items-start justify-between gap-3 rounded-lg border p-3">
          <div className="grid min-w-0 gap-1">
            <p className="font-medium break-all">{key.name}</p>
            <dl className="grid grid-cols-[auto_1fr] gap-x-3 gap-y-0.5 text-sm">
              <dt className="text-muted-foreground">권한</dt>
              <dd>{SCOPE_LABEL[key.scope]}</dd>
              <dt className="text-muted-foreground">만든 날</dt>
              <dd>{localTime(key.createdAt)}</dd>
              <dt className="text-muted-foreground">마지막 사용</dt>
              <dd>{key.lastUsedAt ? localTime(key.lastUsedAt) : "사용한 적 없음"}</dd>
            </dl>
          </div>
          <Button
            type="button"
            variant="outline"
            aria-label={`${key.name} 삭제`}
            onClick={(e) => onDelete(key, e.currentTarget)}
          >
            삭제
          </Button>
        </li>
      ))}
    </ul>
  );
}

function CreateKeyDialog({ triggerRef }: { triggerRef: RefObject<HTMLButtonElement | null> }) {
  const [open, setOpen] = useState(false);
  const [busy, setBusy] = useState(false);

  return (
    <>
      <Button ref={triggerRef} type="button" variant="outline" onClick={() => setOpen(true)}>
        access key 만들기
      </Button>
      <Dialog
        open={open}
        onOpenChange={(next) => {
          // Why: 만드는 중에 닫으면 만든 key의 연결 문자열을 보여 줄 곳이 없다.
          if (next || !busy) setOpen(next);
        }}
        // Why: 연결 문자열은 다시 볼 수 없다. 바깥을 잘못 눌러 닫히지 않게 한다.
        disablePointerDismissal
      >
        <DialogContent showCloseButton={false} className="sm:max-w-lg" finalFocus={() => triggerRef.current ?? true}>
          <CreateKeyBody busy={busy} setBusy={setBusy} />
        </DialogContent>
      </Dialog>
    </>
  );
}

type Created = { name: string; connectionString: string };
type CreateKeyFormProps = { busy: boolean; setBusy: (busy: boolean) => void };

// Why: 연결 문자열은 이 컴포넌트의 상태에만 둔다. 대화 상자를 닫거나 설정 화면을 떠나면 컴포넌트와 함께 사라진다.
function CreateKeyBody({ busy, setBusy }: CreateKeyFormProps) {
  const [created, setCreated] = useState<Created | null>(null);
  return created ? (
    <CreatedKeyView created={created} />
  ) : (
    <CreateKeyForm busy={busy} setBusy={setBusy} onCreated={setCreated} />
  );
}

function CreateKeyForm({ busy, setBusy, onCreated }: CreateKeyFormProps & { onCreated: (created: Created) => void }) {
  const id = useId();
  const queryClient = useQueryClient();
  const [name, setName] = useState("");
  const [scope, setScope] = useState<RemoteScope>("read");
  const [invalid, setInvalid] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  const nameId = `${id}-name`;
  const hintId = `${id}-hint`;
  const invalidId = `${id}-invalid`;

  async function submit(event: FormEvent) {
    event.preventDefault();
    if (busy) return;
    const problem = nameProblem(name);
    if (problem) {
      setInvalid(problem);
      return;
    }
    setBusy(true);
    setError(null);
    let created: CreatedAccessKey;
    try {
      // Why: useMutation을 쓰지 않는다. 결과에 연결 문자열이 있어서 mutation 캐시에 남으면 안 된다.
      created = await createAccessKey(name.trim(), scope);
    } catch (e) {
      setError(toAppError(e).message);
      return;
    } finally {
      setBusy(false);
    }
    void queryClient.invalidateQueries({ queryKey: queryKeys.remote });
    onCreated({ name: created.key.name, connectionString: created.connectionString });
  }

  return (
    <form className="grid gap-4" onSubmit={(e) => void submit(e)}>
      <DialogHeader>
        <DialogTitle>access key 만들기</DialogTitle>
        <DialogDescription>다른 PC가 이 앱에 연결할 때 쓰는 key입니다. 만든 직후에 연결 문자열을 1번만 보여 줍니다.</DialogDescription>
      </DialogHeader>
      <div className="grid gap-2">
        <Label htmlFor={nameId}>이름</Label>
        <Input
          id={nameId}
          value={name}
          onChange={(e) => {
            setName(e.target.value);
            setInvalid(null);
            setError(null);
          }}
          autoComplete="off"
          aria-invalid={invalid ? true : undefined}
          aria-describedby={invalid ? `${invalidId} ${hintId}` : hintId}
        />
        <p id={hintId} className="text-sm text-muted-foreground">
          1~40자. key를 쓸 PC를 알아보기 쉬운 이름을 쓰세요 (예: 노트북).
        </p>
        {invalid && (
          <p id={invalidId} role="alert" className="text-sm text-destructive">
            {invalid}
          </p>
        )}
      </div>
      <fieldset className="grid gap-3">
        <legend className="mb-2 text-sm font-medium">권한</legend>
        {SCOPE_OPTIONS.map((option) => (
          <div key={option.value} className="flex items-start gap-2">
            <input
              id={`${id}-${option.value}`}
              type="radio"
              name={`${id}-scope`}
              value={option.value}
              checked={scope === option.value}
              onChange={() => setScope(option.value)}
              aria-describedby={`${id}-${option.value}-description`}
              className="mt-0.5 size-4 accent-primary outline-none focus-visible:ring-3 focus-visible:ring-ring/50"
            />
            <div className="grid gap-1">
              <Label htmlFor={`${id}-${option.value}`}>{SCOPE_LABEL[option.value]}</Label>
              <p id={`${id}-${option.value}-description`} className="text-sm text-muted-foreground">
                {option.description}
              </p>
            </div>
          </div>
        ))}
      </fieldset>
      {error && (
        <p role="alert" className="text-sm text-destructive">
          {error}
        </p>
      )}
      <DialogFooter>
        <DialogClose render={<Button type="button" variant="outline" disabled={busy} />}>취소</DialogClose>
        <Button type="submit" disabled={busy} focusableWhenDisabled className="data-disabled:opacity-50">
          만들기
        </Button>
      </DialogFooter>
    </form>
  );
}

function CreatedKeyView({ created }: { created: Created }) {
  const command = `claude mcp add --scope user spec-app-remote --env SPEC_APP_CONNECT=${created.connectionString} -- ${EXE_PLACEHOLDER}`;

  return (
    <>
      <DialogHeader>
        <DialogTitle>access key를 만들었습니다</DialogTitle>
        <DialogDescription>
          &quot;{created.name}&quot; key의 연결 문자열은 지금 1번만 보입니다. 닫으면 다시 볼 수 없습니다.
        </DialogDescription>
      </DialogHeader>
      <SecretField text={created.connectionString} />
      <CopyBlock label="다른 PC의 등록 명령" text={command} />
      <p className="text-sm text-muted-foreground">
        {EXE_PLACEHOLDER}는 다른 PC에 내려받은 연결 프로그램의 경로로 바꾸세요. Windows는 spec-app-connect.exe, Linux는
        spec-app-connect-linux-x86_64 또는 spec-app-connect-linux-aarch64입니다. 내려받는 곳과 다른 설정 방법은 README의
        &quot;원격 연결&quot; 절에 있습니다.
      </p>
      <DialogFooter>
        <DialogClose render={<Button type="button" />}>닫기</DialogClose>
      </DialogFooter>
    </>
  );
}

function SecretField({ text }: { text: string }) {
  const id = useId();
  const fieldRef = useRef<HTMLTextAreaElement>(null);
  const [copied, setCopied] = useState<"done" | "failed" | null>(null);

  // Why: 만들기 버튼이 사라져 포커스를 잃는다. 연결 문자열 칸으로 옮겨서 화면 읽기 프로그램이 바로 읽게 한다.
  useEffect(() => {
    fieldRef.current?.focus();
  }, []);

  async function copy() {
    setCopied(null);
    try {
      await navigator.clipboard.writeText(text);
      setCopied("done");
    } catch {
      setCopied("failed");
    }
  }

  return (
    <div role="group" aria-labelledby={`${id}-label`} className="grid gap-1.5">
      <Label id={`${id}-label`} htmlFor={id}>
        연결 문자열
      </Label>
      <div className="flex items-start gap-2">
        <Textarea
          ref={fieldRef}
          id={id}
          value={text}
          readOnly
          rows={3}
          spellCheck={false}
          autoComplete="off"
          onFocus={(e) => e.currentTarget.select()}
          className="min-w-0 flex-1 resize-none font-mono break-all"
        />
        <Button type="button" variant="outline" onClick={() => void copy()}>
          복사
        </Button>
      </div>
      <p role="status" className="min-h-5 text-sm text-muted-foreground">
        {copied === "done" ? "복사했습니다" : copied === "failed" ? "복사하지 못했습니다" : ""}
      </p>
    </div>
  );
}
