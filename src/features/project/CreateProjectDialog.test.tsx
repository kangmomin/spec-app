import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import App from "@/App";
import type { Author, ProjectInfo } from "@/lib/ipc";
import { callsOf, mockCommands, serverHandlers } from "@/test/ipcMock";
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

function renderStart(savedAuthor: Author | null) {
  let current: ProjectInfo | null = null;
  const ipc = mockCommands({
    ...serverHandlers(),
    get_project: () => current,
    get_author: () => savedAuthor,
    create_project: ({ path, name, prefix }) => {
      current = { path: path as string, name: name as string, prefix: prefix as string, docsRoot: "docs" };
      return current;
    },
    get_tree: () => [],
    get_status: () => ({ changedDocs: [], hasChanges: false }),
  });
  const user = userEvent.setup();
  renderWithClient(<App />);
  return { ...ipc, user };
}

async function fillProjectFields(user: ReturnType<typeof userEvent.setup>) {
  await user.click(await screen.findByRole("button", { name: "새 프로젝트" }));
  const dialog = await screen.findByRole("dialog", { name: "새 프로젝트" });
  await user.type(within(dialog).getByRole("textbox", { name: "폴더 경로" }), project.path);
  await user.type(within(dialog).getByRole("textbox", { name: "프로젝트 이름" }), project.name);
  await user.type(within(dialog).getByRole("textbox", { name: "프로젝트 접두어" }), project.prefix);
  return dialog;
}

describe("CreateProjectDialog", () => {
  it("AC-01 폴더, 이름, 접두어로 만들면 create_project를 호출하고 주 화면을 연다", async () => {
    const { user, calls } = renderStart(author);

    const dialog = await fillProjectFields(user);
    expect(within(dialog).queryByRole("textbox", { name: "작성자 이름" })).not.toBeInTheDocument();
    await user.click(within(dialog).getByRole("button", { name: "만들기" }));

    expect(await screen.findByText("가짜 문서 트리")).toBeInTheDocument();
    const created = callsOf(calls, "create_project");
    expect(created).toHaveLength(1);
    expect(created[0].args).toEqual(
      expect.objectContaining({ path: project.path, name: project.name, prefix: project.prefix }),
    );
  });

  it("AC-01 작성자 정보가 없으면 이름·이메일 입력란을 표시하고 입력값을 author로 보낸다", async () => {
    const { user, calls } = renderStart(null);

    const dialog = await fillProjectFields(user);
    await user.type(await within(dialog).findByRole("textbox", { name: "작성자 이름" }), author.name);
    await user.type(within(dialog).getByRole("textbox", { name: "작성자 이메일" }), author.email);
    await user.click(within(dialog).getByRole("button", { name: "만들기" }));

    await waitFor(() => expect(callsOf(calls, "create_project")).toHaveLength(1));
    expect(callsOf(calls, "create_project")[0].args).toEqual({
      path: project.path,
      name: project.name,
      prefix: project.prefix,
      author,
    });
  });
});
