import {
  ShareError,
  type CreatedKey,
  type CreatedLink,
  type KeyExpiry,
  type KeyScope,
  type LinkExpiry,
  type LinkTarget,
  type ServerManifest,
  type ShareApi,
  type ShareKey,
  type ShareLink,
} from "@/features/share/types";

export type Me = { email: string; name: string };

// Why: 서버 응답 코드를 오류에 남긴다. 화면은 문구만 보이지만 개발자 도구에서 원인을 찾을 수 있다.
export class HttpError extends Error {
  readonly status: number;

  constructor(request: string, status: number) {
    super(`${request} 실패 (${status})`);
    this.name = "HttpError";
    this.status = status;
  }
}

// Why: 401은 실패가 아니라 로그아웃 상태다. null을 돌려주면 화면이 /login으로 보낸다. 그 밖의 실패는 거부한다.
export async function getMe(): Promise<Me | null> {
  const response = await fetch("/api/me", { credentials: "same-origin", headers: { Accept: "application/json" } });
  if (response.status === 401) return null;
  if (!response.ok) throw new HttpError("GET /api/me", response.status);
  return (await response.json()) as Me;
}

export async function logout(): Promise<void> {
  const response = await fetch("/auth/logout", { method: "POST", credentials: "same-origin" });
  if (!response.ok) throw new HttpError("POST /auth/logout", response.status);
}

export type ProjectRole = "owner" | "admin" | "editor" | "viewer";
// Why: 서버 `GET /api/projects` 응답(contract/http/projects_list.json)과 필드 이름이 같아야 한다. role이 null이면 일부 문서 권한만 있다.
export type Project = { id: string; name: string; role: ProjectRole | null; access: "full" | "partial" };

// Why: getMe와 같다. 401이면 null(로그아웃 상태), 그 밖의 실패는 거부한다.
export async function listProjects(): Promise<Project[] | null> {
  const response = await fetch("/api/projects", { credentials: "same-origin", headers: { Accept: "application/json" } });
  if (response.status === 401) return null;
  if (!response.ok) throw new HttpError("GET /api/projects", response.status);
  return (await response.json()) as Project[];
}

// Why: `@/lib/ipc`는 웹에서 가져오지 않는다. 공유·권한 화면이 쓰는 형식을 어댑터 형식에서 꺼낸다.
export type Member = Awaited<ReturnType<ShareApi["listMembers"]>>[number];
export type MemberRole = Parameters<ShareApi["invite"]>[1];
export type MemberTarget = Parameters<ShareApi["invite"]>[2];

const UNREACHABLE = "서버에 연결할 수 없습니다";

function errorBody(value: unknown): { code: string; message: string } | null {
  if (typeof value !== "object" || value === null) return null;
  const { code, message } = value as { code?: unknown; message?: unknown };
  if (typeof code !== "string") return null;
  return { code, message: typeof message === "string" ? message : code };
}

// Why: 화면은 앱(Rust)과 같은 코드를 본다. 서버의 BAD_REQUEST는 앱처럼 INVALID_INPUT으로 바꾼다.
// 본문이 없거나 JSON이 아니면 서버 앞단(프록시)의 오류이므로 연결 실패로 다룬다.
async function shareError(response: Response): Promise<ShareError> {
  if (response.status === 401) return new ShareError("UNAUTHENTICATED", "로그인이 필요합니다");
  let body: { code: string; message: string } | null;
  try {
    body = errorBody(await response.json());
  } catch {
    body = null;
  }
  if (body === null) return new ShareError("SERVER_UNREACHABLE", UNREACHABLE);
  return new ShareError(body.code === "BAD_REQUEST" ? "INVALID_INPUT" : body.code, body.message);
}

async function shareRequest<T>(method: "GET" | "POST" | "DELETE", url: string, body?: unknown): Promise<T> {
  const headers: Record<string, string> = { Accept: "application/json" };
  if (body !== undefined) headers["Content-Type"] = "application/json";
  let response: Response;
  try {
    response = await fetch(url, {
      method,
      credentials: "same-origin",
      headers,
      body: body === undefined ? undefined : JSON.stringify(body),
    });
  } catch {
    throw new ShareError("SERVER_UNREACHABLE", UNREACHABLE);
  }
  if (!response.ok) throw await shareError(response);
  try {
    return (await response.json()) as T;
  } catch {
    throw new ShareError("SERVER_UNREACHABLE", UNREACHABLE);
  }
}

function projectUrl(projectId: string): string {
  return `/api/projects/${encodeURIComponent(projectId)}`;
}

