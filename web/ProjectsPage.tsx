import { useEffect, useState } from "react";
import { Button } from "@/components/ui/button";
import { getMe, logout, type Me } from "./api";
import type { Path } from "./App";

type ProjectsPageProps = { navigate: (path: Path) => void };

type Account = { kind: "loading" } | { kind: "ready"; me: Me } | { kind: "failed" };

export function ProjectsPage({ navigate }: ProjectsPageProps) {
  const [account, setAccount] = useState<Account>({ kind: "loading" });
  const [attempt, setAttempt] = useState(0);
  const [retrying, setRetrying] = useState(false);
  const [busy, setBusy] = useState(false);
  const [logoutFailed, setLogoutFailed] = useState(false);

  useEffect(() => {
    let active = true;
    getMe().then(
      (me) => {
        if (!active) return;
        setRetrying(false);
        if (me === null) navigate("/login");
        else setAccount({ kind: "ready", me });
      },
      () => {
        if (!active) return;
        setRetrying(false);
        setAccount({ kind: "failed" });
      },
    );
    return () => {
      active = false;
    };
  }, [attempt, navigate]);

  // Why: 다시 시도하는 동안 실패 영역과 버튼을 남긴다. 버튼이 사라지면 키보드 포커스를 잃는다.
  function retry() {
    if (retrying) return;
    setRetrying(true);
    setAttempt((n) => n + 1);
  }

  async function signOut() {
    if (busy) return;
    setBusy(true);
    setLogoutFailed(false);
    try {
      await logout();
      navigate("/login");
    } catch {
      setLogoutFailed(true);
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className="grid gap-6">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <h1 tabIndex={-1} className="font-heading text-2xl font-semibold outline-none">
          프로젝트
        </h1>
        {account.kind === "ready" && (
          // Why: 호출 중 disabled로 바꾸면 키보드 포커스를 잃는다. 대신 중복 호출만 막는다.
          <Button type="button" variant="outline" aria-disabled={busy || undefined} onClick={() => void signOut()}>
            로그아웃
          </Button>
        )}
      </div>
      <p role="status" className="min-h-5 text-sm text-muted-foreground">
        {account.kind === "loading" || retrying ? "계정을 확인하는 중입니다" : ""}
      </p>
      {account.kind === "failed" && (
        <div className="grid justify-items-start gap-3">
          <p role="alert" className="text-sm text-destructive">
            계정 정보를 불러오지 못했습니다
          </p>
          <Button type="button" variant="outline" aria-disabled={retrying || undefined} onClick={retry}>
            다시 시도
          </Button>
        </div>
      )}
      {account.kind === "ready" && (
        <>
          <dl className="grid grid-cols-[auto_1fr] gap-x-3 gap-y-0.5 text-sm">
            <dt className="text-muted-foreground">계정</dt>
            <dd className="break-all">{account.me.email}</dd>
          </dl>
          {logoutFailed && (
            <p role="alert" className="text-sm text-destructive">
              로그아웃하지 못했습니다. 잠시 뒤 다시 시도하십시오
            </p>
          )}
          <p className="text-sm text-muted-foreground">아직 프로젝트가 없습니다</p>
        </>
      )}
    </div>
  );
}
