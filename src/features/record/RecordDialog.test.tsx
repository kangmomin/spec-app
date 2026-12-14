import { screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Author, ProjectInfo, StatusInfo } from "@/lib/ipc";
import { registerSaveGuard, type FlushResult, type SaveGuard } from "@/lib/saveGuard";
import { appError, callsOf, mockCommands, type IpcHandler } from "@/test/ipcMock";
import { renderWithClient } from "@/test/render";
import { RecordDialog } from "./RecordDialog";

const project: ProjectInfo = { path: "C:\\specs\\naesin", name: "내신인강", prefix: "NSI", docsRoot: "docs" };
const changed: StatusInfo = { changedDocs: ["수강/수강권.md"], hasChanges: true };
const author: Author = { name: "김기획", email: "planner@example.com" };
const REASON = "유예 기간 14일로 변경";

let unregister: (() => void) | null = null;

afterEach(() => {
  unregister?.();
  unregister = null;
});

function installFakeGuard(log: string[]): SaveGuard {
  const guard: SaveGuard = {
    flush: vi.fn(async (): Promise<FlushResult> => {
      log.push("flush");
      return { ok: true };
    }),
    cancel: vi.fn(),
    pause: vi.fn(async () => {}),
    resume: vi.fn(),
    getPendingBody: vi.fn(() => null),
  };
  unregister = registerSaveGuard(guard);
  return guard;
}

function renderDialog(overrides: Record<string, IpcHandler> = {}) {
  const ipc = mockCommands({
    get_project: () => project,
    get_status: () => changed,
    get_author: () => author,
    record_changes: () => ({ commitId: "c0ffee", fileCount: 1 }),
    set_author: () => null,
    ...overrides,
  });
  const onOpenChange = vi.fn<(open: boolean) => void>();
  const user = userEvent.setup();
  renderWithClient(<RecordDialog open onOpenChange={onOpenChange} />);
  return { ...ipc, onOpenChange, user };
}

describe("RecordDialog", () => {
  it("AC-08 사유를 입력하고 기록을 누르면 record_changes를 사유로 호출하고 대화 상자를 닫는다", async () => {
    const { user, calls, onOpenChange } = renderDialog();

    await user.type(await screen.findByRole("textbox", { name: "변경 사유" }), REASON);
    await user.click(screen.getByRole("button", { name: "기록" }));

    await waitFor(() => expect(callsOf(calls, "record_changes")).toHaveLength(1));
    expect(callsOf(calls, "record_changes")[0].args).toEqual({ reason: REASON });
    await waitFor(() => expect(onOpenChange).toHaveBeenCalledWith(false));
  });

  it("AC-08 기록하기 전에 자동 저장을 flush 한다", async () => {
    const log: string[] = [];
    installFakeGuard(log);
    const { user } = renderDialog({
      record_changes: () => {
        log.push("record_changes");
        return { commitId: "c0ffee", fileCount: 1 };
      },
    });

    await user.type(await screen.findByRole("textbox", { name: "변경 사유" }), REASON);
    await user.click(screen.getByRole("button", { name: "기록" }));

    await waitFor(() => expect(log).toContain("record_changes"));
    expect(log.slice(-2)).toEqual(["flush", "record_changes"]);
  });

  it.each([
    { label: "빈 값", input: "" },
    { label: "공백뿐", input: "   " },
  ])("EC-05 변경 사유가 $label 이면 기록 버튼이 비활성이고 안내를 표시한다", async ({ input }) => {
    const { user, calls } = renderDialog();

    const reason = await screen.findByRole("textbox", { name: "변경 사유" });
    // user.type은 빈 문자열을 받지 않는다. 빈 값은 입력하지 않은 상태로 확인한다.
    if (input) await user.type(reason, input);

    expect(screen.getByRole("button", { name: "기록" })).toBeDisabled();
    expect(screen.getByText("변경 사유를 입력하십시오")).toBeInTheDocument();
    expect(callsOf(calls, "record_changes")).toHaveLength(0);
  });

  it("EC-21 작성자가 없으면 이름·이메일을 입력받아 저장하고, 입력한 사유로 기록을 다시 실행한다", async () => {
    let savedAuthor: Author | null = null;
    const { user, calls, onOpenChange } = renderDialog({
      get_author: () => savedAuthor,
      set_author: ({ name, email }) => {
        savedAuthor = { name: name as string, email: email as string };
        return null;
      },
      record_changes: () => {
        if (!savedAuthor) throw appError("AUTHOR_MISSING");
        return { commitId: "c0ffee", fileCount: 1 };
      },
    });

    await user.type(await screen.findByRole("textbox", { name: "변경 사유" }), REASON);
    await user.click(screen.getByRole("button", { name: "기록" }));

    expect(await screen.findByText("작성자 이름과 이메일을 입력하십시오")).toBeInTheDocument();
    await user.type(screen.getByRole("textbox", { name: "작성자 이름" }), author.name);
    await user.type(screen.getByRole("textbox", { name: "작성자 이메일" }), author.email);
    await user.click(screen.getByRole("button", { name: "저장" }));

    await waitFor(() => expect(onOpenChange).toHaveBeenCalledWith(false));
    expect(callsOf(calls, "set_author")).toEqual([{ cmd: "set_author", args: { name: author.name, email: author.email } }]);
    const order = calls.map((c) => c.cmd);
    expect(order.lastIndexOf("record_changes")).toBeGreaterThan(order.indexOf("set_author"));
    expect(callsOf(calls, "record_changes").at(-1)?.args).toEqual({ reason: REASON });
  });
});