export function getManifest(projectId: string): Promise<ServerManifest> {
  return shareRequest("GET", `${projectUrl(projectId)}/manifest`);
}

export function listMembers(projectId: string): Promise<Member[]> {
  return shareRequest("GET", `${projectUrl(projectId)}/members`);
}

export function inviteMember(projectId: string, email: string, role: MemberRole, target: MemberTarget): Promise<Member[]> {
  return shareRequest("POST", `${projectUrl(projectId)}/members`, { email, role, target });
}

export function removeMember(projectId: string, memberId: string): Promise<Member[]> {
  return shareRequest("DELETE", `${projectUrl(projectId)}/members/${encodeURIComponent(memberId)}`);
}

export function listLinks(projectId: string): Promise<ShareLink[]> {
  return shareRequest("GET", `${projectUrl(projectId)}/links`);
}

export function createLink(projectId: string, target: LinkTarget, expires: LinkExpiry): Promise<CreatedLink> {
  return shareRequest("POST", `${projectUrl(projectId)}/links`, { target, expires });
}

export function revokeLink(projectId: string, linkId: string): Promise<ShareLink[]> {
  return shareRequest("DELETE", `${projectUrl(projectId)}/links/${encodeURIComponent(linkId)}`);
}

export function listKeys(projectId: string): Promise<ShareKey[]> {
  return shareRequest("GET", `${projectUrl(projectId)}/keys`);
}

export function createKey(projectId: string, name: string, scope: KeyScope, expires: KeyExpiry): Promise<CreatedKey> {
  return shareRequest("POST", `${projectUrl(projectId)}/keys`, { name, scope, expires });
}

export function revokeKey(projectId: string, keyId: string): Promise<ShareKey[]> {
  return shareRequest("DELETE", `${projectUrl(projectId)}/keys/${encodeURIComponent(keyId)}`);
}

export type SharedLink = {
  projectName: string;
  target: { type: "folder" | "doc"; name: string };
  recordedAt: string;
  docs: { docId: string; path: string; title: string }[];
};

export type SharedDoc = {
  docId: string;
  path: string;
  title: string;
  status: string;
  version: string | null;
  body: string;
  recordedAt: string;
};

// Why: 링크 방문자는 로그인하지 않는다. 세션 쿠키를 보내지 않고, 오류 문구에 토큰을 남기지 않는다.
async function publicRequest<T>(url: string, label: string): Promise<T> {
  let response: Response;
  try {
    response = await fetch(url, { credentials: "omit", headers: { Accept: "application/json" } });
  } catch {
    throw new HttpError(label, 0);
  }
  if (!response.ok) throw new HttpError(label, response.status);
  try {
    return (await response.json()) as T;
  } catch {
    throw new HttpError(label, 0);
  }
}

function sharedUrl(token: string): string {
  return `/api/s/${encodeURIComponent(token)}`;
}

export function getSharedLink(token: string): Promise<SharedLink> {
  return publicRequest(sharedUrl(token), "GET /api/s/***");
}

export function getSharedDoc(token: string, docId: string): Promise<SharedDoc> {
  return publicRequest(`${sharedUrl(token)}/docs/${encodeURIComponent(docId)}`, "GET /api/s/***/docs");
}

// Why: 서버 `GET /api/projects/{id}/tree` 응답(contract/http/tree.json)과 필드 이름이 같아야 한다. 권한 있는 문서만 온다.
export type TreeDoc = { docId: string; path: string; title: string; status: string };
export type ProjectTree = { head: string; docs: TreeDoc[] };

function treeUrl(projectId: string): string {
  return `${projectUrl(projectId)}/tree`;
}

// Why: 401·404는 화면이 다르게 다룬다(로그인, 권한 없음). 상태 코드를 HttpError에 남긴다.
export async function getTree(projectId: string): Promise<ProjectTree> {
  let response: Response;
  try {
    response = await fetch(treeUrl(projectId), { credentials: "same-origin", headers: { Accept: "application/json" } });
  } catch {
    throw new HttpError("GET /api/projects/{id}/tree", 0);
  }
  if (!response.ok) throw new HttpError("GET /api/projects/{id}/tree", response.status);
  try {
    return (await response.json()) as ProjectTree;
  } catch {
    throw new HttpError("GET /api/projects/{id}/tree", 0);
  }
}

/** 실시간 연결이 계속 실패할 때 원인을 찾는다. 네트워크 오류는 0 */
export async function treeStatus(projectId: string): Promise<number> {
  try {
    const response = await fetch(treeUrl(projectId), { credentials: "same-origin", headers: { Accept: "application/json" } });
    return response.status;
  } catch {
    return 0;
  }
}
