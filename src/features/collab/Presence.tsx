import type { PresenceUser } from "./useCollabDoc";

/** 같은 문서를 연 다른 사람의 이름 */
export function Presence({ users, className = "px-6 text-sm text-muted-foreground" }: { users: PresenceUser[]; className?: string }) {
  if (users.length === 0) return null;
  // Why: 사람이 드나들 때마다 읽으면 입력을 방해한다. live region에 두지 않는다.
  return <p className={className}>함께 보는 사람: {users.map((user) => user.name).join(", ")}</p>;
}
