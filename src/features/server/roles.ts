import { ROLE_LABEL } from "@/features/share/roles";
import type { Role } from "@/lib/ipc";

export { ROLE_LABEL };

/** Why: role이 null이면 프로젝트 전체가 아니라 폴더·문서 권한만 있다 */
export function projectRoleText(role: Role | null): string {
  return role === null ? "일부 문서" : ROLE_LABEL[role];
}
