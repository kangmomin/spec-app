import { mockIPC } from "@tauri-apps/api/mocks";
import type { AppError, ErrorCode } from "@/lib/ipc";

type Args = Record<string, unknown>;
export type IpcHandler = (args: Args) => unknown;
export type IpcCall = { cmd: string; args: Args };

/**
 * Tauri 명령을 가짜로 바꾼다. 반환한 calls에 호출 기록이 쌓인다.
 * handlers에 없는 명령은 오류를 던진다(테스트가 빠뜨린 명령을 바로 찾기 위해).
 * 창·이벤트 등 내부 명령(plugin:*)은 무시한다.
 */
export function mockCommands(handlers: Record<string, IpcHandler>): { calls: IpcCall[] } {
  const calls: IpcCall[] = [];
  mockIPC((cmd, payload) => {
    const args = (payload ?? {}) as Args;
    if (cmd.startsWith("plugin:")) return null;
    calls.push({ cmd, args });
    const handler = handlers[cmd];
    if (!handler) throw new Error(`mockCommands: 처리기가 없는 명령입니다: ${cmd}`);
    return handler(args);
  });
  return { calls };
}

/** 명령 처리기 안에서 던지는 AppError를 만든다 */
export function appError(code: ErrorCode, message: string = code): AppError {
  return { code, message };
}

export function callsOf(calls: IpcCall[], cmd: string): IpcCall[] {
  return calls.filter((c) => c.cmd === cmd);
}
