import { useEffect, useState } from "react";
import { Button } from "@/components/ui/button";
import { getMe, listProjects, logout, type Me, type Project, type ProjectRole } from "./api";
import type { Path } from "./App";

type ProjectsPageProps = { navigate: (path: Path) => void };

type Account = { kind: "loading" } | { kind: "ready"; me: Me; projects: Projects } | { kind: "failed" };

export function ProjectsPage({ navigate }: ProjectsPageProps) {
  const [account, setAccount] = useState<Account>({ kind: "loading" });
  const [attempt, setAttempt] = useState(0);
  const [retrying, setRetrying] = useState(false);
  const [busy, setBusy] = useState(false);
  const [logoutFailed, setLogoutFailed] = useState(false);

  useEffect(() => {
    let active = true;
    getMe().then(
      async (me) => {
        if (!active) return;
        if (me === null) {
          setRetrying(false);
          navigate("/login");
          return;
        }
        // Why: 계정과 목록을 함께 보인다. 계정만 먼저 보이면 빈 목록 문구가 잠깐 틀리게 보인다.
        const projects = await loadProjects();
        if (!active) return;
        setRetrying(false);
        if (projects === null) navigate("/login");
        else setAccount({ kind: "ready", me, projects });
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
          <ProjectList initial={account.projects} navigate={navigate} />
        </>
      )}
    </div>
  );
}

const ROLE_LABEL: Record<ProjectRole, string> = { owner: "소유자", admin: "관리자", editor: "편집자", viewer: "열람자" };

// Why: role이 null이면 프로젝트 전체가 아니라 폴더·문서 권한만 있다.
function roleText(role: ProjectRole | null): string {
  return role === null ? "일부 문서" : ROLE_LABEL[role];
}

type Projects = { kind: "ready"; projects: Project[] } | { kind: "failed" };

/** null이면 로그아웃 상태이다 */
async function loadProjects(): Promise<Projects | null> {
  try {
    const projects = await listProjects();
    return projects === null ? null : { kind: "ready", projects };
  } catch {
    return { kind: "failed" };
  }
}

type ProjectListProps = { initial: Projects; navigate: (path: Path) => void };

function ProjectList({ initial, navigate }: ProjectListProps) {
  const [state, setState] = useState<Projects>(initial);
  const [retrying, setRetrying] = useState(false);

  async function retry() {
    if (retrying) return;
    setRetrying(true);
    const next = await loadProjects();
    setRetrying(false);
    if (next === null) navigate("/login");
    else setState(next);
  }

  if (state.kind === "failed") {
    return (
      <div className="grid justify-items-start gap-3">
        <p role="alert" className="text-sm text-destructive">
          프로젝트 목록을 불러오지 못했습니다
        </p>
        <Button type="button" variant="outline" aria-disabled={retrying || undefined} onClick={() => void retry()}>
          다시 시도
        </Button>
      </div>
    );
  }
  if (state.projects.length === 0) {
    return <p className="text-sm text-muted-foreground">아직 프로젝트가 없습니다</p>;
  }
  return (
    <ul aria-label="프로젝트 목록" className="grid gap-2">
      {state.projects.map((project) => (
        <li key={project.id} className="flex items-center justify-between gap-3 rounded-lg border px-4 py-3 text-sm">
          <span className="min-w-0 truncate font-medium">{project.name}</span>
          <span className="shrink-0 text-muted-foreground">{roleText(project.role)}</span>
        </li>
      ))}
    </ul>
  );
}
