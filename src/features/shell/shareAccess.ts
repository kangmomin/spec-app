import { isManager, type ManagerRole } from "@/features/share/roles";
import type { ServerLink } from "@/lib/ipc";

// Why: 회수된 링크는 역할 값이 남아 있어도 권한이 없다.
export function shareAccess(link: ServerLink | null | undefined): { projectId: string; role: ManagerRole } | null {
  if (!link || link.state === "revoked" || !isManager(link.role)) return null;
  return { projectId: link.projectId, role: link.role };
}
