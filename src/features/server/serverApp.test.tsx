import { act, screen, waitFor, within } from "@testing-library/react";
import userEvent, { type UserEvent } from "@testing-library/user-event";
import { emit } from "@tauri-apps/api/event";
import { describe, expect, it, vi } from "vitest";
import App from "@/App";
import {
  ACCOUNT_CHANGED_EVENT,
  type Author,
  type DocFile,
  type ProjectInfo,
  type Role,
  type ServerLink,
  type ServerLinkState,
  type TreeNode,
} from "@/lib/ipc";
import { queryKeys } from "@/lib/queryKeys";
import { accountHandlers, appError, callsOf, mockCommands, serverHandlers, type IpcHandler } from "@/test/ipcMock";
import { renderWithClient } from "@/test/render";

// CT-10(문서 머리·제목·링크 갱신), CT-11(사이드바 메뉴·올리기 대화 상자). 셸 밖 기능 폴더는 가짜로 바꾼다.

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
vi.mock("@/features/settings/SettingsView", () => ({ SettingsView: () => null }));

const project: ProjectInfo = { path: "C:\\specs\\naesin", name: "내신인강", prefix: "NSI", docsRoot: "docs" };
const author: Author = { name: "김기획", email: "planner@example.com" };
const PATH = "결제/환불.md";
const NO_PERMISSION = "이 프로젝트의 권한이 없습니다";
const UPLOAD = "서버에 올리기";
const DOWNLOAD = "서버에서 받기";
// [Assumption] Plan에 문구가 없는 항목. 구현은 이 문구를 쓴다.
const UPLOAD_CONFIRM = "올리기";
const UPLOADING = "올리는 중입니다";
const UPLOADED = "서버에 올렸습니다";

const tree: TreeNode[] = [];

