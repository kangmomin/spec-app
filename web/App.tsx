import { useCallback, useEffect, useRef, useState } from "react";
import { LoginPage } from "./LoginPage";
import { ProjectsPage } from "./ProjectsPage";

export type Path = "/login" | "/projects";

const TITLES: Record<Path, string> = { "/login": "로그인 - spec-app", "/projects": "프로젝트 - spec-app" };

function pathOf(pathname: string): Path {
  return pathname === "/login" ? "/login" : "/projects";
}

// Why: 화면이 2개뿐이라 라우터 라이브러리를 쓰지 않는다. 뒤로 가기로 돌아올 화면이 없도록 주소는 바꿔치기만 한다.
export function App() {
  const [path, setPath] = useState<Path>(() => pathOf(window.location.pathname));
  const mainRef = useRef<HTMLElement>(null);
  const moved = useRef(false);

  const navigate = useCallback((to: Path) => {
    window.history.replaceState(null, "", to);
    moved.current = true;
    setPath(to);
  }, []);

  useEffect(() => {
    if (window.location.pathname !== path) window.history.replaceState(null, "", path);
  }, [path]);

  // Why: 화면이 바뀐 것을 화면 읽기 프로그램이 알 수 있게 새 화면의 제목으로 포커스를 옮긴다. 처음 열 때는 옮기지 않는다.
  useEffect(() => {
    document.title = TITLES[path];
    if (!moved.current) return;
    moved.current = false;
    mainRef.current?.querySelector<HTMLElement>("h1")?.focus();
  }, [path]);

  return (
    <main ref={mainRef} className="mx-auto grid max-w-2xl gap-6 px-6 py-12">
      {path === "/login" ? <LoginPage /> : <ProjectsPage navigate={navigate} />}
    </main>
  );
}
