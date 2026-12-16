import { lazy, Suspense, useCallback, useEffect, useRef, useState } from "react";
import type { LeaveGuard } from "./DocsPage";
import { LinkPage } from "./LinkPage";
import { LoginPage } from "./LoginPage";
import { ProjectsPage } from "./ProjectsPage";
import { docsProjectId, linkToken, pathOf, shareProjectId, titleOf, type Path } from "./routes";
import { SharePage } from "./SharePage";

export type { Path };

// Why: 문서 화면은 Y·협업 편집기를 쓴다. 첫 화면 번들에 넣지 않고 그 화면을 열 때 받는다.
const DocsPage = lazy(() => import("./DocsPage").then((module) => ({ default: module.DocsPage })));

// Why: 화면이 적어 라우터 라이브러리를 쓰지 않는다. 목록 → 공유·권한·문서 이동만 기록에 남기고(뒤로 가기로 목록에 돌아옴),
// 그 밖의 이동(로그인으로 보내기 등)은 돌아올 화면이 없도록 주소를 바꿔치기한다.
export function App() {
  const [path, setPath] = useState<Path>(() => pathOf(window.location.pathname));
  const mainRef = useRef<HTMLElement>(null);
  const moved = useRef(false);
  const shownPath = useRef(path);
  const leaveGuard = useRef<LeaveGuard | null>(null);

  useEffect(() => {
    shownPath.current = path;
  }, [path]);

  const navigate = useCallback((to: Path, search = "") => {
    const url = `${to}${search}`;
    if (shareProjectId(to) !== null || docsProjectId(to) !== null) window.history.pushState(null, "", url);
    else window.history.replaceState(null, "", url);
    moved.current = true;
    setPath(to);
  }, []);

  const setLeaveGuard = useCallback((guard: LeaveGuard | null) => {
    leaveGuard.current = guard;
  }, []);

  useEffect(() => {
    const onPopState = () => {
      const next = pathOf(window.location.pathname);
      const target = `${window.location.pathname}${window.location.search}`;
      const go = () => {
        moved.current = true;
        setPath(next);
      };
      // Why: 문서 화면에 보내지 않은 변경이 있으면 떠나기 전에 묻는다. [이동]을 고르면 그때 옮긴다.
      // 문서 화면이 지금 칸의 주소를 되돌려 두므로 기록을 쌓지 않고 그 칸을 다시 바꾼다.
      const guarded =
        next !== shownPath.current &&
        leaveGuard.current?.(() => {
          window.history.replaceState(null, "", target);
          go();
        }, true);
      if (!guarded) go();
    };
    window.addEventListener("popstate", onPopState);
    return () => window.removeEventListener("popstate", onPopState);
  }, []);

  // Why: 경로만 비교하고 경로가 다를 때만 바꾼다. `?doc`·`?next`(search)는 그 화면이 다루므로 지우지 않는다.
  useEffect(() => {
    if (window.location.pathname === path) return;
    window.history.replaceState(null, "", path);
  }, [path]);

  // Why: 화면이 바뀐 것을 화면 읽기 프로그램이 알 수 있게 새 화면의 제목으로 포커스를 옮긴다. 처음 열 때는 옮기지 않는다.
  useEffect(() => {
    document.title = titleOf(path);
    if (!moved.current) return;
    moved.current = false;
    mainRef.current?.querySelector<HTMLElement>("h1")?.focus();
  }, [path]);

  const projectId = shareProjectId(path);
  const docsId = docsProjectId(path);
  const token = linkToken(path);
  // Why: 공유·권한 표는 열이 많아 다른 화면보다 넓게 둔다. 링크 화면은 왼쪽 목록과 본문을 나란히 둔다.
  // 문서 화면은 트리·본문·속성 3단이라 폭을 제한하지 않는다.
  const layout = docsId ? "w-full py-6" : `py-12 ${token ? "max-w-5xl" : projectId ? "max-w-3xl" : "max-w-2xl"}`;
  return (
    <main ref={mainRef} className={`mx-auto grid gap-6 px-6 ${layout}`}>
      {path === "/login" ? (
        <LoginPage />
      ) : token ? (
        // Why: 링크 방문자는 로그인하지 않는다. 계정 확인(/api/me)을 하는 화면을 거치지 않는다.
        <LinkPage key={token} token={token} />
      ) : projectId ? (
        <SharePage key={projectId} projectId={projectId} navigate={navigate} />
      ) : docsId ? (
        <Suspense
          fallback={
            <p role="status" className="text-sm text-muted-foreground">
              화면을 여는 중입니다
            </p>
          }
        >
          <DocsPage key={docsId} projectId={docsId} navigate={navigate} setLeaveGuard={setLeaveGuard} />
        </Suspense>
      ) : (
        <ProjectsPage navigate={navigate} />
      )}
    </main>
  );
}
