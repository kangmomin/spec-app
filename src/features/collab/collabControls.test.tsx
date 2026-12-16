import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { ReactNode } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { RecordDialog } from "@/features/record/RecordDialog";
import type { CurrentDocValue } from "@/features/shell/CurrentDocContext";
import { DocHeader } from "@/features/shell/DocHeader";
import { DocTree } from "@/features/tree/DocTree";
import type { ProjectInfo, RecordInfo, Role, ServerLink, StatusInfo, SyncState, SyncStatus, TreeNode } from "@/lib/ipc";
import { appError, mockCommands, serverHandlers, type IpcHandler } from "@/test/ipcMock";
import { renderWithClient } from "@/test/render";

// Why: 트리·머리말은 셸의 현재 문서 상태에 의존하지 않도록 가짜를 쓴다.
const current = vi.hoisted(() => ({
  path: null as string | null,
  openDoc: vi.fn<CurrentDocValue["openDoc"]>(async () => {}),
  replacePath: vi.fn<CurrentDocValue["replacePath"]>(() => {}),
  closeDoc: vi.fn<CurrentDocValue["closeDoc"]>(() => {}),
}));

vi.mock("@/features/shell/CurrentDocContext", () => ({
  useCurrentDoc: (): CurrentDocValue => current,
  useDocRename: () => ({ renaming: false, beginRename: () => () => {} }),
  CurrentDocProvider: ({ children }: { children: ReactNode }) => children,
}));

const project: ProjectInfo = { path: "C:\\specs\\naesin", name: "내신인강", prefix: "NSI", docsRoot: "docs" };
const DOC = "개요.md";
const tree: TreeNode[] = [
  { kind: "folder", name: "결제", path: "결제", prefix: "PAY", id: null, title: null, metaError: false, children: [] },
  { kind: "doc", name: "개요.md", path: DOC, prefix: null, id: "NSI-001", title: "개요", metaError: false, children: null },
];
const changed: StatusInfo = { changedDocs: [DOC], hasChanges: true };

const SYNC_OFF_REASON = "sync를 켜야 합니다";
const OFFLINE_REASON = "서버에 연결되면 할 수 있습니다";

function link(role: Role | null = "editor"): ServerLink {
  return { serverUrl: "https://spec.example.com", projectId: "Ab3dEf6hIj9kLm2nOp5qRs", role, grants: [], state: "fresh" };
}

function sync(state: SyncState, pendingPaths: string[] = []): SyncStatus {
  return { enabled: state !== "off", state, pendingPaths };
}

type World = { link?: ServerLink | null; sync?: SyncStatus | null; overrides?: Record<string, IpcHandler> };

function commands({ link: serverLink = link(), sync: syncStatus = sync("on"), overrides = {} }: World) {
  return mockCommands({
    get_project: () => project,
    get_tree: () => tree,
    get_status: () => changed,
    get_author: () => null,
    get_sync_status: () => (serverLink ? syncStatus : null),
    record_changes: (): RecordInfo => ({ commitId: "c0ffee", fileCount: 1 }),
    ...serverHandlers(serverLink),
    ...overrides,
  });
}

function describedText(el: Element): string {
  const ids = (el.getAttribute("aria-describedby") ?? "").split(/\s+/).filter(Boolean);
  return ids.map((id) => document.getElementById(id)?.textContent ?? "").join(" ");
}

beforeEach(() => {
  current.path = null;
});

describe("트리: 보내지 않은 변경 표시", () => {
  it("ct10 pendingPaths에 있는 문서는 aria-label에 '보내지 않은 변경'이 들어간다", async () => {
    commands({ sync: sync("off", [DOC]) });
    renderWithClient(<DocTree />);

    await waitFor(() => expect(screen.getByRole("treeitem", { name: /^개요/ })).toHaveAccessibleName(/보내지 않은 변경/));
    expect(screen.getByRole("treeitem", { name: "결제" })).not.toHaveAccessibleName(/보내지 않은 변경/);
  });
});

