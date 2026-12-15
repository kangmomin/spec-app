import type { Grant, Role, ServerLink } from "@/lib/ipc";

export type Access = "none" | "view" | "edit";

const RANK: Record<Access, number> = { none: 0, view: 1, edit: 2 };

function max(a: Access, b: Access): Access {
  return RANK[a] >= RANK[b] ? a : b;
}

/** Why: Rust `relpath::is_valid_segment`와 같다. `.` 시작·`\`·`:`·제어 문자를 막는다 */
function isValidSegment(seg: string): boolean {
  // eslint-disable-next-line no-control-regex
  return seg.length > 0 && !seg.startsWith(".") && !/[\\:\u0000-\u001f\u007f-\u009f]/.test(seg);
}

function isValidPath(path: string): boolean {
  return path === "" || path.split("/").every(isValidSegment);
}

function isSameOrUnder(path: string, base: string): boolean {
  return base === "" || path === base || path.startsWith(`${base}/`);
}

function roleAccess(role: Role | null): Access {
  if (role === null) return "none";
  return role === "viewer" ? "view" : "edit";
}

/** Why: Rust `spec_core::access::access`와 같은 규칙이다. 프로젝트 역할과 대상 자신·조상의 grant 중 가장 높은 것을 쓴다 */
export function access(role: Role | null, grants: Grant[], path: string): Access {
  if (!isValidPath(path)) return "none";
  let result = roleAccess(role);
  for (const grant of grants) {
    if (grant.type === "project" || grant.path === "" || !isValidPath(grant.path)) continue;
    if (isSameOrUnder(path, grant.path)) result = max(result, grant.relation === "editor" ? "edit" : "view");
  }
  return result;
}

/**
 * 링크 없음(null) → true / 읽는 중·읽지 못함(undefined) → false / revoked → false / 그 외 access() === "edit".
 */
export function canEdit(link: ServerLink | null | undefined, path: string): boolean {
  if (link === null) return true;
  if (link === undefined || link.state === "revoked") return false;
  return access(link.role, link.grants, path) === "edit";
}

/**
 * 연결된 프로젝트에서 `변경 기록`을 할 수 있는지. 어느 곳이든 편집할 수 있으면 기록할 수 있다.
 * [Assumption] 폴더·문서 단위 편집 권한만 있어도 기록할 수 있다고 본다. 서버가 거부하면 그 오류를 보인다.
 */
export function canRecord(link: ServerLink | null | undefined): boolean {
  if (link === null) return true;
  if (link === undefined || link.state === "revoked") return false;
  return roleAccess(link.role) === "edit" || link.grants.some((grant) => grant.relation === "editor");
}
