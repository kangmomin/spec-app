import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useEffect, useId, useRef, useState, type FormEvent, type RefObject } from "react";
import { SecretField } from "@/components/SecretField";
import {
  AlertDialog,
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
import { queryKeys } from "@/lib/queryKeys";
import { KEY_NAME_MESSAGE, shareErrorCode, shareErrorMessage, shareReadErrorDetail } from "./messages";
import type { CreatedKey, KeyExpiry, KeyScope, ShareApi, ShareKey } from "./types";

type ShareKeysProps = {
  api: ShareApi;
  // Why: 프로젝트 id를 받아 프로젝트마다 목록 캐시를 나눈다.
  queryScope: string;
  onMyAccessChanged?: () => void;
  // Why: 웹은 페이지 제목(h1) 바로 아래라 절 제목을 h2로 쓴다.
  headingLevel?: 2 | 3;
};

const MAX_NAME_CHARS = 40;
const SCOPE_LABEL: Record<KeyScope, string> = { read: "읽기만", full: "전체" };
const SCOPE_OPTIONS: { value: KeyScope; description: string }[] = [
  { value: "read", description: "문서를 읽고 찾기만 합니다. 문서를 바꿀 수 없습니다." },
  {
    value: "full",
    description: "문서를 만들고, 바꾸고, 삭제하고, 변경을 기록할 수도 있습니다. 바꾼 내용은 함께 보는 사람에게 바로 보입니다.",
  },
];
const EXPIRY_OPTIONS: { value: KeyExpiry; label: string }[] = [
  { value: "7d", label: "7일" },
  { value: "30d", label: "30일" },
  { value: "never", label: "만료 없음" },
];

function pad(value: number): string {
  return String(value).padStart(2, "0");
}

// Why: 서버 시각은 UTC다. 날짜는 보는 사람의 지역 날짜로 보인다.
function localDate(iso: string): string {
  const date = new Date(iso);
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}`;
}

function expiryText(key: ShareKey): string {
  if (key.expired) return "만료됨";
  return key.expiresAt === null ? "만료 없음" : localDate(key.expiresAt);
}

function nameProblem(name: string): string | null {
  const trimmed = name.trim();
  const ok = trimmed !== "" && [...trimmed].length <= MAX_NAME_CHARS && !/\p{Cc}/u.test(trimmed);
  return ok ? null : KEY_NAME_MESSAGE;
}

// Why: 삭제한 행의 버튼이 사라지면 포커스를 잃는다. 남은 목록에서 다음 행의 id를 고른다. 없으면 null(key 만들기로).
function nextDeleteTarget(before: ShareKey[], deletedId: string, after: ShareKey[]): string | null {
  const remaining = new Set(after.map((key) => key.id));
  const index = before.findIndex((key) => key.id === deletedId);
  return before.slice(index + 1).find((key) => remaining.has(key.id))?.id ?? null;
}

export function ShareKeys({ api, queryScope, onMyAccessChanged, headingLevel = 3 }: ShareKeysProps) {
  const id = useId();
  const headingId = `${id}-heading`;
  const errorId = `${id}-error`;
  const keysErrorId = `${id}-keys-error`;
  const queryClient = useQueryClient();
  const keysKey = [...queryKeys.share, queryScope, "keys"];
  const keys = useQuery({ queryKey: keysKey, queryFn: () => api.listKeys() });

  const headingRef = useRef<HTMLHeadingElement>(null);
  const createRef = useRef<HTMLButtonElement>(null);
  const deleteButtons = useRef(new Map<string, HTMLButtonElement>());
  const openerRef = useRef<HTMLElement | null>(null);
  // Why: 확인 대화상자가 닫힐 때 옮길 곳이다. null이면 연 버튼으로 돌아간다.
  const afterDeleteRef = useRef<HTMLElement | null>(null);
  const [notice, setNotice] = useState("");
  const [error, setError] = useState("");
  // Why: 닫히는 동안에도 확인 대화상자가 key 이름을 그려야 하므로 open과 key를 따로 둔다.
  const [deleting, setDeleting] = useState<{ key: ShareKey; open: boolean } | null>(null);
  const [deleteBusy, setDeleteBusy] = useState(false);
  // Why: 확인 대화상자가 열린 동안 뒤의 절은 화면 읽기 프로그램에서 숨는다. 결과는 닫힌 뒤에 절에 넣는다.
  const deleteResultRef = useRef<{ notice: string; error: string } | null>(null);

  async function addCreated(key: ShareKey) {
    // Why: 앞선 오류 뒤 다시 읽기가 진행 중이면, 늦게 끝난 옛 목록이 이 결과를 덮는다.
    await queryClient.cancelQueries({ queryKey: keysKey });
    const current = queryClient.getQueryData<ShareKey[]>(keysKey);
    // Why: 서버 목록은 만든 순이다. 목록이 없으면(읽기 실패) 일부만 보이지 않게 다시 읽는다.
    if (current) queryClient.setQueryData(keysKey, [...current.filter((k) => k.id !== key.id), key]);
    else void queryClient.invalidateQueries({ queryKey: keysKey });
    setError("");
    setNotice("");
  }

  function createForbidden() {
    onMyAccessChanged?.();
    void keys.refetch();
  }

  function openDelete(key: ShareKey, opener: HTMLElement) {
    openerRef.current = opener;
    afterDeleteRef.current = null;
    setDeleting({ key, open: true });
  }

  async function confirmDelete(key: ShareKey) {
    if (deleteBusy) return;
    setDeleteBusy(true);
    setError("");
    setNotice("");
    deleteResultRef.current = null;
    const before = keys.data ?? [];
    let after: ShareKey[] | null = null;
    try {
      const next = await api.revokeKey(key.id);
      await queryClient.cancelQueries({ queryKey: keysKey });
      queryClient.setQueryData(keysKey, next);
      deleteResultRef.current = { notice: `${key.name} key를 삭제했습니다`, error: "" };
      after = next;
    } catch (e) {
      const code = shareErrorCode(e);
      deleteResultRef.current = { notice: "", error: shareErrorMessage(code, "keyRevoke") };
      if (code === "FORBIDDEN") onMyAccessChanged?.();
      if (code === "NOT_FOUND" || code === "FORBIDDEN") {
        const result = await keys.refetch();
        // Why: 이미 삭제된 행은 다시 읽으면 사라진다. 다시 읽은 목록으로 다음 포커스를 고른다.
        if (code === "NOT_FOUND" && result.isSuccess) after = result.data;
      }
    } finally {
      setDeleteBusy(false);
    }
    if (after) {
      const nextId = nextDeleteTarget(before, key.id, after);
      afterDeleteRef.current = (nextId ? deleteButtons.current.get(nextId) : undefined) ?? createRef.current;
    }
    setDeleting((d) => d && { ...d, open: false });
  }

  function closeDelete() {
    if (!deleteBusy) setDeleting((d) => d && { ...d, open: false });
  }

  function showDeleteResult(open: boolean) {
    const result = deleteResultRef.current;
    if (open || !result) return;
    deleteResultRef.current = null;
    setNotice(result.notice);
    setError(result.error);
  }

  function retryKeys() {
    if (keys.isFetching) return;
    void keys.refetch().then((result) => {
      // Why: 성공하면 다시 시도 버튼이 사라진다. 포커스를 절 제목으로 옮긴다.
      if (result.isSuccess) headingRef.current?.focus();
    });
  }

  const readCode = keys.isError ? shareErrorCode(keys.error) : null;
  const readDetail =
    readCode === null ? null : readCode === "FORBIDDEN" ? shareErrorMessage(readCode, "keyList") : shareReadErrorDetail(readCode);
  const statusLines = [notice, keys.isFetching && !keys.isSuccess ? "access key 목록을 읽는 중입니다" : ""].filter(Boolean);
  const Heading = headingLevel === 2 ? "h2" : "h3";

  return (
    <section aria-labelledby={headingId} className="grid gap-4">
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="grid gap-1">
          <Heading ref={headingRef} id={headingId} tabIndex={-1} className="font-medium outline-none">
            access key (AI 도구)
          </Heading>
          <p className="text-sm text-muted-foreground">
            AI 도구가 이 프로젝트의 문서를 서버에서 읽고 고칠 때 씁니다. 설정의 원격 연결 key와 다릅니다
          </p>
        </div>
        <CreateKeyDialog
          api={api}
          triggerRef={createRef}
          onCreated={(key) => void addCreated(key)}
          onForbidden={createForbidden}
        />
      </div>
      {keys.isError && (
        <div>
          <Button
            type="button"
            variant="outline"
            aria-disabled={keys.isFetching || undefined}
            aria-describedby={keysErrorId}
            onClick={retryKeys}
          >
            다시 시도
          </Button>
        </div>
      )}
      {keys.data &&
        (keys.data.length > 0 ? (
          <KeyTable
            idPrefix={id}
            headingId={headingId}
            keys={keys.data}
            deleteButtons={deleteButtons.current}
            onDelete={openDelete}
          />
        ) : (
          <p className="text-sm text-muted-foreground">만든 access key가 없습니다</p>
        ))}
      {/* Why: 진행·결과와 오류 영역은 절에 1개씩 처음부터 둔다. 같은 요소의 내용만 바뀌어야 화면 읽기 프로그램이 읽는다. */}
      <div role="status" className="grid min-h-5 gap-1 text-sm text-muted-foreground">
        {statusLines.map((line) => (
          <p key={line}>{line}</p>
        ))}
      </div>
      <div role="alert" className="grid gap-1 text-sm text-destructive">
        {error && <p id={errorId}>{error}</p>}
        {keys.isError && (
          <p id={keysErrorId}>
            {readDetail ? `access key 목록을 읽지 못했습니다. ${readDetail}` : "access key 목록을 읽지 못했습니다"}
          </p>
        )}
      </div>

      <AlertDialog
        open={deleting?.open ?? false}
        onOpenChange={(next) => {
          if (!next) closeDelete();
        }}
        onOpenChangeComplete={showDeleteResult}
      >
        <AlertDialogContent finalFocus={() => afterDeleteRef.current ?? openerRef.current ?? true}>
          {deleting && (
            <>
              <AlertDialogHeader>
                <AlertDialogTitle>access key를 삭제하시겠습니까?</AlertDialogTitle>
                <AlertDialogDescription>
                  &quot;{deleting.key.name}&quot; key를 삭제합니다. 이 key를 쓰는 AI 도구는 바로 연결이 끊깁니다
                </AlertDialogDescription>
              </AlertDialogHeader>
              <p role="status" className="min-h-5 text-sm text-muted-foreground">
                {deleteBusy ? "access key를 삭제하는 중입니다" : ""}
              </p>
              <AlertDialogFooter>
                {/* Why: 누른 버튼이 사용 불가로 바뀌어도 포커스를 지킨다. Close는 이 속성이 없어 일반 버튼으로 닫는다. */}
                <Button type="button" variant="outline" disabled={deleteBusy} focusableWhenDisabled onClick={closeDelete}>
                  취소
                </Button>
                <Button
                  variant="destructive"
                  className="bg-red-700 text-white hover:bg-red-800 focus-visible:border-ring focus-visible:ring-ring/50"
                  disabled={deleteBusy}
                  focusableWhenDisabled
                  onClick={() => void confirmDelete(deleting.key)}
                >
                  삭제
                </Button>
              </AlertDialogFooter>
            </>
          )}
        </AlertDialogContent>
      </AlertDialog>
    </section>
  );
}

type KeyTableProps = {
  idPrefix: string;
  headingId: string;
  keys: ShareKey[];
  deleteButtons: Map<string, HTMLButtonElement>;
  onDelete: (key: ShareKey, opener: HTMLElement) => void;
};

function KeyTable({ idPrefix, headingId, keys, deleteButtons, onDelete }: KeyTableProps) {
  return (
    <div className="overflow-x-auto">
      <table aria-labelledby={headingId} className="w-full text-sm">
        <thead className="text-left text-muted-foreground">
          <tr>
            <th scope="col" className="py-1 font-medium">
              이름
            </th>
            <th scope="col" className="py-1 font-medium">
              권한
            </th>
            <th scope="col" className="py-1 font-medium">
              만료
            </th>
            <th scope="col" className="py-1 font-medium">
              마지막 사용
            </th>
            <th scope="col" className="py-1 font-medium">
              <span className="sr-only">작업</span>
            </th>
          </tr>
        </thead>
        <tbody>
          {keys.map((key) => {
            const nameId = `${idPrefix}-key-${key.id}`;
            return (
              <tr key={key.id} className="border-t align-middle">
                <th id={nameId} scope="row" className="py-2 pr-2 text-left font-normal break-all">
                  {key.name}
                </th>
                <td className="py-2 pr-2">{SCOPE_LABEL[key.scope]}</td>
                <td className="py-2 pr-2">{expiryText(key)}</td>
                <td className="py-2 pr-2">{key.lastUsedAt ? localDate(key.lastUsedAt) : "사용 기록 없음"}</td>
                <td className="py-2 text-right">
                  <Button
                    ref={(el: HTMLButtonElement | null) => {
                      if (el) deleteButtons.set(key.id, el);
                      else deleteButtons.delete(key.id);
                    }}
                    type="button"
                    variant="outline"
                    size="sm"
                    // Why: 행마다 같은 `삭제` 이름이다. 어느 key를 삭제하는지 행의 이름 칸으로 설명한다.
                    aria-describedby={nameId}
                    onClick={(e) => onDelete(key, e.currentTarget)}
                  >
                    삭제
                  </Button>
                </td>
              </tr>
            );
          })}
        </tbody>
      </table>
    </div>
  );
}

type CreateKeyDialogProps = {
  api: ShareApi;
  triggerRef: RefObject<HTMLButtonElement | null>;
  onCreated: (key: ShareKey) => void;
  onForbidden: () => void;
};

function CreateKeyDialog({ api, triggerRef, onCreated, onForbidden }: CreateKeyDialogProps) {
  const [open, setOpen] = useState(false);
  const [busy, setBusy] = useState(false);

  return (
    <>
      <Button ref={triggerRef} type="button" variant="outline" onClick={() => setOpen(true)}>
        key 만들기
      </Button>
      <Dialog
        open={open}
        onOpenChange={(next) => {
          // Why: 만드는 중에 닫으면 만든 key를 보여 줄 곳이 없다.
          if (next || !busy) setOpen(next);
        }}
        // Why: key는 다시 볼 수 없다. 바깥을 잘못 눌러 닫히지 않게 한다.
        disablePointerDismissal
      >
        <DialogContent
          showCloseButton={false}
          className="max-h-[calc(100dvh-2rem)] overflow-y-auto sm:max-w-lg"
          finalFocus={() => triggerRef.current ?? true}
        >
          <CreateKeyBody api={api} busy={busy} setBusy={setBusy} onCreated={onCreated} onForbidden={onForbidden} />
        </DialogContent>
      </Dialog>
    </>
  );
}

type CreateKeyFormProps = {
  api: ShareApi;
  busy: boolean;
  setBusy: (busy: boolean) => void;
  onForbidden: () => void;
};

// Why: key 원문은 이 컴포넌트의 상태에만 둔다. 대화상자를 닫거나 화면을 떠나면 컴포넌트와 함께 사라진다.
function CreateKeyBody({ onCreated, ...form }: CreateKeyFormProps & { onCreated: (key: ShareKey) => void }) {
  const [created, setCreated] = useState<CreatedKey | null>(null);
  return created ? (
    <CreatedKeyView created={created} />
  ) : (
    <CreateKeyForm
      {...form}
      onDone={(result) => {
        setCreated(result);
        onCreated(result.key);
      }}
    />
  );
}

function CreateKeyForm({ api, busy, setBusy, onForbidden, onDone }: CreateKeyFormProps & { onDone: (created: CreatedKey) => void }) {
  const id = useId();
  const [name, setName] = useState("");
  const [scope, setScope] = useState<KeyScope>("read");
  const [expires, setExpires] = useState<KeyExpiry>("7d");
  const [invalid, setInvalid] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  const nameId = `${id}-name`;
  const hintId = `${id}-hint`;
  const invalidId = `${id}-invalid`;
  const nameRef = useRef<HTMLInputElement>(null);

  function showInvalid(message: string) {
    setInvalid(message);
    nameRef.current?.focus();
  }

  async function submit(event: FormEvent) {
    event.preventDefault();
    if (busy) return;
    const problem = nameProblem(name);
    if (problem) {
      showInvalid(problem);
      return;
    }
    setBusy(true);
    setError(null);
    let created: CreatedKey;
    try {
      // Why: useMutation을 쓰지 않는다. 결과에 key 원문이 있어서 mutation 캐시에 남으면 안 된다.
      created = await api.createKey(name.trim(), scope, expires);
    } catch (e) {
      const code = shareErrorCode(e);
      // Why: 서버가 이름을 거절하면 보내기 전 검사와 같이 이름 칸의 오류로 보인다.
      if (code === "INVALID_INPUT") showInvalid(KEY_NAME_MESSAGE);
      else setError(shareErrorMessage(code, "keyCreate"));
      if (code === "FORBIDDEN") onForbidden();
      return;
    } finally {
      setBusy(false);
    }
    onDone(created);
  }

  return (
    <form className="grid gap-4" onSubmit={(e) => void submit(e)}>
      <DialogHeader>
        <DialogTitle>access key 만들기</DialogTitle>
        <DialogDescription>AI 도구가 이 프로젝트에 연결할 때 쓰는 key입니다. 만든 직후에 1번만 보여 줍니다.</DialogDescription>
      </DialogHeader>
      <div className="grid gap-2">
        <Label htmlFor={nameId}>이름</Label>
        <Input
          ref={nameRef}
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
          1~40자. key를 쓸 AI 도구를 알아보기 쉬운 이름을 쓰십시오 (예: 내 노트북 Claude).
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
              className="mt-0.5 size-4 accent-primary focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring"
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
      <fieldset className="grid gap-2">
        <legend className="mb-2 text-sm font-medium">만료</legend>
        <div className="flex flex-wrap gap-4">
          {EXPIRY_OPTIONS.map((option) => (
            <div key={option.value} className="flex items-center gap-2">
              <input
                id={`${id}-expires-${option.value}`}
                type="radio"
                name={`${id}-expires`}
                value={option.value}
                checked={expires === option.value}
                onChange={() => setExpires(option.value)}
                className="size-4 accent-primary focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring"
              />
              <Label htmlFor={`${id}-expires-${option.value}`}>{option.label}</Label>
            </div>
          ))}
        </div>
      </fieldset>
      {error && (
        <p role="alert" className="text-sm text-destructive">
          {error}
        </p>
      )}
      <p role="status" className="text-sm text-muted-foreground">
        {busy ? "access key를 만드는 중입니다" : ""}
      </p>
      <DialogFooter>
        <DialogClose render={<Button type="button" variant="outline" disabled={busy} />}>취소</DialogClose>
        <Button type="submit" disabled={busy} focusableWhenDisabled className="data-disabled:opacity-50">
          만들기
        </Button>
      </DialogFooter>
    </form>
  );
}

function CreatedKeyView({ created }: { created: CreatedKey }) {
  const titleRef = useRef<HTMLHeadingElement>(null);
  const command = `claude mcp add --transport http spec-app ${created.mcpUrl} --header "Authorization: Bearer ${created.secret}"`;

  // Why: 만들기 버튼이 사라져 포커스를 잃는다. 제목으로 옮겨서 제목과 경고부터 읽게 한다.
  useEffect(() => {
    titleRef.current?.focus();
  }, []);

  return (
    <>
      <DialogHeader>
        <DialogTitle ref={titleRef} tabIndex={-1} className="outline-none">
          access key를 만들었습니다
        </DialogTitle>
        <DialogDescription>이 창을 닫으면 key를 다시 볼 수 없습니다</DialogDescription>
      </DialogHeader>
      <SecretField label="주소" text={created.mcpUrl} autoFocus={false} />
      <SecretField label="key" text={created.secret} autoFocus={false} />
      <SecretField label="연결 예시" text={command} autoFocus={false} />
      <p className="rounded-lg border border-amber-600/40 bg-amber-500/5 p-3 text-sm">
        이 명령을 실행하면 key가 명령 기록과 AI 도구 설정 파일에 남습니다
      </p>
      <DialogFooter>
        <DialogClose render={<Button type="button" />}>닫기</DialogClose>
      </DialogFooter>
    </>
  );
}
