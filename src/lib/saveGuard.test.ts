import { describe, expect, it } from "vitest";
import { getSaveGuard, registerSaveGuard, type SaveGuard } from "./saveGuard";

function fakeGuard(overrides: Partial<SaveGuard> = {}): SaveGuard {
  return {
    flush: async () => ({ ok: true }),
    cancel: () => {},
    pause: async () => {},
    resume: () => {},
    getPendingBody: () => null,
    ...overrides,
  };
}

describe("saveGuard", () => {
  it("등록이 없으면 flush는 성공하고 대기 본문은 없다", async () => {
    const guard = getSaveGuard();
    expect(await guard.flush()).toEqual({ ok: true });
    expect(guard.getPendingBody()).toBeNull();
  });

  it("등록한 guard로 호출을 넘긴다", async () => {
    const error = { code: "NOT_FOUND" as const, message: "없음" };
    const unregister = registerSaveGuard(
      fakeGuard({ flush: async () => ({ ok: false, error }), getPendingBody: () => "본문" }),
    );
    const guard = getSaveGuard();
    expect(await guard.flush()).toEqual({ ok: false, error });
    expect(guard.getPendingBody()).toBe("본문");
    unregister();
  });

  it("등록을 해제하면 기본값으로 돌아간다", async () => {
    const unregister = registerSaveGuard(fakeGuard({ getPendingBody: () => "본문" }));
    unregister();
    expect(getSaveGuard().getPendingBody()).toBeNull();
  });

  it("이전 guard의 해제 함수는 새 guard를 지우지 않는다", () => {
    const unregisterOld = registerSaveGuard(fakeGuard({ getPendingBody: () => "이전" }));
    const unregisterNew = registerSaveGuard(fakeGuard({ getPendingBody: () => "새" }));
    unregisterOld();
    expect(getSaveGuard().getPendingBody()).toBe("새");
    unregisterNew();
  });
});
