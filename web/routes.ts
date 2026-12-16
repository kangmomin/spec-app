export type SharePath = `/p/${string}/share`;
export type LinkPath = `/s/${string}`;
export type Path = "/login" | "/projects" | SharePath | LinkPath;

// Why: 서버 프로젝트 id 형식(22자 base64url)과 같다. 다른 값은 서버에 보내지 않고 목록으로 돌린다.
const SHARE_PATH = /^\/p\/([A-Za-z0-9_-]{22})\/share$/;

export function sharePath(projectId: string): SharePath {
  return `/p/${projectId}/share`;
}

export function shareProjectId(path: string): string | null {
  return SHARE_PATH.exec(path)?.[1] ?? null;
}

// Why: 서버 링크 토큰 형식(32바이트 → 43자 base64url)과 같다. 다른 값은 서버에 보내지 않고 목록으로 돌린다.
const LINK_PATH = /^\/s\/([A-Za-z0-9_-]{43})$/;

export function linkToken(path: string): string | null {
  return LINK_PATH.exec(path)?.[1] ?? null;
}

export function pathOf(pathname: string): Path {
  if (pathname === "/login") return "/login";
  if (shareProjectId(pathname) !== null) return pathname as SharePath;
  if (linkToken(pathname) !== null) return pathname as LinkPath;
  return "/projects";
}

export function titleOf(path: Path): string {
  if (path === "/login") return "로그인 - spec-app";
  if (path === "/projects") return "프로젝트 - spec-app";
  if (linkToken(path) !== null) return "공유 문서 — spec-app";
  return "공유·권한 — spec-app";
}
