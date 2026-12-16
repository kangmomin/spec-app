import type {
  CreatedKey,
  CreatedLink,
  KeyExpiry,
  KeyScope,
  LinkExpiry,
  LinkTarget,
  ServerManifest,
  ShareKey,
  ShareLink,
} from "@/features/share/types";
import { Channel, invoke } from "@tauri-apps/api/core";
import { decodeFrame, encodeFrame } from "@/features/collab/frame";
import type { DocStatus } from "./docStatus";

// Why: Rust serde 구조체와 필드 이름을 맞춘다. Rust는 없는 값을 null로 보내고 필드를 생략하지 않는다.

// Why: 웹 번들도 상태 값을 쓴다. IPC를 끌어오지 않는 순수 모듈에 두고, 기존 import가 깨지지 않게 다시 내보낸다.
export { DOC_STATUSES, type DocStatus } from "./docStatus";

export type ProjectInfo = { path: string; name: string; prefix: string; docsRoot: string };
export type RecentProject = { path: string; name: string; openedAt: string };

export type DocMeta = {
  id: string;
  title: string;
  status: DocStatus;
  version: string;
  features: string[];
  related: string[];
  qa: string[];
};

export type DocFile = {
  path: string;
  meta: DocMeta | null;
  /** Why: Rust는 metaError가 null이면 front matter를 뺀 본문을, 아니면 파일 원문 전체를 보낸다 */
  body: string;
  metaError: string | null;
  /** Why: 파일 바이트의 SHA-256이다. writeDoc의 baseHash로 돌려보내야 Rust가 다른 프로그램의 변경을 찾는다 */
  hash: string;
};

export type TreeNode = {
  kind: "folder" | "doc";
  name: string;
  path: string;
  prefix: string | null;
  id: string | null;
  title: string | null;
  metaError: boolean;
  children: TreeNode[] | null;
};

export type StatusInfo = { changedDocs: string[]; hasChanges: boolean };
/** Why: 서버 기록에서 너무 커서 빠진 문서. 로컬 기록에는 없다 */
export type RecordSkipped = { path: string; code: ErrorCode };
export type RecordInfo = { commitId: string; fileCount: number; skipped?: RecordSkipped[] };
export type Author = { name: string; email: string };
export type CreatedDoc = { path: string; meta: DocMeta };
export type WriteResult = { hash: string; written: boolean };
/** Why: url은 꺼져 있어도 저장된 포트로 채워진다. 포트를 쓸 수 없으면 enabled는 true, running은 false, error에 문구가 있다 */
export type McpStatus = { enabled: boolean; running: boolean; port: number; url: string; error: string | null };
export type RemoteScope = "read" | "full";
// Why: 시각은 RFC 3339 UTC이다. 화면에서 사용자의 지역 시간으로 바꾼다.
export type AccessKeyInfo = { id: string; name: string; scope: RemoteScope; createdAt: string; lastUsedAt: string | null };
// Why: 시작하지 못하면 enabled는 true, running은 false, error에 문구가 있다. connections는 인증된 연결 수이다.
export type RemoteStatus = {
  enabled: boolean;
  running: boolean;
  endpointId: string | null;
  error: string | null;
  keys: AccessKeyInfo[];
  connections: number;
};
// Why: connectionString에는 access key 원문이 있다. Query 캐시와 저장소에 넣지 않고 화면 상태에만 둔다.
export type CreatedAccessKey = { key: AccessKeyInfo; connectionString: string };

// Why: 서버 세션 토큰은 Rust에만 둔다. 화면은 로그인 여부와 이메일·이름만 받는다.
export type AccountStatus = {
  serverUrl: string;
  signedIn: boolean;
  email: string | null;
  name: string | null;
  loginPending: boolean;
  reachable: boolean;
};

export type Role = "owner" | "admin" | "editor" | "viewer";
export type GrantType = "project" | "folder" | "doc";
export type Grant = { type: GrantType; path: string; relation: "editor" | "viewer" };
export type ServerLinkState = "fresh" | "stale" | "revoked";
export type ServerLink = { serverUrl: string; projectId: string; role: Role | null; grants: Grant[]; state: ServerLinkState };
export type ServerProject = { id: string; name: string; role: Role | null; access: "full" | "partial" };
export type Member = {
  id: string;
  email: string;
  name: string | null;
  role: Role;
  target: { type: GrantType; path: string };
  pending: boolean;
  isMe: boolean;
};

