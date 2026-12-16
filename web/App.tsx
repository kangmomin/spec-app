import { useCallback, useEffect, useRef, useState } from "react";
import { LinkPage } from "./LinkPage";
import { LoginPage } from "./LoginPage";
import { ProjectsPage } from "./ProjectsPage";
import { linkToken, pathOf, shareProjectId, titleOf, type Path } from "./routes";
import { SharePage } from "./SharePage";

export type { Path };

// Why: 화면이 적어 라우터 라이브러리를 쓰지 않는다. 목록 → 공유·권한 이동만 기록에 남기고(뒤로 가기로 목록에 돌아옴),
// 그 밖의 이동(로그인으로 보내기 등)은 돌아올 화면이 없도록 주소를 바꿔치기한다.
export function App() {
  const [path, setPath] = useState<Path>(() => pathOf(window.location.pathname));
  const mainRef = useRef<HTMLElement>(null);
  const moved = useRef(false);

  const navigate = useCallback((to: Path) => {
    if (shareProjectId(to) !== null) window.history.pushState(null, "", to);
    else window.history.replaceState(null, "", to);
    moved.current = true;
    setPath(to);
  }, []);

  useEffect(() => {
    const onPopState = () => {
      moved.current = true;
      setPath(pathOf(window.location.pathname));
    };
    window.addEventListener("popstate", onPopState);
    return () => window.removeEventListener("popstate", onPopState);
  }, []);

  // Why: 경로만 비교하고 경로가 다를 때만 바꾼다. 링크 화면의 `?doc`(search)은 그 화면이 다루므로 지우지 않는다.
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
  const token = linkToken(path);
  // Why: 공유·권한 표는 열이 많아 다른 화면보다 넓게 둔다. 링크 화면은 왼쪽 목록과 본문을 나란히 둔다.
  const width = token ? "max-w-5xl" : projectId ? "max-w-3xl" : "max-w-2xl";
  return (
    <main ref={mainRef} className={`mx-auto grid gap-6 px-6 py-12 ${width}`}>
      {path === "/login" ? (
        <LoginPage />
      ) : token ? (
        // Why: 링크 방문자는 로그인하지 않는다. 계정 확인(/api/me)을 하는 화면을 거치지 않는다.
        <LinkPage key={token} token={token} />
      ) : projectId ? (
        <SharePage key={projectId} projectId={projectId} navigate={navigate} />
      ) : (
        <ProjectsPage navigate={navigate} />
      )}
    </main>
  );
}
