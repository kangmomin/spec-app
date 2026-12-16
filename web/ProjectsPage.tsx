import { useEffect, useId, useRef, useState, type MouseEvent } from "react";
import { Button } from "@/components/ui/button";
import { ROLE_LABEL } from "@/features/share/roles";
import { getMe, listProjects, logout, type Me, type Project, type ProjectRole } from "./api";
import { docsPath, sharePath, type Path } from "./routes";

type ProjectsPageProps = { navigate: (path: Path) => void };

type Account = { kind: "loading" } | { kind: "ready"; me: Me; projects: Projects } | { kind: "failed" };

export function ProjectsPage({ navigate }: ProjectsPageProps) {
  const [account, setAccount] = useState<Account>({ kind: "loading" });
  const [attempt, setAttempt] = useState(0);
  const [retrying, setRetrying] = useState(false);
  const [busy, setBusy] = useState(false);
  const [logoutFailed, setLogoutFailed] = useState(false);
  const [listRetrying, setListRetrying] = useState(false);
  const headingRef = useRef<HTMLHeadingElement>(null);
  // Why: 다시 시도가 성공하면 버튼이 사라진다. 포커스를 제목으로 옮긴다.
  const focusAfterRetry = useRef(false);

  useEffect(() => {
    if (account.kind !== "ready" || !focusAfterRetry.current) return;
    focusAfterRetry.current = false;
    headingRef.current?.focus();
  }, [account]);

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
    focusAfterRetry.current = true;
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
        <h1 ref={headingRef} tabIndex={-1} className="font-heading text-2xl font-semibold outline-none">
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
        {account.kind === "loading" || retrying
          ? "계정을 확인하는 중입니다"
          : listRetrying
            ? "프로젝트 목록을 다시 읽는 중입니다"
            : ""}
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
          <ProjectList
            initial={account.projects}
            navigate={navigate}
            retrying={listRetrying}
            setRetrying={setListRetrying}
            onLoaded={() => headingRef.current?.focus()}
          />
        </>
      )}
    </div>
  );
}

// Why: role이 null이면 프로젝트 전체가 아니라 폴더·문서 권한만 있다.
function roleText(role: ProjectRole | null): string {
  return role === null ? "일부 문서" : ROLE_LABEL[role];
}

// Why: 새 탭·새 창으로 여는 클릭(수정 키, 가운데 버튼)은 브라우저에 맡긴다. 일반 왼쪽 클릭만 화면 안에서 옮긴다.
function plainLeftClick(event: MouseEvent): boolean {
  return event.button === 0 && !event.metaKey && !event.ctrlKey && !event.shiftKey && !event.altKey;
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

type ProjectListProps = {
  initial: Projects;
  navigate: (path: Path) => void;
  retrying: boolean;
  setRetrying: (retrying: boolean) => void;
  onLoaded: () => void;
};

function ProjectList({ initial, navigate, retrying, setRetrying, onLoaded }: ProjectListProps) {
  const id = useId();
  const [state, setState] = useState<Projects>(initial);

  async function retry() {
    if (retrying) return;
    setRetrying(true);
    const next = await loadProjects();
    setRetrying(false);
    if (next === null) {
      navigate("/login");
      return;
    }
    setState(next);
    if (next.kind === "ready") onLoaded();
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
    return <p className="text-sm text-muted-foreground">프로젝트를 올리거나 초대를 기다리십시오</p>;
  }
  return (
    <ul aria-label="프로젝트 목록" className="grid gap-2">
      {state.projects.map((project) => {
        const nameId = `${id}-${project.id}`;
        const href = sharePath(project.id);
        const docsHref = docsPath(project.id);
        return (
          <li key={project.id} className="flex items-center justify-between gap-3 rounded-lg border px-4 py-3 text-sm">
            <span id={nameId} className="min-w-0 truncate font-medium">
              {project.name}
            </span>
            <span className="flex shrink-0 items-center gap-3">
              <span className="text-muted-foreground">{roleText(project.role)}</span>
              {/* Why: 행마다 같은 링크 이름이다. 어느 프로젝트인지 이름 칸으로 설명한다. */}
              <a
                href={docsHref}
                aria-describedby={nameId}
                className="underline underline-offset-4"
                onClick={(event) => {
                  if (!plainLeftClick(event)) return;
                  event.preventDefault();
                  navigate(docsHref);
                }}
              >
                열기
              </a>
              {(project.role === "owner" || project.role === "admin") && (
                // Why: 행마다 같은 링크 이름이다. 어느 프로젝트인지 이름 칸으로 설명한다.
                <a
                  href={href}
                  aria-describedby={nameId}
                  className="underline underline-offset-4"
                  onClick={(event) => {
                    if (!plainLeftClick(event)) return;
                    event.preventDefault();
                    navigate(href);
                  }}
                >
                  공유·권한
                </a>
              )}
            </span>
          </li>
        );
      })}
    </ul>
  );
}
