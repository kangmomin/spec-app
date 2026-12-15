import { act, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import App from "@/App";
import type { DocFile, ProjectInfo } from "@/lib/ipc";
import { mockCommands, serverHandlers } from "@/test/ipcMock";
import { renderWithClient } from "@/test/render";
import { requestMainFocus, takeMainFocusRequest } from "./mainFocus";

vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({ label: "main", onCloseRequested: async () => () => {}, destroy: async () => {} }),
}));

vi.mock("@/features/tree/DocTree", async () => {
  const { useCurrentDoc } = await import("@/features/shell/CurrentDocContext");
  function FakeDocTree() {
    const { openDoc, closeDoc } = useCurrentDoc();
    return (
      <div>
        <button type="button" onClick={() => void openDoc("수강/수강권.md")}>
          가짜: 수강권 열기
        </button>
        <button type="button" onClick={closeDoc}>
          가짜: 닫기
        </button>
      </div>
    );
  }
  return { DocTree: FakeDocTree };
});

vi.mock("@/features/editor/DocEditor", () => ({
  DocEditor: ({ path }: { path: string }) => <p>열린 문서: {path}</p>,
}));
vi.mock("@/features/properties/PropertiesPanel", () => ({ PropertiesPanel: () => null }));
vi.mock("@/features/record/RecordDialog", () => ({ RecordDialog: () => null }));
vi.mock("@/features/settings/SettingsView", () => ({ SettingsView: () => null }));

const project: ProjectInfo = { path: "C:\\specs\\naesin", name: "내신인강", prefix: "NSI", docsRoot: "docs" };
const PATH = "수강/수강권.md";

async function renderMain() {
  mockCommands({
    ...serverHandlers(),
    get_project: () => project,
    get_tree: () => [],
    get_status: () => ({ changedDocs: [], hasChanges: false }),
    get_author: () => null,
    read_doc: ({ path }) =>
      ({
        path: path as string,
        meta: { id: "ENR-001", title: "수강권", status: "draft", version: "", features: [], related: [], qa: [] },
        body: "# 수강권\n",
        metaError: null,
        hash: "h1",
      }) satisfies DocFile,
  });
  const user = userEvent.setup();
  renderWithClient(<App />);
  await screen.findByRole("button", { name: "가짜: 수강권 열기" });
  return user;
}

describe("주 영역 포커스 요청", () => {
  it("쓰이지 않은 요청은 다음 문서 열기에서 포커스를 빼앗지 않고 버려진다", async () => {
    const user = await renderMain();
    takeMainFocusRequest();
    act(() => requestMainFocus());

    const open = screen.getByRole("button", { name: "가짜: 수강권 열기" });
    await user.click(open);
    await screen.findByText(`열린 문서: ${PATH}`);

    expect(open).toHaveFocus();
    expect(takeMainFocusRequest()).toBe(false);
  });

  it("문서를 닫은 뒤의 요청은 주 영역에 포커스를 준다", async () => {
    const user = await renderMain();
    await user.click(screen.getByRole("button", { name: "가짜: 수강권 열기" }));
    await screen.findByText(`열린 문서: ${PATH}`);

    act(() => requestMainFocus());
    await user.click(screen.getByRole("button", { name: "가짜: 닫기" }));

    expect(await screen.findByRole("main")).toHaveFocus();
  });
});
