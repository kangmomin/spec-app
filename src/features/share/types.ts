import type { GrantType, Member, Role } from "@/lib/ipc";

export type ShareTarget = { type: GrantType; path: string };
export type ShareTargetOption = ShareTarget & { label: string };

export type ManifestEntry = { path: string; kind: "doc" | "file" | "dir"; docId?: string };
export type ServerManifest = { head: string; config: { docsRoot: string }; entries: ManifestEntry[] };

export type LinkTarget = { type: "folder" | "doc"; path: string };
export type LinkExpiry = "7d" | "30d" | "never";
export type ShareLink = {
  id: string;
  target: LinkTarget;
  createdAt: string;
  expiresAt: string | null;
  expired: boolean;
};
export type CreatedLink = { link: ShareLink; url: string };

export type KeyScope = "read" | "full";
export type KeyExpiry = "7d" | "30d" | "never";
export type ShareKey = {
  id: string;
  name: string;
  scope: KeyScope;
  createdAt: string;
  expiresAt: string | null;
  expired: boolean;
  lastUsedAt: string | null;
};
// Why: secret은 key 원문이고 만든 응답에만 있다. Query 캐시에 넣지 않고 화면 상태에만 둔다.
export type CreatedKey = { key: ShareKey; secret: string; mcpUrl: string };

/** Why: 앱(IPC)과 웹(fetch)이 같은 화면을 쓰도록 데이터 접근을 어댑터로 나눈다. 실패는 ShareError로 던진다. */
export type ShareApi = {
  listMembers(): Promise<Member[]>;
  invite(email: string, role: Role, target: ShareTarget): Promise<Member[]>;
  remove(memberId: string): Promise<Member[]>;
  listTargets(): Promise<ServerManifest>;
  listLinks(): Promise<ShareLink[]>;
  createLink(target: LinkTarget, expires: LinkExpiry): Promise<CreatedLink>;
  revokeLink(linkId: string): Promise<ShareLink[]>;
  listKeys(): Promise<ShareKey[]>;
  createKey(name: string, scope: KeyScope, expires: KeyExpiry): Promise<CreatedKey>;
  revokeKey(keyId: string): Promise<ShareKey[]>;
};

export class ShareError extends Error {
  constructor(
    readonly code: string,
    message: string,
  ) {
    super(message);
    this.name = "ShareError";
  }
}
