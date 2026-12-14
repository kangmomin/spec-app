import { mockIPC } from "@tauri-apps/api/mocks";
import type { AppError, ErrorCode } from "@/lib/ipc";

type Args = Record<string, unknown>;
export type IpcHandler = (args: Args) => unknown;
export type IpcCall = { cmd: string; args: Args };

type MockOptions = {
  /** Why: 켜면 `@tauri-apps/api/event`의 emit이 listen 처리기를 부른다. 기존 테스트의 동작을 바꾸지 않도록 기본은 끈다 */
  events?: boolean;
};

/** Why: handlers에 없는 명령은 오류를 던져서 테스트가 빠뜨린 명령을 바로 찾는다 */
export function mockCommands(handlers: Record<string, IpcHandler>, options: MockOptions = {}): { calls: IpcCall[] } {
  const calls: IpcCall[] = [];
  mockIPC(
    (cmd, payload) => {
      const args = (payload ?? {}) as Args;
      if (cmd.startsWith("plugin:")) return null;
      calls.push({ cmd, args });
      const handler = handlers[cmd];
      if (!handler) throw new Error(`mockCommands: 처리기가 없는 명령입니다: ${cmd}`);
      return handler(args);
    },
    { shouldMockEvents: options.events ?? false },
  );
  return { calls };
}

export function appError(code: ErrorCode, message: string = code): AppError {
  return { code, message };
}

export function callsOf(calls: IpcCall[], cmd: string): IpcCall[] {
  return calls.filter((c) => c.cmd === cmd);
}