export type ErrorCode =
  | "NOT_A_PROJECT"
  | "CONFIG_INVALID"
  | "PATH_NOT_EMPTY"
  | "PREFIX_INVALID"
  | "PREFIX_DUPLICATE"
  | "NAME_INVALID"
  | "PATH_EXISTS"
  | "NOT_FOUND"
  | "PATH_OUTSIDE_PROJECT"
  | "FRONTMATTER_INVALID"
  | "CONFLICT"
  | "NO_CHANGES"
  | "REASON_EMPTY"
  | "AUTHOR_MISSING"
  | "AUTHOR_INVALID"
  | "IO"
  | "SERVER_URL_INVALID"
  | "SERVER_UNREACHABLE"
  | "LOGIN_IN_PROGRESS"
  | "LOGIN_CANCELLED"
  | "LOGIN_TIMEOUT"
  | "LOGIN_DENIED"
  | "LOGIN_FAILED"
  | "EMAIL_NOT_VERIFIED"
  | "RATE_LIMITED"
  | "OPEN_BROWSER_FAILED"
  | "NOT_SIGNED_IN"
  | "FORBIDDEN"
  | "QUOTA"
  | "TOO_LARGE"
  | "ALREADY_UPLOADED"
  | "UNRECORDED_CHANGES"
  | "OWNER_REQUIRED"
  | "INVALID_INPUT"
  | "SYNC_REQUIRED"
  | "UNSUPPORTED";

export type AppError = { code: ErrorCode; message: string };

export type SyncState = "off" | "connecting" | "on" | "offline" | "signedOut" | "revoked" | "disabled";
/** Why: `disabled`는 서버가 실시간 편집을 끈 상태다. 화면은 offline과 같게 보인다 */
export type SyncStatus = { enabled: boolean; state: SyncState; pendingPaths: string[] };

/** 공동 편집기로 편집할 수 없는 이유 */
export type CollabReason = "unsupported" | "metaError" | "noLocalState" | "connecting" | "viewer" | "notInManifest" | "tooLarge";
/** Why: update는 Y 문서 전체 상태(yrs v1 update)다. Rust가 raw 바이너리로 보내므로 ipc 쪽에서 풀어 넣는다 */
export type CollabOpenResult = {
  session: string;
  docId: string;
  gen: string;
  path: string;
  title: string;
  editable: boolean;
  reason?: CollabReason;
  update: Uint8Array;
};

export type SyncNotice = {
  kind: "merged" | "removed" | "backedUp";
  reason?: "revoked" | "hidden" | "deleted";
  count: number;
  /** 백업을 둔 폴더 */
  dir?: string;
};

export type DocMove = { from: string; to: string };
/** Why: Rust는 무엇이 바뀌었는지 모르면 paths를 빈 배열로 보낸다. 이름 변경·이동은 moves에도 넣는다 */
export type DocsChangedPayload = { paths: string[]; moves?: DocMove[] };

export function toAppError(e: unknown): AppError {
  if (typeof e === "object" && e !== null && "code" in e && "message" in e) {
    return e as AppError;
  }
  return { code: "IO", message: e instanceof Error ? e.message : String(e) };
}

export const getProject = () => invoke<ProjectInfo | null>("get_project");
export const createProject = (path: string, name: string, prefix: string, author: Author | null) =>
  invoke<ProjectInfo>("create_project", { path, name, prefix, author });
export const openProject = (path: string) => invoke<ProjectInfo>("open_project", { path });
export const getRecentProjects = () => invoke<RecentProject[]>("get_recent_projects");
export const removeRecentProject = (path: string) => invoke<RecentProject[]>("remove_recent_project", { path });

export const getTree = () => invoke<TreeNode[]>("get_tree");
export const createFolder = (parentPath: string, name: string, prefix: string) =>
  invoke<TreeNode>("create_folder", { parentPath, name, prefix });
export const createDoc = (folderPath: string, title: string) =>
  invoke<CreatedDoc>("create_doc", { folderPath, title });
export const readDoc = (path: string) => invoke<DocFile>("read_doc", { path });
export const writeDoc = (path: string, meta: DocMeta, body: string, baseHash: string) =>
  invoke<WriteResult>("write_doc", { path, meta, body, baseHash });
export const renameEntry = (path: string, newName: string) =>
  invoke<string>("rename_entry", { path, newName });
export const moveDoc = (path: string, targetFolderPath: string) =>
  invoke<string>("move_doc", { path, targetFolderPath });
export const deleteEntry = (path: string) => invoke<void>("delete_entry", { path });

export const getStatus = () => invoke<StatusInfo>("get_status");
export const recordChanges = (reason: string) => invoke<RecordInfo>("record_changes", { reason });
export const getAuthor = () => invoke<Author | null>("get_author");
export const setAuthor = (name: string, email: string) => invoke<void>("set_author", { name, email });

export const updateEnabled = () => invoke<boolean>("update_enabled");

export const getMcpStatus = () => invoke<McpStatus>("get_mcp_status");
/** Why: port가 null이면 Rust가 저장된 포트를 그대로 쓴다 */
export const setMcpEnabled = (enabled: boolean, port: number | null = null) =>
  invoke<McpStatus>("set_mcp_enabled", { enabled, port });

export const getRemoteStatus = () => invoke<RemoteStatus>("get_remote_status");
export const setRemoteEnabled = (enabled: boolean) => invoke<RemoteStatus>("set_remote_enabled", { enabled });
export const createAccessKey = (name: string, scope: RemoteScope) =>
  invoke<CreatedAccessKey>("create_access_key", { name, scope });
