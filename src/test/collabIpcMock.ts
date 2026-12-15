import { vi } from "vitest";

/**
 * Why: collab 명령은 raw 바이너리·channel을 쓴다. 테스트는 ipc 함수 단위로 가짜 relay(`installRelay`)에 잇는다.
 * vi.mock 공장은 import보다 먼저 돈다. 이 파일은 `@/lib/ipc`를 import하지 않아야 순환하지 않는다.
 */
export async function collabIpcMock(importOriginal: () => Promise<unknown>) {
  const actual = (await importOriginal()) as typeof import("@/lib/ipc");
  return {
    ...actual,
    collabOpen: vi.fn(actual.collabOpen),
    collabPush: vi.fn(actual.collabPush),
    collabFlush: vi.fn(actual.collabFlush),
    collabClose: vi.fn(actual.collabClose),
  };
}
