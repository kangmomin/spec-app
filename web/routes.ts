export type DocsPath = `/p/${string}`;
export type SharePath = `/p/${string}/share`;
export type LinkPath = `/s/${string}`;
export type Path = "/login" | "/projects" | DocsPath | SharePath | LinkPath;

// Why: 서버 프로젝트 id 형식(22자 base64url)과 같다. 다른 값은 서버에 보내지 않고 목록으로 돌린다.
const SHARE_PATH = /^\/p\/([A-Za-z0-9_-]{22})\/share$/;
const DOCS_PATH = /^\/p\/([A-Za-z0-9_-]{22})$/;
// Why: 서버 docId 형식과 같다. 다른 값은 문서로 보지 않는다.
const DOC_ID = /^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$/;
// Why: 서버가 로그인 뒤 돌아갈 곳으로 받는 주소와 같은 규칙이다. 다른 값은 보내지 않는다.
const NEXT = /^(\/projects|\/p\/[A-Za-z0-9_-]{22}(\/share)?(\?doc=[A-Za-z0-9][A-Za-z0-9_-]{0,63})?)$/;

export function sharePath(projectId: string): SharePath {
  return `/p/${projectId}/share`;
}

export function shareProjectId(path: string): string | null {
  return SHARE_PATH.exec(path)?.[1] ?? null;
}

export function docsPath(projectId: string): DocsPath {
  return `/p/${projectId}`;
}

export function docsProjectId(path: string): string | null {
  return DOCS_PATH.exec(path)?.[1] ?? null;
}

/** 문서 화면 주소. docId가 없으면 문서를 고르지 않은 화면이다 */
export function docUrl(projectId: string, docId: string | null): string {
  return docId === null ? docsPath(projectId) : `${docsPath(projectId)}?doc=${encodeURIComponent(docId)}`;
}

/** 주소의 `?doc` 값. 형식이 틀리면 null */
export function docParam(search: string): string | null {
  const value = new URLSearchParams(search).get("doc");
  return value !== null && DOC_ID.test(value) ? value : null;
}

/** 로그인 뒤 돌아올 주소. 받지 않는 값이면 null */
export function safeNext(value: string | null): string | null {
  return value !== null && NEXT.test(value) ? value : null;
}

/** 로그인 화면 주소의 search 부분 */
export function loginSearch(next: string): string {
  const safe = safeNext(next);
  return safe === null ? "" : `?next=${encodeURIComponent(safe)}`;
}

// Why: 서버 링크 토큰 형식(32바이트 → 43자 base64url)과 같다. 다른 값은 서버에 보내지 않고 목록으로 돌린다.
const LINK_PATH = /^\/s\/([A-Za-z0-9_-]{43})$/;

export function linkToken(path: string): string | null {
  return LINK_PATH.exec(path)?.[1] ?? null;
}

export function pathOf(pathname: string): Path {
  if (pathname === "/login") return "/login";
  if (shareProjectId(pathname) !== null) return pathname as SharePath;
  if (docsProjectId(pathname) !== null) return pathname as DocsPath;
  if (linkToken(pathname) !== null) return pathname as LinkPath;
  return "/projects";
}

export function titleOf(path: Path): string {
  if (path === "/login") return "로그인 - spec-app";
  if (path === "/projects") return "프로젝트 - spec-app";
  if (linkToken(path) !== null) return "공유 문서 — spec-app";
  if (docsProjectId(path) !== null) return "문서 — spec-app";
  return "공유·권한 — spec-app";
}