export const deleteAccessKey = (id: string) => invoke<RemoteStatus>("delete_access_key", { id });

// Why: login·cancel_login·logout·set_server_url이 끝나면 Rust가 보낸다. get_account_status는 보내지 않는다.
export const ACCOUNT_CHANGED_EVENT = "account-changed";
export const getAccountStatus = () => invoke<AccountStatus>("get_account_status");
export const setServerUrl = (url: string) => invoke<AccountStatus>("set_server_url", { url });
/** Why: 브라우저 로그인이 끝날 때(최대 10분)까지 기다린다. 실패는 ErrorCode로 거부한다 */
export const login = () => invoke<AccountStatus>("login");
export const cancelLogin = () => invoke<AccountStatus>("cancel_login");
export const logout = () => invoke<AccountStatus>("logout");

// Why: 서버 프로젝트 명령이다. 링크는 `.spec/server.json`에서 읽고, 요청은 Rust가 링크 주소와 계정 토큰으로 보낸다.
export const getServerLink = () => invoke<ServerLink | null>("get_server_link");
export const refreshServerLink = () => invoke<ServerLink | null>("refresh_server_link");
export const listServerProjects = () => invoke<ServerProject[]>("list_server_projects");
export const uploadProject = () => invoke<ServerLink>("upload_project");
export const downloadProject = (projectId: string, path: string) =>
  invoke<ProjectInfo>("download_project", { projectId, path });
export const listMembers = () => invoke<Member[]>("list_members");
export const inviteMember = (email: string, role: Role, target: { type: GrantType; path: string }) =>
  invoke<Member[]>("invite_member", { email, role, target });
export const getServerManifest = () => invoke<ServerManifest>("get_server_manifest");
export const listShareLinks = () => invoke<ShareLink[]>("list_share_links");
export const createShareLink = (target: LinkTarget, expires: LinkExpiry) =>
  invoke<CreatedLink>("create_share_link", { target, expires });
export const revokeShareLink = (linkId: string) => invoke<ShareLink[]>("revoke_share_link", { linkId });
export const listShareKeys = () => invoke<ShareKey[]>("list_share_keys");
export const createShareKey = (name: string, scope: KeyScope, expires: KeyExpiry) =>
  invoke<CreatedKey>("create_share_key", { name, scope, expires });
export const revokeShareKey = (keyId: string) => invoke<ShareKey[]>("revoke_share_key", { keyId });
export const setMemberRole = (memberId: string, role: Role) => invoke<Member[]>("set_member_role", { memberId, role });
export const removeMember = (memberId: string) => invoke<Member[]>("remove_member", { memberId });

// Why: 연결된 프로젝트의 실시간 편집 명령이다. 서버 연결·토큰·로컬 Y 저장은 Rust가 맡고 화면은 세션 단위로 주고받는다.
export const SYNC_STATUS_EVENT = "sync-status";
export const SYNC_NOTICE_EVENT = "sync-notice";
export const SERVER_LINK_CHANGED_EVENT = "server-link-changed";
export const RECORDS_CHANGED_EVENT = "records-changed";

/** 연결된 프로젝트가 아니면 null */
export const getSyncStatus = () => invoke<SyncStatus | null>("get_sync_status");
export const setSync = (enabled: boolean) => invoke<void>("set_sync", { enabled });
/** Why: onMessage는 세션 channel의 raw 프레임(ArrayBuffer)을 받는다. 응답의 raw 바이너리는 여기서 풀어 넣는다 */
export async function collabOpen(
  path: string,
  docId: string | null,
  onMessage: (message: ArrayBuffer) => void,
): Promise<CollabOpenResult> {
  const channel = new Channel<unknown>((message) => onMessage(toArrayBuffer(message)));
  const raw = await invoke<unknown>("collab_open", { path, docId, channel });
  const frame = decodeFrame(toArrayBuffer(raw));
  return { ...(frame.json as Omit<CollabOpenResult, "update">), update: frame.bin };
}
/** Why: raw body는 프레임(`update`) 1개다. JSON 칸에 {session, seq}, bin 칸에 편집기 update */
export async function collabPush(session: string, seq: number, update: Uint8Array): Promise<void> {
  const body = encodeFrame({ kind: "update", docId: "", json: { session, seq }, bin: update, sv: new Uint8Array() });
  await invoke<void>("collab_push", body);
}
export const collabFlush = (session: string) => invoke<void>("collab_flush", { session });
export const collabClose = (session: string) => invoke<void>("collab_close", { session });

// Why: raw 응답은 보통 ArrayBuffer로 오지만, 작은 값은 typed array·숫자 배열로 올 수 있다.
function toArrayBuffer(value: unknown): ArrayBuffer {
  if (value instanceof ArrayBuffer) return value;
  if (ArrayBuffer.isView(value)) return new Uint8Array(value.buffer, value.byteOffset, value.byteLength).slice().buffer;
  if (Array.isArray(value)) return Uint8Array.from(value as number[]).buffer;
  throw new Error("서버 응답을 읽을 수 없습니다");
}
