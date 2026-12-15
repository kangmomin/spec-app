import { useQuery, useQueryClient } from "@tanstack/react-query";
import { listen } from "@tauri-apps/api/event";
import { useEffect, useId, useState, type FormEvent } from "react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import {
  ACCOUNT_CHANGED_EVENT,
  cancelLogin,
  getAccountStatus,
  login,
  logout,
  setServerUrl,
  toAppError,
  type AccountStatus,
  type AppError,
} from "@/lib/ipc";
import { queryKeys } from "@/lib/queryKeys";

const CHECKING = "서버 계정을 확인하는 중입니다";
const PENDING = "브라우저에서 로그인하는 중입니다";
const UNREACHABLE = "서버에 연결할 수 없습니다";
const READ_FAILED = "서버 계정 상태를 읽지 못했습니다";

export function AccountSection() {
  const headingId = useId();
  const queryClient = useQueryClient();
  // Why: 서버 쪽 상태(세션 만료 등)는 화면 밖에서 바뀐다. 설정 화면을 열 때마다 다시 읽는다.
  const status = useQuery({ queryKey: queryKeys.account, queryFn: getAccountStatus, refetchOnMount: "always" });
  const [loggingIn, setLoggingIn] = useState(false);
  // Why: 버튼 이름만 바뀌면 화면 읽기 프로그램이 결과를 읽지 않는다. 끝난 동작의 결과를 상태 문구로 알린다.
  const [notice, setNotice] = useState("");

  // Why: 설정 화면을 벗어났다 돌아오면 진행 중이던 login의 결과를 받을 곳이 없다. Rust 이벤트로 상태를 1번 다시 읽는다.
  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | undefined;
    void listen(ACCOUNT_CHANGED_EVENT, () => {
      if (!disposed) void queryClient.invalidateQueries({ queryKey: queryKeys.account });
    }).then((stop) => {
      if (disposed) stop();
      else unlisten = stop;
    });
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [queryClient]);

  const data = status.data;
  const pending = loggingIn || (data?.loginPending ?? false);
  const statusText = pending
    ? PENDING
    : status.isFetching
      ? CHECKING
      : data?.signedIn && !data.reachable
        ? UNREACHABLE
        : notice;

  return (
    <section aria-labelledby={headingId} className="grid gap-3">
      <div className="grid gap-1">
        <h3 id={headingId} className="font-medium">
          서버 계정
        </h3>
        <p className="text-sm text-muted-foreground">
          Google 계정으로 서버에 로그인합니다. 로그인 정보는 이 PC의 Windows 자격 증명 관리자에 저장합니다.
        </p>
      </div>
      {/* Why: 상태 문구 영역은 분기 밖에 1개만 둔다. 같은 요소의 내용만 바뀌어야 화면 읽기 프로그램이 읽는다. */}
      <p role="status" className="min-h-5 text-sm text-muted-foreground">
        {statusText}
      </p>
      {data ? (
        // Why: 다시 읽기가 실패해도 마지막 상태로 폼을 유지한다. 주소 변경·로그아웃 수단과 방금 띄운 오류 문구가 사라지지 않게 한다.
        <AccountForm
          status={data}
          pending={pending}
          readFailed={status.isError}
          setLoggingIn={setLoggingIn}
          setNotice={setNotice}
        />
      ) : (
        // Why: 다시 시도하는 동안에도 버튼을 남겨 둔다. 사라지면 키보드 포커스를 잃는다.
        status.errorUpdateCount > 0 && (
          <div className="grid justify-items-start gap-2">
            <p role="alert" className="text-sm text-destructive">
              {READ_FAILED}
            </p>
            <Button
              type="button"
              variant="outline"
              aria-disabled={status.isFetching || undefined}
              onClick={() => {
                if (!status.isFetching) void status.refetch();
              }}
            >
              다시 시도
            </Button>
          </div>
        )
      )}
    </section>
  );
}

