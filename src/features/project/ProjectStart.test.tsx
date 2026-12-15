import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import App from "@/App";
import type { Author, ProjectInfo, RecentProject } from "@/lib/ipc";
import { appError, callsOf, mockCommands, serverHandlers, type IpcHandler } from "@/test/ipcMock";
import { renderWithClient } from "@/test/render";

// Tauri 창 API는 외부 의존성이다.
vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({
    label: "main",
    onCloseRequested: async () => () => {},
    destroy: async () => {},
  }),
}));

// 주 화면의 다른 기능 폴더는 가짜로 바꾼다. 주 화면이 열렸는지만 확인한다.
vi.mock("@/features/tree/DocTree", () => ({ DocTree: () => <p>가짜 문서 트리</p> }));
vi.mock("@/features/editor/DocEditor", () => ({ DocEditor: () => null }));
vi.mock("@/features/properties/PropertiesPanel", () => ({ PropertiesPanel: () => null }));
vi.mock("@/features/record/RecordDialog", () => ({ RecordDialog: () => null }));
vi.mock("@/features/settings/SettingsView", () => ({ SettingsView: () => null }));

const project: ProjectInfo = { path: "C:\\specs\\naesin", name: "내신인강", prefix: "NSI", docsRoot: "docs" };
const author: Author = { name: "김기획", email: "planner@example.com" };

function renderStart(overrides: Record<string, IpcHandler> = {}) {
  let current: ProjectInfo | null = null;
  const ipc = mockCommands({
    ...serverHandlers(),
    get_project: () => current,
    open_project: ({ path }) => {
      current = { ...project, path: path as string };
      return current;
    },
    get_recent_projects: () => [],
    get_tree: () => [],
    get_status: () => ({ changedDocs: [], hasChanges: false }),
    get_author: () => author,
    ...overrides,
  });
  const user = userEvent.setup();
  renderWithClient(<App />);
  return { ...ipc, user };
}

async function submitOpen(user: ReturnType<typeof userEvent.setup>, path: string) {
  await user.click(await screen.findByRole("button", { name: "프로젝트 열기" }));
  const dialog = await screen.findByRole("dialog", { name: "프로젝트 열기" });
  await user.type(within(dialog).getByRole("textbox", { name: "폴더 경로" }), path);
  await user.click(within(dialog).getByRole("button", { name: "열기" }));
}

describe("ProjectStart 프로젝트 열기", () => {
  it("AC-02 .spec/config.json이 있는 폴더를 열면 open_project를 호출하고 문서 트리가 있는 주 화면을 연다", async () => {
    const { user, calls } = renderStart();

    await submitOpen(user, project.path);

    expect(await screen.findByText("가짜 문서 트리")).toBeInTheDocument();
    expect(callsOf(calls, "open_project")).toEqual([{ cmd: "open_project", args: { path: project.path } }]);
  });

  it("EC-13 이 앱의 프로젝트가 아닌 폴더를 열면 안내 문구를 표시하고 주 화면을 열지 않는다", async () => {
    const { user, calls } = renderStart({
      open_project: () => {
        throw appError("NOT_A_PROJECT");
      },
    });

    await submitOpen(user, "C:\\specs\\plain-markdown");

    expect(await screen.findByText(/이 앱의 프로젝트가 아닙니다/)).toBeInTheDocument();
    await waitFor(() => expect(callsOf(calls, "open_project")).toHaveLength(1));
    expect(screen.queryByText("가짜 문서 트리")).not.toBeInTheDocument();
  });
});

const recentA: RecentProject = { path: "C:\\specs\\naesin", name: "내신인강", openedAt: "2026-12-15T01:00:00Z" };
const recentB: RecentProject = { path: "D:\\work\\qa", name: "QA 관리", openedAt: "2026-12-14T01:00:00Z" };