describe("트리 메뉴 비활성", () => {
  async function openMenu(entry: string) {
    const user = userEvent.setup();
    await user.click(await screen.findByRole("button", { name: `${entry} 메뉴` }));
    return screen.findByRole("menu");
  }

  it.each([
    ["off", SYNC_OFF_REASON],
    ["offline", OFFLINE_REASON],
  ] as const)("ct10 sync %s 이면 이름 변경·이동·삭제가 비활성이고 이유 '%s'를 보인다", async (state, reason) => {
    commands({ sync: sync(state) });
    renderWithClient(<DocTree />);

    const menu = await openMenu("개요");
    for (const name of ["이름 변경", "이동", "삭제"]) {
      const item = within(menu).getByRole("menuitem", { name });
      expect(item).toHaveAttribute("aria-disabled", "true");
      expect(`${menu.textContent} ${describedText(item)}`).toContain(reason);
    }
  });

  it("ct10 연결된 프로젝트에서 편집 권한이 없으면 메뉴가 비활성이다", async () => {
    commands({ link: link("viewer") });
    renderWithClient(<DocTree />);

    const menu = await openMenu("결제");
    for (const name of ["새 문서", "새 폴더", "이름 변경", "삭제"]) {
      expect(within(menu).getByRole("menuitem", { name })).toHaveAttribute("aria-disabled", "true");
    }
  });

  it("ct10 연결되지 않은 프로젝트의 메뉴는 지금과 같게 쓸 수 있다", async () => {
    commands({ link: null });
    renderWithClient(<DocTree />);

    const menu = await openMenu("개요");
    expect(within(menu).getByRole("menuitem", { name: "이름 변경" })).not.toHaveAttribute("aria-disabled", "true");
  });

  it("ct10 연결된 프로젝트의 삭제 확인에 다른 사람의 변경도 사라진다고 알린다", async () => {
    commands({});
    renderWithClient(<DocTree />);
    const user = userEvent.setup();

    await user.click(await screen.findByRole("button", { name: "개요 메뉴" }));
    await user.click(await screen.findByRole("menuitem", { name: "삭제" }));

    const dialog = await screen.findByRole("alertdialog");
    expect(dialog).toHaveTextContent("기록하지 않은 다른 사람의 변경도 사라집니다");
  });
});

describe("변경 기록 버튼 비활성", () => {
  it.each([
    ["off", SYNC_OFF_REASON],
    ["offline", OFFLINE_REASON],
  ] as const)("ct10 sync %s 이면 변경이 있어도 비활성이고 이유 '%s'를 잇는다", async (state, reason) => {
    commands({ sync: sync(state) });
    renderWithClient(<DocHeader />);

    await screen.findByText("기록 안 한 변경 1건");
    const button = screen.getByRole("button", { name: "변경 기록" });
    await waitFor(() => expect(button).toBeDisabled());
    expect(describedText(button)).toContain(reason);
  });

  it("ct10 연결된 프로젝트에서 편집 권한이 없으면 비활성이다", async () => {
    commands({ link: link("viewer") });
    renderWithClient(<DocHeader />);

    await screen.findByText("기록 안 한 변경 1건");
    await waitFor(() => expect(screen.getByRole("button", { name: "변경 기록" })).toBeDisabled());
  });
});

describe("RecordDialog 연결된 프로젝트", () => {
  function renderDialog(world: World) {
    commands(world);
    const user = userEvent.setup();
    renderWithClient(<RecordDialog open onOpenChange={() => {}} />);
    return user;
  }

  async function record(user: ReturnType<typeof userEvent.setup>) {
    await user.type(await screen.findByRole("textbox", { name: "변경 사유" }), "환불 기간 변경");
    await user.click(screen.getByRole("button", { name: "기록" }));
  }

  it("ct10 다른 사람의 저장 안 된 변경도 함께 기록된다고 설명한다", async () => {
    renderDialog({});

    const dialog = await screen.findByRole("dialog", { name: "변경 기록" });
    await waitFor(() => expect(dialog).toHaveTextContent("다른 사람의 저장 안 된 변경도 함께 기록됩니다"));
  });

  it("ct10 skipped가 있으면 role=status로 개수와 경로를 알린다", async () => {
    const user = renderDialog({
      overrides: {
        record_changes: (): RecordInfo => ({
          commitId: "c0ffee",
          fileCount: 1,
          skipped: [
            { path: "결제/큰문서.md", code: "TOO_LARGE" },
            { path: "수강/표.md", code: "TOO_LARGE" },
          ],
        }),
      },
    });

    await record(user);

    await waitFor(() => {
      const shown = screen
        .queryAllByRole("status")
        .find((el) => el.textContent?.includes("2개 문서는 너무 커서 기록하지 않았습니다: "));
      expect(shown).toBeDefined();
      expect(shown).toHaveTextContent("결제/큰문서.md");
      expect(shown).toHaveTextContent("수강/표.md");
    });
  });

  it("ct10 작성자 입력 단계가 없다", async () => {
    const user = renderDialog({
      overrides: {
        record_changes: () => {
          throw appError("AUTHOR_MISSING", "작성자를 찾을 수 없습니다");
        },
      },
    });

    await record(user);

    await screen.findByRole("alert");
    expect(screen.queryByRole("textbox", { name: "작성자 이름" })).not.toBeInTheDocument();
    expect(screen.queryByRole("textbox", { name: "작성자 이메일" })).not.toBeInTheDocument();
  });
});
