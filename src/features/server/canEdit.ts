import type { Grant, Role, ServerLink } from "@/lib/ipc";

export type Access = "none" | "view" | "edit";

// TODO(Green): Red 스텁이다. Rust `spec_core::access::access`와 같은 규칙(contract/access-cases.json)으로 판정한다.
export function access(_role: Role | null, _grants: Grant[], _path: string): Access {
  return "none";
}

/**
 * 링크 없음(null) → true / 읽는 중·읽지 못함(undefined) → false / revoked → false / 그 외 access() === "edit".
 * TODO(Green): Red 스텁이다.
 */
export function canEdit(_link: ServerLink | null | undefined, _path: string): boolean {
  return true;
}
