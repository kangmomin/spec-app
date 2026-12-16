import type { GrantType, Member, Role } from "@/lib/ipc";

export const ROLE_LABEL: Record<Role, string> = { owner: "소유자", admin: "관리자", editor: "편집자", viewer: "열람자" };

export type ManagerRole = "owner" | "admin";

export function isManager(role: Role | null | undefined): role is ManagerRole {
  return role === "owner" || role === "admin";
}

// Why: 서버 규칙과 같다. 폴더·문서에는 관리자를 줄 수 없고, 관리자는 관리자를 줄 수 없다.
export function allowedRoles(myRole: ManagerRole, targetType: GrantType): Role[] {
  return myRole === "owner" && targetType === "project" ? ["admin", "editor", "viewer"] : ["editor", "viewer"];
}

export const LOCK_OWNER = "소유자는 바꿀 수 없습니다";
export const LOCK_ADMIN = "관리자는 소유자만 바꿀 수 있습니다";

// Why: 서버는 행이 아니라 사람의 프로젝트 역할로 판정한다. 관리자의 폴더 행과 내 행도 관리자가 바꿀 수 없다.
export function rowLock(myRole: ManagerRole, row: Member, members: Member[]): string | null {
  if (row.role === "owner") return LOCK_OWNER;
  if (myRole !== "admin") return null;
  const email = row.email.toLowerCase();
  // Why: 같은 사람의 프로젝트 행이 여러 개일 수 있다. 서버처럼 가장 높은 역할로 판정한다.
  const projectRoles = members.filter((m) => m.target.type === "project" && m.email.toLowerCase() === email);
  return projectRoles.some((m) => isManager(m.role)) ? LOCK_ADMIN : null;
}
