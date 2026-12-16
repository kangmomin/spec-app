import { useSyncExternalStore } from "react";
import type { PresenceUser } from "./useCollabDoc";

// Why: 사이드바는 편집기 밖에 있다. 열린 문서를 함께 보는 사람을 편집기가 여기에 적고 사이드바가 읽는다.
let users: PresenceUser[] = [];
const listeners = new Set<() => void>();

export function setOpenDocPresence(next: PresenceUser[]) {
  if (next === users || (next.length === 0 && users.length === 0)) return;
  users = next;
  listeners.forEach((listener) => listener());
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

function snapshot(): PresenceUser[] {
  return users;
}

export function useOpenDocPresence(): PresenceUser[] {
  return useSyncExternalStore(subscribe, snapshot);
}
