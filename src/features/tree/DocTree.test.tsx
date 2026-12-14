import { screen, waitFor, within } from "@testing-library/react";
import userEvent, { type UserEvent } from "@testing-library/user-event";
import type { ReactNode } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { CurrentDocValue } from "@/features/shell/CurrentDocContext";
import type { ProjectInfo, TreeNode } from "@/lib/ipc";
import { registerSaveGuard } from "@/lib/saveGuard";
import { appError, callsOf, mockCommands, type IpcHandler } from "@/test/ipcMock";
import { renderWithClient } from "@/test/render";
import { DocTree } from "./DocTree";

// 현재 문서 상태는 셸(U4)의 것이다. 트리 테스트는 셸 구현에 의존하지 않도록 가짜를 쓴다.
const current = vi.hoisted(() => ({
  path: null as string | null,
  openDoc: vi.fn<CurrentDocValue["openDoc"]>(async () => {}),
  replacePath: vi.fn<CurrentDocValue["replacePath"]>(() => {}),
  closeDoc: vi.fn<CurrentDocValue["closeDoc"]>(() => {}),
}));

vi.mock("@/features/shell/CurrentDocContext", () => ({
  useCurrentDoc: (): CurrentDocValue => current,
  CurrentDocProvider: ({ children }: { children: ReactNode }) => children,
}));

const project: ProjectInfo = { path: "C:\\specs\\naesin", name: "내신인강", prefix: "NSI", docsRoot: "docs" };
const OPEN_DOC = "개요.md";

function folderNode(path: string, prefix: string): TreeNode {
  return { kind: "folder", name: path, path, prefix, id: null, title: null, metaError: false, children: [] };
}

const tree: TreeNode[] = [
  folderNode("결제", "PAY"),
  folderNode("수강", "ENR"),
  { kind: "doc", name: "개요.md", path: OPEN_DOC, prefix: null, id: "NSI-001", title: "개요", metaError: false, children: null },
  { kind: "doc", name: "깨진.md", path: "깨진.md", prefix: null, id: null, title: null, metaError: true, children: null },
];

let unregister: (() => void) | null = null;

beforeEach(() => {
  current.path = OPEN_DOC;
  current.openDoc.mockClear();
  current.replacePath.mockClear();
  current.closeDoc.mockClear();
});

afterEach(() => {
  unregister?.();
  unregister = null;
});

function installFakeGuard(log: string[]) {
  const guard = {
    flush: vi.fn(async () => {
      log.push("flush");
      return { ok: true } as const;
    }),
    cancel: vi.fn(() => {
      log.push("cancel");
    }),
    pause: vi.fn(async () => {
      log.push("pause");
    }),
    resume: vi.fn(() => {
      log.push("resume");
    }),
    getPendingBody: vi.fn(() => null),
  };
  unregister = registerSaveGuard(guard);
  return guard;
}

function renderTree(overrides: Record<string, IpcHandler> = {}) {
  const ipc = mockCommands({
    get_project: () => project,
    get_tree: () => tree,
    get_status: () => ({ changedDocs: [], hasChanges: false }),
    ...overrides,
  });
  const user = userEvent.setup();
  renderWithClient(<DocTree />);
  return { ...ipc, user };
}

async function chooseMenu(user: UserEvent, entry: string, item: string) {
  await user.click(await screen.findByRole("button", { name: `${entry} 메뉴` }));
  await user.click(await screen.findByRole("menuitem", { name: item }));
}

describe("DocTree 오류 표시", () => {
  it("EC-17 속성을 읽을 수 없는 문서는 트리에 속성 오류 표시를 한다", async () => {
    renderTree();

    const broken = await screen.findByRole("treeitem", { name: /깨진/ });
    expect(broken).toHaveAccessibleName(/속성 오류/);
    expect(screen.getByRole("treeitem", { name: /개요/ })).not.toHaveAccessibleName(/속성 오류/);
  });
});

