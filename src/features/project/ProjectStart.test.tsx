import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import App from "@/App";
import type { Author, ProjectInfo } from "@/lib/ipc";
import { appError, callsOf, mockCommands, type IpcHandler } from "@/test/ipcMock";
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
    get_project: () => current,
    open_project: ({ path }) => {
      current = { ...project, path: path as string };
      return current;
    },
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