function AccountForm({
  status,
  pending,
  readFailed,
  setLoggingIn,
  setNotice,
}: {
  status: AccountStatus;
  pending: boolean;
  readFailed: boolean;
  setLoggingIn: (value: boolean) => void;
  setNotice: (text: string) => void;
}) {
  const queryClient = useQueryClient();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<AppError | null>(null);

  // Why: 호출 중 버튼을 disabled로 바꾸면 키보드 포커스를 잃는다. 대신 중복 호출만 막는다.
  async function run(call: () => Promise<AccountStatus>, done: string) {
    if (busy) return;
    setBusy(true);
    setError(null);
    setNotice("");
    try {
      queryClient.setQueryData(queryKeys.account, await call());
      setNotice(done);
    } catch (e) {
      setError(toAppError(e));
    } finally {
      setBusy(false);
    }
  }

  // Why: login은 브라우저 로그인이 끝날 때(최대 10분)까지 기다린다. 기다리는 동안에도 취소를 누를 수 있어야 해서 busy를 쓰지 않는다.
  async function startLogin() {
    if (pending || busy) return;
    setLoggingIn(true);
    setError(null);
    setNotice("");
    try {
      queryClient.setQueryData(queryKeys.account, await login());
      setNotice("로그인했습니다");
    } catch (e) {
      const failure = toAppError(e);
      // Why: 사용자가 직접 취소한 경우는 오류로 알리지 않는다. 취소 결과는 취소 버튼 쪽에서 알린다.
      if (failure.code !== "LOGIN_CANCELLED") setError(failure);
    } finally {
      setLoggingIn(false);
    }
  }

  const action = pending
    ? { label: "취소", variant: "outline" as const, onClick: () => void run(cancelLogin, "로그인을 취소했습니다") }
    : status.signedIn
      ? { label: "로그아웃", variant: "outline" as const, onClick: () => void run(logout, "로그아웃했습니다") }
      : { label: "Google로 로그인", variant: "default" as const, onClick: () => void startLogin() };

  return (
    <div className="grid gap-4">
      <ServerUrlForm serverUrl={status.serverUrl} setNotice={setNotice} />

      <div className="grid gap-2">
        {status.signedIn && status.email && (
          <dl className="grid grid-cols-[auto_1fr] gap-x-3 gap-y-0.5 text-sm">
            <dt className="text-muted-foreground">계정</dt>
            <dd className="break-all">{status.email}</dd>
          </dl>
        )}
        <div>
          {/* Why: 버튼 1개의 이름과 동작만 바꾼다. 같은 요소를 유지해야 로그인·취소·로그아웃이 바뀔 때 포커스가 남는다. */}
          <Button type="button" variant={action.variant} aria-disabled={busy || undefined} onClick={action.onClick}>
            {action.label}
          </Button>
        </div>
        {error && (
          <p role="alert" className="text-sm text-destructive">
            {error.message}
          </p>
        )}
        {readFailed && !error && (
          <p role="alert" className="text-sm text-destructive">
            {READ_FAILED}
          </p>
        )}
      </div>
    </div>
  );
}

function ServerUrlForm({ serverUrl, setNotice }: { serverUrl: string; setNotice: (text: string) => void }) {
  const id = useId();
  const queryClient = useQueryClient();
  const [url, setUrl] = useState(serverUrl);
  const [shownServerUrl, setShownServerUrl] = useState(serverUrl);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<AppError | null>(null);

  // Why: 다른 곳에서 주소가 바뀌면 입력란을 새 주소로 맞춘다. key로 폼을 다시 만들면 저장 버튼의 포커스를 잃는다.
  if (serverUrl !== shownServerUrl) {
    setShownServerUrl(serverUrl);
    setUrl(serverUrl);
  }

  const inputId = `${id}-url`;
  const errorId = `${id}-error`;

  async function submit(event: FormEvent) {
    event.preventDefault();
    if (busy) return;
    setBusy(true);
    setError(null);
    setNotice("");
    try {
      queryClient.setQueryData(queryKeys.account, await setServerUrl(url));
      setNotice("서버 주소를 저장했습니다");
    } catch (e) {
      setError(toAppError(e));
    } finally {
      setBusy(false);
    }
  }

  return (
    <form className="grid gap-2" onSubmit={(e) => void submit(e)}>
      <Label htmlFor={inputId}>서버 주소</Label>
      <div className="flex items-start gap-2">
        <Input
          id={inputId}
          value={url}
          onChange={(e) => {
            setUrl(e.target.value);
            setError(null);
          }}
          inputMode="url"
          autoComplete="off"
          spellCheck={false}
          aria-invalid={error?.code === "SERVER_URL_INVALID" ? true : undefined}
          aria-describedby={error ? errorId : undefined}
          className="min-w-0 flex-1"
        />
        <Button type="submit" variant="outline" aria-disabled={busy || undefined}>
          주소 저장
        </Button>
      </div>
      {error && (
        <p id={errorId} role="alert" className="text-sm text-destructive">
          {error.message}
        </p>
      )}
    </form>
  );
}
