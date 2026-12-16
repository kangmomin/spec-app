import type { GrantType, Member, Role } from "@/lib/ipc";

export type ShareTarget = { type: GrantType; path: string };
export type ShareTargetOption = ShareTarget & { label: string };

export type ManifestEntry = { path: string; kind: "doc" | "file" | "dir"; docId?: string };
export type ServerManifest = { head: string; config: { docsRoot: string }; entries: ManifestEntry[] };

/** Why: 앱(IPC)과 웹(fetch)이 같은 화면을 쓰도록 데이터 접근을 어댑터로 나눈다. 실패는 ShareError로 던진다. */
export type ShareApi = {
  listMembers(): Promise<Member[]>;
  invite(email: string, role: Role, target: ShareTarget): Promise<Member[]>;
  remove(memberId: string): Promise<Member[]>;
  listTargets(): Promise<ServerManifest>;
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
