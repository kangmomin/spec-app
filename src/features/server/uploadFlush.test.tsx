import { act, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";
import App from "@/App";
import type { Author, ProjectInfo, ServerLink, TreeNode } from "@/lib/ipc";
import { registerSaveGuard, type FlushResult } from "@/lib/saveGuard";
import { accountHandlers, appError, callsOf, mockCommands, serverHandlers } from "@/test/ipcMock";
import { renderWithClient } from "@/test/render";

// CT-11 올리기 전에 저장하지 않은 입력을 먼저 저장한다.

vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({
    label: "main",
    onCloseRequested: async () => () => {},
    destroy: async () => {},
  }),
}));
vi.mock("@/features/tree/DocTree", () => ({ DocTree: () => <p>가짜 문서 트리</p> }));
vi.mock("@/features/editor/DocEditor", () => ({ DocEditor: () => null }));
vi.mock("@/features/properties/PropertiesPanel", () => ({ PropertiesPanel: () => null }));
vi.mock("@/features/record/RecordDialog", () => ({ RecordDialog: () => null }));
vi.mock("@/features/settings/SettingsView", () => ({ SettingsView: () => null }));

const project: ProjectInfo = { path: "C:\\specs\\naesin", name: "내신인강", prefix: "NSI", docsRoot: "docs" };
const author: Author = { name: "김기획", email: "planner@example.com" };
const tree: TreeNode[] = [];
const linked: ServerLink = {
  serverUrl: "https://spec.example.com",
  projectId: "Ab3dEf6hIj9kLm2nOp5qRs",
  role: "owner",
  grants: [],
  state: "fresh",
};

let unregister: (() => void) | null = null;

afterEach(() => {
  unregister?.();
  unregister = null;
});

async function startUpload(flush: () => Promise<FlushResult>, order: string[]) {
  unregister = registerSaveGuard({
    flush,
    cancel: () => {},
    pause: async () => {},
    resume: () => {},
    getPendingBody: () => null,
  });
  const ipc = mockCommands({
    get_project: () => project,
    get_recent_projects: () => [],
    get_tree: () => tree,
    get_status: () => ({ changedDocs: [], hasChanges: false }),
    get_author: () => author,
    ...accountHandlers(),
    ...serverHandlers(null),
    upload_project: () => {
      order.push("upload");
      return linked;
    },
  });
  const user = userEvent.setup();
  renderWithClient(<App />);
  await user.click(await screen.findByRole("button", { name: /내신인강/ }));
  await user.click(await screen.findByRole("menuitem", { name: "서버에 올리기" }));
  const dialog = await screen.findByRole("dialog", { name: "서버에 올리기" });
  await user.click(within(dialog).getByRole("button", { name: "올리기" }));
  return { ...ipc, dialog };
}

describe("올리기 전 저장 (CT-11)", () => {
  it("CT-11 올리기 전에 저장 flush를 먼저 부른다", async () => {
    const order: string[] = [];
    const { dialog } = await startUpload(async () => {
      order.push("flush");
      return { ok: true };
    }, order);

    await waitFor(() => expect(within(dialog).getByRole("status")).toHaveTextContent("서버에 올렸습니다"));
    expect(order).toEqual(["flush", "upload"]);
  });

  it("CT-11 저장하지 못하면(CONFLICT) 올리지 않는다", async () => {
    const order: string[] = [];
    const { calls, dialog } = await startUpload(async () => {
      order.push("flush");
      return { ok: false, error: appError("CONFLICT") };
    }, order);

    await waitFor(() => expect(order).toEqual(["flush"]));
    await act(() => new Promise((resolve) => setTimeout(resolve, 50)));
    expect(within(dialog).getByRole("button", { name: "올리기" })).not.toHaveAttribute("aria-disabled");
    expect(callsOf(calls, "upload_project")).toHaveLength(0);
  });
});