describe("ProjectStart 최근 프로젝트", () => {
  it("최근 목록이 비어 있으면 최근 프로젝트 절을 그리지 않는다", async () => {
    const { calls } = renderStart({ get_recent_projects: () => [] });

    expect(await screen.findByRole("button", { name: "프로젝트 열기" })).toBeInTheDocument();
    await waitFor(() => expect(callsOf(calls, "get_recent_projects")).toHaveLength(1));
    expect(screen.queryByRole("heading", { name: "최근 프로젝트" })).not.toBeInTheDocument();
  });

  it("최근 목록의 이름과 경로를 보여 주고, 누르면 그 경로로 open_project를 호출해 주 화면을 연다", async () => {
    const { user, calls } = renderStart({ get_recent_projects: () => [recentA, recentB] });

    const list = await screen.findByRole("list", { name: "최근 프로젝트" });
    expect(within(list).getByText(recentA.path)).toBeInTheDocument();
    await user.click(within(list).getByRole("button", { name: /QA 관리 열기/ }));

    expect(await screen.findByText("가짜 문서 트리")).toBeInTheDocument();
    expect(callsOf(calls, "open_project")).toEqual([{ cmd: "open_project", args: { path: recentB.path } }]);
  });

  it("최근 프로젝트를 열 수 없으면 오류 문구를 알리고 목록을 그대로 둔다", async () => {
    const { user } = renderStart({
      get_recent_projects: () => [recentA],
      open_project: () => {
        throw appError("NOT_A_PROJECT");
      },
    });

    await user.click(await screen.findByRole("button", { name: /내신인강 열기/ }));

    expect(await screen.findByRole("alert")).toHaveTextContent("이 앱의 프로젝트가 아닙니다");
    expect(screen.getByRole("button", { name: /내신인강 열기/ })).toBeInTheDocument();
    expect(screen.queryByText("가짜 문서 트리")).not.toBeInTheDocument();
  });

  it("목록에서 제거를 누르면 remove_recent_project를 호출하고 그 항목을 지운다", async () => {
    const { user, calls } = renderStart({
      get_recent_projects: () => [recentA, recentB],
      remove_recent_project: () => [recentB],
    });

    await user.click(await screen.findByRole("button", { name: "내신인강 목록에서 제거" }));

    await waitFor(() => expect(screen.queryByRole("button", { name: /내신인강 열기/ })).not.toBeInTheDocument());
    expect(screen.getByRole("button", { name: /QA 관리 열기/ })).toBeInTheDocument();
    expect(callsOf(calls, "remove_recent_project")).toEqual([{ cmd: "remove_recent_project", args: { path: recentA.path } }]);
  });
});

describe("Sidebar 최근 프로젝트", () => {
  function renderOpened(overrides: Record<string, IpcHandler> = {}) {
    return renderStart({ get_project: () => project, get_recent_projects: () => [recentA, recentB], ...overrides });
  }

  it("프로젝트 메뉴에 현재 프로젝트를 뺀 최근 프로젝트를 보여 주고, 누르면 그 프로젝트로 바꾼다", async () => {
    const { user, calls } = renderOpened();

    await user.click(await screen.findByRole("button", { name: "내신인강" }));
    const menu = await screen.findByRole("menu");
    expect(within(menu).queryByRole("menuitem", { name: /내신인강/ })).not.toBeInTheDocument();
    await user.click(within(menu).getByRole("menuitem", { name: /QA 관리/ }));

    await waitFor(() =>
      expect(callsOf(calls, "open_project")).toEqual([{ cmd: "open_project", args: { path: recentB.path } }]),
    );
  });

  it("현재 프로젝트는 경로의 대소문자와 구분자가 달라도 메뉴에서 뺀다", async () => {
    const same: RecentProject = { ...recentA, path: "c:/specs/NAESIN/" };
    const { user } = renderOpened({ get_recent_projects: () => [same, recentB] });

    await user.click(await screen.findByRole("button", { name: "내신인강" }));
    const menu = await screen.findByRole("menu");

    expect(within(menu).getByRole("menuitem", { name: /QA 관리/ })).toBeInTheDocument();
    expect(within(menu).queryByRole("menuitem", { name: /내신인강/ })).not.toBeInTheDocument();
  });

  it("메뉴 항목에 경로를 함께 보여 준다", async () => {
    const { user } = renderOpened();

    await user.click(await screen.findByRole("button", { name: "내신인강" }));

    expect(within(await screen.findByRole("menu")).getByText(recentB.path)).toBeInTheDocument();
  });

  it("열기 실패 문구는 메뉴를 다시 열면 지운다", async () => {
    const { user } = renderOpened({
      open_project: () => {
        throw appError("NOT_FOUND", "폴더를 찾을 수 없습니다");
      },
    });
    await user.click(await screen.findByRole("button", { name: "내신인강" }));
    await user.click(within(await screen.findByRole("menu")).getByRole("menuitem", { name: /QA 관리/ }));
    expect(await screen.findByRole("alert")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "내신인강" }));

    await waitFor(() => expect(screen.queryByRole("alert")).not.toBeInTheDocument());
  });

  it("메뉴의 최근 프로젝트를 열 수 없으면 오류 문구를 알린다", async () => {
    const { user } = renderOpened({
      open_project: () => {
        throw appError("NOT_FOUND", "폴더를 찾을 수 없습니다");
      },
    });

    await user.click(await screen.findByRole("button", { name: "내신인강" }));
    await user.click(within(await screen.findByRole("menu")).getByRole("menuitem", { name: /QA 관리/ }));

    expect(await screen.findByRole("alert")).toHaveTextContent("폴더를 찾을 수 없습니다");
  });
});
