import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import type { ProjectInfo, TreeNode } from "@/lib/ipc";
import { appError, callsOf, mockCommands } from "@/test/ipcMock";
import { renderWithClient } from "@/test/render";
import { CreateFolderDialog } from "./CreateFolderDialog";

const project: ProjectInfo = { path: "C:\\specs\\naesin", name: "내신인강", prefix: "NSI", docsRoot: "docs" };
const FORMAT_MESSAGE = "접두어는 영문 대문자 2~5자입니다";
const DUPLICATE_MESSAGE = "이미 사용 중인 접두어입니다";

// 프로젝트 접두어 NSI와 다른 폴더의 접두어 PAY를 이미 사용 중이다.
const usedPrefixes = new Set(["NSI", "PAY"]);

function renderDialog() {
  const ipc = mockCommands({
    get_project: () => project,
    get_tree: () => [],
    get_status: () => ({ changedDocs: [], hasChanges: false }),
    // Rust create_folder와 같은 규칙으로 거부한다.
    create_folder: ({ parentPath, name, prefix }): TreeNode => {
      if (!/^[A-Z]{2,5}$/.test(prefix as string)) throw appError("PREFIX_INVALID");
      if (usedPrefixes.has(prefix as string)) throw appError("PREFIX_DUPLICATE");
      const path = parentPath ? `${parentPath}/${name}` : (name as string);
      return { kind: "folder", name: name as string, path, prefix: prefix as string, id: null, title: null, metaError: false, children: [] };
    },
  });
  const onOpenChange = vi.fn<(open: boolean) => void>();
  const user = userEvent.setup();
  renderWithClient(<CreateFolderDialog open parentPath="" onOpenChange={onOpenChange} />);
  return { ...ipc, onOpenChange, user };
}

describe("CreateFolderDialog", () => {
  it("AC-03 이름과 접두어 ENR로 만들면 create_folder를 호출하고 대화 상자를 닫는다", async () => {
    const { user, calls, onOpenChange } = renderDialog();

    const dialog = await screen.findByRole("dialog", { name: "새 폴더" });
    await user.type(within(dialog).getByRole("textbox", { name: "폴더 이름" }), "수강");
    await user.type(within(dialog).getByRole("textbox", { name: "접두어" }), "ENR");
    await user.click(within(dialog).getByRole("button", { name: "만들기" }));

    await waitFor(() => expect(onOpenChange).toHaveBeenCalledWith(false));
    expect(callsOf(calls, "create_folder")).toEqual([
      { cmd: "create_folder", args: { parentPath: "", name: "수강", prefix: "ENR" } },
    ]);
  });

  it.each([
    { reason: "빈 값", prefix: "", message: FORMAT_MESSAGE },
    { reason: "소문자", prefix: "enr", message: FORMAT_MESSAGE },
    { reason: "1자", prefix: "E", message: FORMAT_MESSAGE },
    { reason: "6자", prefix: "ABCDEF", message: FORMAT_MESSAGE },
    { reason: "숫자 포함", prefix: "E1", message: FORMAT_MESSAGE },
    { reason: "다른 폴더와 같음", prefix: "PAY", message: DUPLICATE_MESSAGE },
  ])("EC-15 접두어가 $reason($prefix)이면 폴더를 만들지 않고 안내를 표시한다", async ({ prefix, message }) => {
    const { user, onOpenChange } = renderDialog();

    const dialog = await screen.findByRole("dialog", { name: "새 폴더" });
    await user.type(within(dialog).getByRole("textbox", { name: "폴더 이름" }), "수강");
    // user.type은 빈 문자열을 받지 않는다. 빈 값은 입력하지 않은 상태로 확인한다.
    if (prefix) await user.type(within(dialog).getByRole("textbox", { name: "접두어" }), prefix);
    await user.click(within(dialog).getByRole("button", { name: "만들기" }));

    expect(await within(dialog).findByText(message)).toBeInTheDocument();
    expect(onOpenChange).not.toHaveBeenCalledWith(false);
  });
});