function link(role: Role | null, state: ServerLinkState = "fresh"): ServerLink {
  return { serverUrl: "https://spec.example.com", projectId: "Ab3dEf6hIj9kLm2nOp5qRs", role, grants: [], state };
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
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

async function renderMain(handlers: Record<string, IpcHandler> = {}, events = false) {
  const ipc = mockCommands(
    {
      get_project: () => project,
      get_recent_projects: () => [],
      get_tree: () => tree,
      get_status: () => ({ changedDocs: [], hasChanges: false }),
      get_author: () => author,
      read_doc: ({ path }) => makeDoc(path as string),
      ...accountHandlers(),
      ...serverHandlers(null),
      ...handlers,
    },
    { events },
  );
  const user = userEvent.setup();
  const rendered = renderWithClient(<App />);
  await screen.findByRole("button", { name: "가짜: 환불 열기" });
  return { ...ipc, ...rendered, user };
}

async function openDoc(user: UserEvent) {
  await user.click(screen.getByRole("button", { name: "가짜: 환불 열기" }));
  await screen.findByText(`열린 문서: ${PATH}`);
}

async function openProjectMenu(user: UserEvent) {
  await user.click(screen.getByRole("button", { name: /내신인강/ }));
  await screen.findByRole("menuitem", { name: "새 프로젝트" });
}

async function waitBriefly() {
  await act(() => new Promise((resolve) => setTimeout(resolve, 100)));
}

describe("서버 링크와 셸 (CT-10)", () => {
  it("CT-10 프로젝트를 열면 refresh_server_link를 1번 부르고 그 결과를 쓴다", async () => {
    const { calls, user } = await renderMain({
      get_server_link: () => link("owner"),
      refresh_server_link: () => link("owner", "revoked"),
    });

    await openDoc(user);

    expect(await screen.findByText(NO_PERMISSION)).toBeInTheDocument();
    await waitBriefly();
    expect(callsOf(calls, "refresh_server_link")).toHaveLength(1);
  });

  it("CT-10 revoked면 문서 머리에 '이 프로젝트의 권한이 없습니다'를 표시하고 제목을 바꿀 수 없다", async () => {
    const { user } = await renderMain(serverHandlers(link("editor", "revoked")));

    await openDoc(user);

    expect(await screen.findByText(NO_PERMISSION)).toBeInTheDocument();
    await waitFor(() => expect(screen.getByRole("textbox", { name: "문서 제목" })).toHaveAttribute("readonly"));
  });

  it("CT-10 project viewer면 문서 제목이 readOnly이다", async () => {
    const { user } = await renderMain(serverHandlers(link("viewer")));

    await openDoc(user);

    await waitFor(() => expect(screen.getByRole("textbox", { name: "문서 제목" })).toHaveAttribute("readonly"));
    expect(screen.queryByText(NO_PERMISSION)).not.toBeInTheDocument();
  });

  it("CT-10 링크가 없는 프로젝트는 기존처럼 제목을 바꿀 수 있다", async () => {
    const { user } = await renderMain(serverHandlers(null));

    await openDoc(user);
    await waitBriefly();

    expect(screen.getByRole("textbox", { name: "문서 제목" })).not.toHaveAttribute("readonly");
  });

  it("CT-10 account-changed를 받으면 링크를 다시 읽고 연결된 프로젝트면 refresh_server_link를 부른다", async () => {
    const { calls } = await renderMain(serverHandlers(link("editor")), true);
    await waitFor(() => expect(callsOf(calls, "refresh_server_link")).toHaveLength(1));
    const reads = callsOf(calls, "get_server_link").length;

    await act(async () => {
      await emit(ACCOUNT_CHANGED_EVENT);
    });

    await waitFor(() => expect(callsOf(calls, "refresh_server_link")).toHaveLength(2));
    await waitFor(() => expect(callsOf(calls, "get_server_link").length).toBeGreaterThan(reads));
  });
});

describe("사이드바 메뉴와 올리기 대화 상자 (CT-11)", () => {
  it("CT-11 링크가 없으면 프로젝트 메뉴에 '서버에 올리기'와 '서버에서 받기'가 있다", async () => {
    const { user } = await renderMain(serverHandlers(null));

    await openProjectMenu(user);

    expect(await screen.findByRole("menuitem", { name: UPLOAD })).toBeInTheDocument();
    expect(screen.getByRole("menuitem", { name: DOWNLOAD })).toBeInTheDocument();
  });

  it("CT-11 링크가 있으면 '서버에 올리기'는 없고 '서버에서 받기'는 있다", async () => {
    const { user } = await renderMain(serverHandlers(link("owner")));
    await waitBriefly();

    await openProjectMenu(user);

    expect(await screen.findByRole("menuitem", { name: DOWNLOAD })).toBeInTheDocument();
    expect(screen.queryByRole("menuitem", { name: UPLOAD })).not.toBeInTheDocument();
  });

  it("CT-11 사이드바 메뉴의 '서버에서 받기'는 받기 대화 상자를 연다", async () => {
    const { user } = await renderMain({ list_server_projects: () => [] });

    await openProjectMenu(user);
    await user.click(await screen.findByRole("menuitem", { name: DOWNLOAD }));

    expect(await screen.findByRole("dialog", { name: DOWNLOAD })).toBeInTheDocument();
  });

  it("CT-11 올리기: 확인 → 올리는 중(Esc·닫기 막음, 버튼 aria-disabled) → 성공 문구, 링크 저장과 목록 무효화", async () => {
    const upload = deferred<ServerLink>();
    const linked = link("owner");
    const { user, calls, queryClient } = await renderMain({ upload_project: () => upload.promise });
    queryClient.setQueryData(queryKeys.serverProjects, []);

    await openProjectMenu(user);
    await user.click(await screen.findByRole("menuitem", { name: UPLOAD }));
    const dialog = await screen.findByRole("dialog", { name: UPLOAD });
    await user.click(within(dialog).getByRole("button", { name: UPLOAD_CONFIRM }));

    await waitFor(() => expect(within(dialog).getByRole("status")).toHaveTextContent(UPLOADING));
    for (const button of within(dialog).getAllByRole("button")) {
      expect(button).toHaveAttribute("aria-disabled", "true");
    }
    await user.keyboard("{Escape}");
    expect(screen.getByRole("dialog", { name: UPLOAD })).toBeInTheDocument();
    expect(callsOf(calls, "upload_project")).toHaveLength(1);

    await act(async () => {
      upload.resolve(linked);
    });

    await waitFor(() => expect(within(dialog).getByRole("status")).toHaveTextContent(UPLOADED));
    expect(queryClient.getQueryData(queryKeys.serverLink)).toEqual(linked);
    expect(queryClient.getQueryState(queryKeys.serverProjects)?.isInvalidated).toBe(true);
  });

  it("CT-11 올리기가 실패하면 alert로 이유를 표시하고 다시 누를 수 있다", async () => {
    const { user } = await renderMain({
      upload_project: () => {
        throw appError("IO", "서버 내부 오류");
      },
    });

    await openProjectMenu(user);
    await user.click(await screen.findByRole("menuitem", { name: UPLOAD }));
    const dialog = await screen.findByRole("dialog", { name: UPLOAD });
    await user.click(within(dialog).getByRole("button", { name: UPLOAD_CONFIRM }));

    expect(await within(dialog).findByRole("alert")).toHaveTextContent("서버 내부 오류");
    expect(within(dialog).getByRole("button", { name: UPLOAD_CONFIRM })).not.toHaveAttribute("aria-disabled", "true");
  });
});
