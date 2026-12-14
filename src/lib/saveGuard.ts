import type { AppError } from "./ipc";

export type FlushResult = { ok: true } | { ok: false; error: AppError };

export type SaveGuard = {
  flush: () => Promise<FlushResult>;
  cancel: () => void;
  /** Why: 삭제가 실패하면 resume으로 다시 저장하므로 pause는 대기 데이터를 버리지 않는다 */
  pause: () => Promise<void>;
  resume: () => void;
  getPendingBody: () => string | null;
};

// Why: 편집기가 없으면 저장할 것이 없으므로 flush는 항상 성공한다.
const noopGuard: SaveGuard = {
  flush: async () => ({ ok: true }),
  cancel: () => {},
  pause: async () => {},
  resume: () => {},
  getPendingBody: () => null,
};

let current: SaveGuard = noopGuard;

export function registerSaveGuard(guard: SaveGuard): () => void {
  current = guard;
  return () => {
    if (current === guard) current = noopGuard;
  };
}

// Why: 편집기가 나중에 등록해도 같은 객체로 동작하도록 호출 시점의 guard에 위임한다.
const delegating: SaveGuard = {
  flush: () => current.flush(),
  cancel: () => current.cancel(),
  pause: () => current.pause(),
  resume: () => current.resume(),
  getPendingBody: () => current.getPendingBody(),
};

export function getSaveGuard(): SaveGuard {
  return delegating;
}

export function useSaveGuard(): SaveGuard {
  return delegating;
}
