import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { ReactNode } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { syncBlockReason } from "@/features/collab/useSync";
import type { CurrentDocValue } from "@/features/shell/CurrentDocContext";
import { DocHeader } from "@/features/shell/DocHeader";
import type { Grant, ProjectInfo, Role, ServerLink, SyncStatus, TreeNode } from "@/lib/ipc";
import { mockCommands, serverHandlers, type IpcHandler } from "@/test/ipcMock";
import { renderWithClient } from "@/test/render";
import { DocTree } from "./DocTree";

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
  { kind: "folder", name: "수강", path: "수강", prefix: "ENR", id: null, title: null, metaError: false, children: [] },
  { kind: "doc", name: "개요.md", path: DOC, prefix: null, id: "NSI-001", title: "개요", metaError: false, children: null },
];

function link(role: Role | null, grants: Grant[] = []): ServerLink {
  return { serverUrl: "https://spec.example.com", projectId: "Ab3dEf6hIj9kLm2nOp5qRs", role, grants, state: "fresh" };
}

const ON: SyncStatus = { enabled: true, state: "on", pendingPaths: [] };

function commands(serverLink: ServerLink, sync: IpcHandler = () => ON) {
  return mockCommands({
    get_project: () => project,
    get_tree: () => tree,
    get_status: () => ({ changedDocs: [], hasChanges: false }),
    get_author: () => null,
    get_sync_status: sync,
    ...serverHandlers(serverLink),
  });
}

function describedText(el: Element): string {
  const ids = (el.getAttribute("aria-describedby") ?? "").split(/\s+/).filter(Boolean);
  return ids.map((id) => document.getElementById(id)?.textContent ?? "").join(" ");
}

async function openMenu(entry: string) {
  const user = userEvent.setup();
  await user.click(await screen.findByRole("button", { name: `${entry} 메뉴` }));
  return { user, menu: await screen.findByRole("menu") };
}

beforeEach(() => {
  current.path = null;
});

describe("서버 작업을 막는 이유", () => {
  it("로그인하지 않았으면 '서버에 로그인하십시오'", () => {
    expect(syncBlockReason({ enabled: true, state: "signedOut", pendingPaths: [] })).toBe("서버에 로그인하십시오");
  });

  it("연결된 프로젝트는 sync 상태를 받기 전까지 트리 메뉴를 막는다", async () => {
    commands(link("editor"), () => new Promise(() => {}));
    renderWithClient(<DocTree />);

    const { menu } = await openMenu("개요");
    await waitFor(() => expect(within(menu).getByRole("menuitem", { name: "삭제" })).toHaveAttribute("aria-disabled", "true"));
    expect(menu).toHaveTextContent("sync 상태를 읽는 중입니다");
  });

  it("연결된 프로젝트는 sync 상태를 받기 전까지 변경 기록을 막는다", async () => {
    commands(link("editor"), () => new Promise(() => {}));
    renderWithClient(<DocHeader />);

    const button = await screen.findByRole("button", { name: "변경 기록" });
    await waitFor(() => expect(button).toBeDisabled());
  });
});

describe("이름 변경은 상위 폴더 권한도 본다", () => {
  // Why: 문서 자체에만 편집 권한이 있고 상위(최상위)는 읽기만 할 수 있다.
  const docOnly = link("viewer", [{ type: "doc", path: DOC, relation: "editor" }]);

  it("트리 메뉴: 상위 폴더를 바꿀 수 없으면 이름 변경만 막는다", async () => {
    commands(docOnly);
    renderWithClient(<DocTree />);

    const { menu } = await openMenu("개요");
    const rename = within(menu).getByRole("menuitem", { name: "이름 변경" });
    await waitFor(() => expect(rename).toHaveAttribute("aria-disabled", "true"));
    expect(describedText(rename)).not.toBe("");
    expect(within(menu).getByRole("menuitem", { name: "삭제" })).not.toHaveAttribute("aria-disabled", "true");
  });

  it("문서 머리 제목: 상위 폴더를 바꿀 수 없으면 읽기 전용이다", async () => {
    current.path = DOC;
    commands(docOnly);
    renderWithClient(<DocHeader />);

    const title = await screen.findByRole("textbox", { name: "문서 제목" });
    await waitFor(() => expect(title).toHaveAttribute("readonly"));
  });
});

describe("이동 대상 폴더", () => {
  it("편집 권한이 있는 폴더만 고를 수 있다", async () => {
    commands(link("viewer", [{ type: "doc", path: DOC, relation: "editor" }, { type: "folder", path: "결제", relation: "editor" }]));
    renderWithClient(<DocTree />);

    const { user, menu } = await openMenu("개요");
    await user.click(within(menu).getByRole("menuitem", { name: "이동" }));
    const dialog = await screen.findByRole("dialog", { name: "이동" });

    await waitFor(() => expect(within(dialog).getByRole("radio", { name: "결제" })).toBeInTheDocument());
    expect(within(dialog).queryByRole("radio", { name: "수강" })).not.toBeInTheDocument();
    expect(within(dialog).getByRole("radio", { name: "최상위" })).toBeDisabled();
  });
});
