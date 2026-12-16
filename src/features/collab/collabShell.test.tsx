import { emit } from "@tauri-apps/api/event";
import { act, screen, waitFor } from "@testing-library/react";
import userEvent, { type UserEvent } from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import App from "@/App";
import { DOCS_CHANGED_EVENT } from "@/features/shell/useDocsChanged";
import {
  RECORDS_CHANGED_EVENT,
  SERVER_LINK_CHANGED_EVENT,
  SYNC_NOTICE_EVENT,
  type DocFile,
  type DocsChangedPayload,
  type ProjectInfo,
  type ServerLink,
  type StatusInfo,
  type TreeNode,
} from "@/lib/ipc";
import { callsOf, mockCommands, serverHandlers, type IpcHandler } from "@/test/ipcMock";
import { renderWithClient } from "@/test/render";


const mounts = vi.hoisted(() => ({ count: 0 }));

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
      <button type="button" onClick={() => void openDoc("결제/환불.md", "PAY-001")}>
        가짜: 환불 열기
      </button>
    );
  }
  return { DocTree: FakeDocTree };
});

// Why: 편집기를 다시 그렸는지(새로 mount) 세어서 이름 변경·이동 뒤 편집기가 유지되는지 본다.
vi.mock("@/features/editor/DocEditor", async () => {
  const { useEffect } = await import("react");
  function FakeDocEditor({ path }: { path: string }) {
    useEffect(() => {
      mounts.count += 1;
    }, []);
    return <p>열린 문서: {path}</p>;
  }
  return { DocEditor: FakeDocEditor };
});

vi.mock("@/features/properties/PropertiesPanel", () => ({ PropertiesPanel: () => null }));
vi.mock("@/features/record/RecordDialog", () => ({ RecordDialog: () => null }));
vi.mock("@/features/settings/SettingsView", () => ({ SettingsView: () => null }));

const project: ProjectInfo = { path: "C:\\specs\\naesin", name: "내신인강", prefix: "NSI", docsRoot: "docs" };
const PAY = "결제/환불.md";
const RENAMED = "결제/환불 규정.md";
const MOVED = "정책/환불.md";
const LINK: ServerLink = {
  serverUrl: "https://spec.example.com",
  projectId: "Ab3dEf6hIj9kLm2nOp5qRs",
  role: "editor",
  grants: [],
  state: "fresh",
};

function docNode(path: string): TreeNode {
  const name = path.split("/").pop() ?? path;
  return { kind: "doc", name, path, prefix: null, id: "PAY-001", title: name.replace(/\.md$/, ""), metaError: false, children: null };
}

beforeEach(() => {
  mounts.count = 0;
});

async function renderShell(overrides: Record<string, IpcHandler> = {}) {
  const world: { status: StatusInfo; path: string } = { status: { changedDocs: [], hasChanges: false }, path: PAY };
  const ipc = mockCommands(
    {
      ...serverHandlers(LINK),
      get_project: () => project,
      get_tree: () => [
        { kind: "folder", name: "결제", path: "결제", prefix: "PAY", id: null, title: null, metaError: false, children: [docNode(world.path)] },
      ],
      get_status: () => world.status,
      get_author: () => null,
      get_sync_status: () => ({ enabled: true, state: "on", pendingPaths: [] }),
      read_doc: ({ path }) =>
        ({
          path: path as string,
          meta: { id: "PAY-001", title: "환불", status: "draft", version: "", features: [], related: [], qa: [] },
          body: "본문\n",
          metaError: null,
          hash: "h1",
        }) satisfies DocFile,
      rename_entry: () => {
        world.path = RENAMED;
        return RENAMED;
      },
      ...overrides,
    },
    { events: true },
  );
  const user = userEvent.setup();
  renderWithClient(<App />);
  await screen.findByRole("button", { name: "가짜: 환불 열기" });
  return { ...ipc, user, world };
}

async function openPay(user: UserEvent) {
  await user.click(screen.getByRole("button", { name: "가짜: 환불 열기" }));
  await screen.findByText(`열린 문서: ${PAY}`);
  expect(mounts.count).toBe(1);
}

async function send(event: string, payload: unknown) {
  await act(async () => {
    await emit(event, payload);
  });
}

describe("셸: 연결된 프로젝트", () => {
  it("ct10 사이드바에 sync 스위치가 있다", async () => {
    await renderShell();

    expect(await screen.findByRole("switch", { name: "sync" })).toBeInTheDocument();
  });

  it("ct10 다른 사람의 이동(docs-changed moves) 뒤에도 편집기를 다시 그리지 않고 경로만 바꾼다", async () => {
    const { user, world } = await renderShell();
    await openPay(user);

    world.path = MOVED;
    await send(DOCS_CHANGED_EVENT, { paths: [PAY, MOVED], moves: [{ from: PAY, to: MOVED }] } satisfies DocsChangedPayload);

    expect(await screen.findByText(`열린 문서: ${MOVED}`)).toBeInTheDocument();
    expect(mounts.count).toBe(1);
  });

  it("ct10 문서 머리에서 이름을 바꿔도 편집기를 다시 그리지 않는다", async () => {
    const { user } = await renderShell();
    await openPay(user);

    const title = await screen.findByRole("textbox", { name: "문서 제목" });
    await user.clear(title);
    await user.type(title, "환불 규정{Enter}");

    expect(await screen.findByText(`열린 문서: ${RENAMED}`)).toBeInTheDocument();
    expect(mounts.count).toBe(1);
  });

  it("ct10 records-changed가 오면 변경 상태를 다시 읽어 기록 버튼이 활성이 된다", async () => {
    const { world } = await renderShell();
    const button = await screen.findByRole("button", { name: "변경 기록" });
    await waitFor(() => expect(button).toBeDisabled());

    world.status = { changedDocs: [PAY], hasChanges: true };
    await send(RECORDS_CHANGED_EVENT, null);

    await waitFor(() => expect(screen.getByRole("button", { name: "변경 기록" })).toBeEnabled());
  });

  it("ct10 server-link-changed가 오면 서버 링크를 다시 읽는다", async () => {
    const { calls } = await renderShell();
    await screen.findByRole("button", { name: "변경 기록" });
    await waitFor(() => expect(callsOf(calls, "get_server_link").length).toBeGreaterThan(0));
    const before = callsOf(calls, "get_server_link").length;

    await send(SERVER_LINK_CHANGED_EVENT, null);

    await waitFor(() => expect(callsOf(calls, "get_server_link").length).toBeGreaterThan(before));
  });

  it("ct10 sync-notice는 셸의 알림 영역(role=status)에 보인다", async () => {
    await renderShell();
    await act(() => new Promise((resolve) => setTimeout(resolve, 20)));

    await send(SYNC_NOTICE_EVENT, { kind: "merged", count: 1 });

    await waitFor(() =>
      expect(screen.queryAllByRole("status").some((el) => el.textContent?.includes("다른 사람의 변경이 합쳐졌습니다"))).toBe(true),
    );
  });
});
