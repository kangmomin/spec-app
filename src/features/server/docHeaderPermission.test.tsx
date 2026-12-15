import { act, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import App from "@/App";
import type { Author, DocFile, ProjectInfo, Role, ServerLink, ServerLinkState, TreeNode } from "@/lib/ipc";
import { queryKeys } from "@/lib/queryKeys";
import { accountHandlers, mockCommands, serverHandlers } from "@/test/ipcMock";
import { renderWithClient } from "@/test/render";

// CT-10 문서 머리: 권한을 잃으면 작성 중인 제목을 버리고, 권한 문구는 항상 그린 status 안에서 바뀐다.

vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({
    label: "main",
    onCloseRequested: async () => () => {},
    destroy: async () => {},
  }),
}));
vi.mock("@/features/tree/DocTree", async () => {
  const { useCurrentDoc } = await import("@/features/shell/CurrentDocContext");
  function FakeDocTree() {
    const { openDoc } = useCurrentDoc();
    return (
      <button type="button" onClick={() => void openDoc("결제/환불.md")}>
        가짜: 환불 열기
      </button>
    );
  }
  return { DocTree: FakeDocTree };
});
vi.mock("@/features/editor/DocEditor", () => ({ DocEditor: () => null }));
vi.mock("@/features/properties/PropertiesPanel", () => ({ PropertiesPanel: () => null }));
vi.mock("@/features/record/RecordDialog", () => ({ RecordDialog: () => null }));
vi.mock("@/features/settings/SettingsView", () => ({ SettingsView: () => null }));

const project: ProjectInfo = { path: "C:\\specs\\naesin", name: "내신인강", prefix: "NSI", docsRoot: "docs" };
const author: Author = { name: "김기획", email: "planner@example.com" };
const tree: TreeNode[] = [];
const NO_PERMISSION = "이 프로젝트의 권한이 없습니다";

function link(role: Role | null, state: ServerLinkState = "fresh"): ServerLink {
  return { serverUrl: "https://spec.example.com", projectId: "Ab3dEf6hIj9kLm2nOp5qRs", role, grants: [], state };
}

function makeDoc(path: string): DocFile {
  return {
    path,
    meta: { id: "PAY-001", title: "환불", status: "draft", version: "", features: [], related: [], qa: [] },
    body: "# 환불\n",
    metaError: null,
    hash: "hash-1",
  };
}

async function renderOpened(initial: ServerLink | null) {
  const ipc = mockCommands({
    get_project: () => project,
    get_recent_projects: () => [],
    get_tree: () => tree,
    get_status: () => ({ changedDocs: [], hasChanges: false }),
    get_author: () => author,
    read_doc: ({ path }) => makeDoc(path as string),
    ...accountHandlers(),
    ...serverHandlers(initial),
  });
  const user = userEvent.setup();
  const rendered = renderWithClient(<App />);
  await user.click(await screen.findByRole("button", { name: "가짜: 환불 열기" }));
  const title = await screen.findByRole("textbox", { name: "문서 제목" });
  return { ...ipc, ...rendered, user, title };
}

describe("문서 머리 권한 변경 (CT-10)", () => {
  it("CT-10 편집 권한을 잃으면 작성 중인 제목을 버리고 읽기 전용 이유를 설명으로 연결한다", async () => {
    const { user, title, queryClient } = await renderOpened(link("editor"));
    await waitFor(() => expect(title).not.toHaveAttribute("readonly"));
    await user.clear(title);
    await user.type(title, "작성 중 제목");
    expect(title).toHaveValue("작성 중 제목");

    act(() => {
      queryClient.setQueryData(queryKeys.serverLink, link("viewer"));
    });

    await waitFor(() => expect(title).toHaveAttribute("readonly"));
    expect(title).toHaveValue("환불");
    expect(title).toHaveAccessibleDescription(expect.stringContaining("읽기 전용"));
  });

  it("CT-10 권한 없음 문구는 처음부터 그려진 status 안에서 바뀐다", async () => {
    const { queryClient } = await renderOpened(link("editor"));
    const status = document.querySelector<HTMLElement>('header [role="status"]');
    expect(status).not.toBeNull();
    expect(status).toHaveTextContent("");

    act(() => {
      queryClient.setQueryData(queryKeys.serverLink, link("editor", "revoked"));
    });

    await waitFor(() => expect(status).toHaveTextContent(NO_PERMISSION));
  });
});
