import { act, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { emit } from "@tauri-apps/api/event";
import { describe, expect, it, vi } from "vitest";
import manifest from "../../../contract/http/manifest.json";
import members from "../../../contract/http/members.json";
import App from "@/App";
import { ACCOUNT_CHANGED_EVENT, type ProjectInfo, type Role, type ServerLink, type ServerLinkState } from "@/lib/ipc";
import { accountHandlers, callsOf, mockCommands, serverHandlers, type IpcHandler } from "@/test/ipcMock";
import { renderWithClient } from "@/test/render";
import { ShareView } from "./ShareView";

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
vi.mock("@/features/editor/DocEditor", () => ({ DocEditor: ({ path }: { path: string }) => <p>열린 문서: {path}</p> }));
vi.mock("@/features/properties/PropertiesPanel", () => ({ PropertiesPanel: () => null }));
vi.mock("@/features/record/RecordDialog", () => ({ RecordDialog: () => null }));
vi.mock("@/features/settings/SettingsView", () => ({ SettingsView: () => <h2>가짜 설정 화면</h2> }));

const SHARE = "공유·권한";
const NO_PERMISSION = "이 프로젝트의 사람을 관리할 권한이 없습니다";
const project: ProjectInfo = { path: "C:\\specs\\naesin", name: "내신인강", prefix: "NSI", docsRoot: "docs" };

function link(role: Role | null, state: ServerLinkState = "fresh"): ServerLink {
  return { serverUrl: "https://spec.example.com", projectId: "Ab3dEf6hIj9kLm2nOp5qRs", role, grants: [], state };
}

async function renderMain(value: ServerLink | null, handlers: Record<string, IpcHandler> = {}, events = false) {
  const ipc = mockCommands(
    {
      get_project: () => project,
      get_recent_projects: () => [],
      get_tree: () => [],
      get_status: () => ({ changedDocs: [], hasChanges: false }),
      get_author: () => null,
      read_doc: ({ path }) => ({
        path,
        meta: { id: "PAY-001", title: "환불", status: "draft", version: "", features: [], related: [], qa: [] },
        body: "# 환불\n",
        metaError: null,
        hash: "hash-1",
      }),
      list_members: () => members,
      get_server_manifest: () => manifest,
      ...accountHandlers(),
      ...serverHandlers(value),
      ...handlers,
    },
    { events },
  );
  const user = userEvent.setup();
  renderWithClient(<App />);
  await screen.findByRole("button", { name: "가짜: 환불 열기" });
  return { ...ipc, user };
}

async function waitBriefly() {
  await act(() => new Promise((resolve) => setTimeout(resolve, 100)));
}

const menu = () => screen.getByRole("navigation", { name: "메뉴" });

describe("앱 공유·권한 메뉴 (CT-04)", () => {
  it.each<Role>(["owner", "admin"])("CT-04 %s면 메뉴에 공유·권한이 설정 위에 있다", async (role) => {
    await renderMain(link(role));

    const share = await within(menu()).findByRole("button", { name: SHARE });
    const buttons = within(menu()).getAllByRole("button").map((b) => b.textContent);
    expect(buttons.indexOf(SHARE)).toBeLessThan(buttons.indexOf("설정"));
    expect(share).not.toHaveAttribute("aria-current");
  });

  it.each<[string, ServerLink | null]>([
    ["editor", link("editor")],
    ["viewer", link("viewer")],
    ["일부 문서", link(null)],
    ["링크 없음", null],
    ["회수된 owner", link("owner", "revoked")],
  ])("CT-04 %s이면 공유·권한 메뉴가 없다", async (_, value) => {
    await renderMain(value);
    await waitBriefly();

    expect(within(menu()).queryByRole("button", { name: SHARE })).not.toBeInTheDocument();
    expect(within(menu()).getByRole("button", { name: "설정" })).toBeInTheDocument();
  });

  it("CT-04 공유·권한을 누르면 화면을 열고 aria-current=page이며 문서로 돌아갈 수 있다", async () => {
    const { user } = await renderMain(link("owner"));

    await user.click(await within(menu()).findByRole("button", { name: SHARE }));

    expect(await screen.findByRole("heading", { level: 2, name: SHARE })).toBeInTheDocument();
    expect(within(menu()).getByRole("button", { name: SHARE })).toHaveAttribute("aria-current", "page");
    expect(within(menu()).getByRole("button", { name: "설정" })).not.toHaveAttribute("aria-current");
    expect(await screen.findByText("invited@example.com")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "설정" }));
    expect(await screen.findByRole("heading", { name: "가짜 설정 화면" })).toBeInTheDocument();
    expect(within(menu()).getByRole("button", { name: "설정" })).toHaveAttribute("aria-current", "page");
    expect(within(menu()).getByRole("button", { name: SHARE })).not.toHaveAttribute("aria-current");

    await user.click(within(menu()).getByRole("button", { name: SHARE }));
    await user.click(await screen.findByRole("button", { name: "문서로 돌아가기" }));

    await waitFor(() => expect(screen.queryByRole("heading", { name: SHARE })).not.toBeInTheDocument());
    expect(screen.getByText("문서를 고르거나 새로 만드십시오")).toBeInTheDocument();
    expect(screen.getByRole("main")).toHaveFocus();
  });

  it("CT-04 공유·권한 화면에서 문서를 열면 문서 화면으로 바뀐다", async () => {
    const { user } = await renderMain(link("admin"));
    await user.click(await within(menu()).findByRole("button", { name: SHARE }));
    await screen.findByRole("heading", { level: 2, name: SHARE });

    await user.click(screen.getByRole("button", { name: "가짜: 환불 열기" }));

    expect(await screen.findByText("열린 문서: 결제/환불.md")).toBeInTheDocument();
    expect(screen.queryByRole("heading", { name: SHARE })).not.toBeInTheDocument();
  });

  it("CT-04 account-changed를 받으면 share 쿼리를 무효화해 사람 목록을 다시 읽는다", async () => {
    const { user, calls } = await renderMain(link("owner"), {}, true);
    await user.click(await within(menu()).findByRole("button", { name: SHARE }));
    await screen.findByText("invited@example.com");
    const reads = callsOf(calls, "list_members").length;

    await act(async () => {
      await emit(ACCOUNT_CHANGED_EVENT);
    });

    await waitFor(() => expect(callsOf(calls, "list_members").length).toBeGreaterThan(reads));
  });
});

