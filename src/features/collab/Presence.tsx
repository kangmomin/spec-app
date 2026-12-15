import type { PresenceUser } from "./useCollabDoc";

/** 같은 문서를 연 다른 사람의 이름 */
export function Presence({ users }: { users: PresenceUser[] }) {
  void users;
  return null;
}