describe("DocTree 메뉴 (EntryMenu)", () => {
  it("AC-07 열린 문서의 이름을 바꾸면 flush 후 rename_entry를 호출하고 현재 문서를 새 경로로 바꾼다", async () => {
    const log: string[] = [];
    installFakeGuard(log);
    current.replacePath.mockImplementation(() => {
      log.push("replacePath");
    });
    const { user, calls } = renderTree({
      rename_entry: () => {
        log.push("rename_entry");
        return "개요 정리.md";
      },
    });

    await chooseMenu(user, "개요", "이름 변경");
    const dialog = await screen.findByRole("dialog", { name: "이름 변경" });
    const input = within(dialog).getByRole("textbox", { name: "새 이름" });
    await user.clear(input);
    await user.type(input, "개요 정리");
    await user.click(within(dialog).getByRole("button", { name: "변경" }));

    await waitFor(() => expect(current.replacePath).toHaveBeenCalledWith(OPEN_DOC, "개요 정리.md"));
    expect(log).toEqual(["flush", "rename_entry", "replacePath"]);
    expect(callsOf(calls, "rename_entry")[0].args).toEqual({ path: OPEN_DOC, newName: "개요 정리" });
  });

  it("AC-07 열린 문서를 다른 폴더로 옮기면 flush 후 move_doc을 호출하고 현재 문서를 새 경로로 바꾼다", async () => {
    const log: string[] = [];
    installFakeGuard(log);
    current.replacePath.mockImplementation(() => {
      log.push("replacePath");
    });
    const { user, calls } = renderTree({
      move_doc: () => {
        log.push("move_doc");
        return "수강/개요.md";
      },
    });

    await chooseMenu(user, "개요", "이동");
    const dialog = await screen.findByRole("dialog", { name: "이동" });
    await user.click(within(dialog).getByRole("radio", { name: "수강" }));
    await user.click(within(dialog).getByRole("button", { name: "이동" }));

    await waitFor(() => expect(current.replacePath).toHaveBeenCalledWith(OPEN_DOC, "수강/개요.md"));
    expect(log).toEqual(["flush", "move_doc", "replacePath"]);
    expect(callsOf(calls, "move_doc")[0].args).toEqual({ path: OPEN_DOC, targetFolderPath: "수강" });
  });

  it("AC-07 열린 문서를 삭제하면 pause → delete_entry → cancel 순서로 실행하고 편집기를 닫는다", async () => {
    const log: string[] = [];
    installFakeGuard(log);
    current.closeDoc.mockImplementation(() => {
      log.push("closeDoc");
    });
    const { user, calls } = renderTree({
      delete_entry: () => {
        log.push("delete_entry");
        return null;
      },
    });

    await chooseMenu(user, "개요", "삭제");
    const confirm = await screen.findByRole("alertdialog");
    await user.click(within(confirm).getByRole("button", { name: "삭제" }));

    await waitFor(() => expect(current.closeDoc).toHaveBeenCalledTimes(1));
    expect(log.slice(0, 2)).toEqual(["pause", "delete_entry"]);
    expect([...log.slice(2)].sort()).toEqual(["cancel", "closeDoc"].sort());
    expect(callsOf(calls, "delete_entry")[0].args).toEqual({ path: OPEN_DOC });
  });

  it("AC-07 열린 문서의 삭제가 실패하면 resume 하고 편집기를 닫지 않는다", async () => {
    const log: string[] = [];
    installFakeGuard(log);
    const { user } = renderTree({
      delete_entry: () => {
        log.push("delete_entry");
        throw appError("IO");
      },
    });

    await chooseMenu(user, "개요", "삭제");
    const confirm = await screen.findByRole("alertdialog");
    await user.click(within(confirm).getByRole("button", { name: "삭제" }));

    await waitFor(() => expect(log).toContain("resume"));
    expect(log).toEqual(["pause", "delete_entry", "resume"]);
    expect(current.closeDoc).not.toHaveBeenCalled();
  });
});

type UnexpectedCase = {
  item: string;
  role: "dialog" | "alertdialog";
  submit: (user: UserEvent, dialog: HTMLElement) => Promise<void>;
};

const unexpectedCases: UnexpectedCase[] = [
  {
    item: "이름 변경",
    role: "dialog",
    submit: async (user, dialog) => {
      const input = within(dialog).getByRole("textbox", { name: "새 이름" });
      await user.clear(input);
      await user.type(input, "개요 정리");
      await user.click(within(dialog).getByRole("button", { name: "변경" }));
    },
  },
  {
    item: "이동",
    role: "dialog",
    submit: async (user, dialog) => {
      await user.click(within(dialog).getByRole("radio", { name: "수강" }));
      await user.click(within(dialog).getByRole("button", { name: "이동" }));
    },
  },
  {
    item: "삭제",
    role: "alertdialog",
    submit: async (user, dialog) => {
      await user.click(within(dialog).getByRole("button", { name: "삭제" }));
    },
  },
];

describe("DocTree 대화 상자 예외", () => {
  it.each(unexpectedCases)(
    "AC-07 $item 중 예상하지 못한 예외가 나도 대화 상자를 닫을 수 있다",
    async ({ item, role, submit }) => {
      const guard = installFakeGuard([]);
      const unexpected = async () => {
        throw new Error("예상하지 못한 오류");
      };
      guard.flush.mockImplementation(unexpected);
      guard.pause.mockImplementation(unexpected);
      const { user } = renderTree();

      await chooseMenu(user, "개요", item);
      const dialog = await screen.findByRole(role);
      await submit(user, dialog);
      const cancel = within(dialog).getByRole("button", { name: "취소" });
      await waitFor(() => expect(cancel).toBeEnabled());
      await user.click(cancel);

      await waitFor(() => expect(screen.queryByRole(role)).not.toBeInTheDocument());
    },
  );
});