describe("ShareView 권한 (CT-04)", () => {
  it.each<[string, ServerLink | null]>([
    ["링크 없음", null],
    ["회수됨", link("owner", "revoked")],
    ["editor", link("editor")],
    ["일부 문서", link(null)],
  ])("CT-04 %s이면 권한 없음 문구를 보이고 목록을 읽지 않는다", async (_, value) => {
    const { calls } = mockCommands({ ...serverHandlers(value), list_members: () => members, get_server_manifest: () => manifest });
    renderWithClient(<ShareView />);

    expect(await screen.findByText(NO_PERMISSION)).toBeInTheDocument();
    await waitBriefly();
    expect(callsOf(calls, "list_members")).toHaveLength(0);
    expect(callsOf(calls, "get_server_manifest")).toHaveLength(0);
  });

  it("CT-04 admin이면 사람 절을 보이고 서버 manifest로 대상 목록을 만든다", async () => {
    const { calls } = mockCommands({ ...serverHandlers(link("admin")), list_members: () => members, get_server_manifest: () => manifest });
    const user = userEvent.setup();
    renderWithClient(<ShareView />);

    expect(await screen.findByText("invited@example.com")).toBeInTheDocument();
    await waitFor(() => expect(callsOf(calls, "get_server_manifest")).toHaveLength(1));
    await user.click(screen.getByRole("combobox", { name: "대상" }));
    expect(await screen.findByRole("option", { name: "폴더: 결제" })).toBeInTheDocument();
  });
});
