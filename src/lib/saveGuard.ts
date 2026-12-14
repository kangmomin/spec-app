import type { AppError } from "./ipc";

export type FlushResult = { ok: true } | { ok: false; error: AppError };

export type SaveGuard = {
  /** 대기 중인 저장을 즉시 실행하고 끝날 때까지 기다린다 */
  flush: () => Promise<FlushResult>;
  /** 대기 중인 저장을 버린다 */
  cancel: () => void;
  /** 저장 실행을 멈춘다. 실행 중인 저장이 끝날 때까지 기다린다. 대기 데이터는 유지한다 */
  pause: () => Promise<void>;
  resume: () => void;
  /** 저장하지 못한 본문. 없으면 null */
  getPendingBody: () => string | null;
};

// 편집기가 없을 때 쓰는 기본값. 저장할 것이 없으므로 flush는 항상 성공한다.
const noopGuard: SaveGuard = {
  flush: async () => ({ ok: true }),
  cancel: () => {},
  pause: async () => {},
  resume: () => {},
  getPendingBody: () => null,
};

let current: SaveGuard = noopGuard;

/** 편집기가 자신의 저장 제어를 등록한다. 반환값을 부르면 등록을 해제한다 */
export function registerSaveGuard(guard: SaveGuard): () => void {
  current = guard;
  return () => {
    if (current === guard) current = noopGuard;
  };
}

// 호출 시점의 guard를 쓰도록 위임 객체를 준다. 편집기가 나중에 등록해도 같은 객체로 동작한다.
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
