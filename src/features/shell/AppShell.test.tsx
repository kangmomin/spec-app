import { act, screen, waitFor, within } from "@testing-library/react";
import userEvent, { type UserEvent } from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import App from "@/App";
import type { Author, DocFile, ProjectInfo, ServerLink, StatusInfo, TreeNode } from "@/lib/ipc";
import { registerSaveGuard, type FlushResult } from "@/lib/saveGuard";
import { appError, callsOf, mockCommands, serverHandlers, type IpcHandler } from "@/test/ipcMock";
import { renderWithClient } from "@/test/render";

type CloseEvent = { preventDefault: () => void };

// Tauri 창 API는 외부 의존성이다. 테스트가 창 닫기 요청을 직접 보낸다.
const win = vi.hoisted(() => ({
  closeHandler: null as null | ((event: CloseEvent) => unknown),
  destroy: vi.fn(async () => {}),
}));

vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({
    label: "main",
    onCloseRequested: async (handler: (event: CloseEvent) => unknown) => {
      win.closeHandler = handler;
      return () => {
        if (win.closeHandler === handler) win.closeHandler = null;
      };
    },
    destroy: win.destroy,
  }),
}));

// 다른 기능 폴더(tree, editor, properties, record, settings)는 가짜로 바꾼다. 셸의 동작만 검증한다.
vi.mock("@/features/tree/DocTree", async () => {
  const { useCurrentDoc } = await import("@/features/shell/CurrentDocContext");
  function FakeDocTree() {
    const { openDoc } = useCurrentDoc();
    return (
      <div>
        <button type="button" onClick={() => void openDoc("수강/수강권.md")}>
          가짜: 수강권 열기
        </button>
        <button type="button" onClick={() => void openDoc("결제/환불.md")}>
          가짜: 환불 열기
        </button>
      </div>
    );
  }
  return { DocTree: FakeDocTree };
});

vi.mock("@/features/editor/DocEditor", () => ({
  DocEditor: ({ path }: { path: string }) => (
    <div>
      <p>열린 문서: {path}</p>
      <textarea aria-label="문서 본문" />
    </div>
  ),
}));

vi.mock("@/features/properties/PropertiesPanel", () => ({ PropertiesPanel: () => null }));
vi.mock("@/features/record/RecordDialog", () => ({ RecordDialog: () => null }));
vi.mock("@/features/settings/SettingsView", () => ({ SettingsView: () => <h2>가짜 설정 화면</h2> }));
vi.mock("@/features/shell/ShareView", () => ({ ShareView: () => <h2>가짜 공유·권한 화면</h2> }));

const project: ProjectInfo = { path: "C:\\specs\\naesin", name: "내신인강", prefix: "NSI", docsRoot: "docs" };
const otherProject: ProjectInfo = { path: "C:\\specs\\other", name: "다른 프로젝트", prefix: "OTH", docsRoot: "docs" };
const author: Author = { name: "김기획", email: "planner@example.com" };
const PATH_A = "수강/수강권.md";
const PATH_B = "결제/환불.md";

function makeDoc(path: string): DocFile {
  const title = (path.split("/").pop() ?? path).replace(/\.md$/, "");
  return {
    path,
    meta: { id: "ENR-001", title, status: "draft", version: "", features: [], related: [], qa: [] },
    body: `# ${title}\n`,
    metaError: null,
    hash: `hash-${path}`,
  };
}

function docNode(path: string, id: string): TreeNode {
  const name = path.split("/").pop() ?? path;
  return { kind: "doc", name, path, prefix: null, id, title: name.replace(/\.md$/, ""), metaError: false, children: null };
}

const tree: TreeNode[] = [
  { kind: "folder", name: "결제", path: "결제", prefix: "PAY", id: null, title: null, metaError: false, children: [docNode(PATH_B, "PAY-001")] },
  { kind: "folder", name: "수강", path: "수강", prefix: "ENR", id: null, title: null, metaError: false, children: [docNode(PATH_A, "ENR-001")] },
];

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((res) => {
    resolve = res;
  });
  return { promise, resolve };
}

let unregister: (() => void) | null = null;

beforeEach(() => {
  win.closeHandler = null;
  win.destroy.mockClear();
});

afterEach(() => {
  unregister?.();
  unregister = null;
});

function installFakeGuard(log: string[], flushResult: () => Promise<FlushResult> = async () => ({ ok: true })) {
  const guard = {
    flush: vi.fn(async () => {
      log.push("flush");
      return flushResult();
    }),
    cancel: vi.fn(() => {
      log.push("cancel");
    }),
    pause: vi.fn(async () => {
      log.push("pause");
    }),
    resume: vi.fn(() => {
      log.push("resume");
    }),
    getPendingBody: vi.fn(() => "저장하지 못한 본문"),
  };
  unregister = registerSaveGuard(guard);
  return guard;
}

async function renderMain(overrides: Record<string, IpcHandler> = {}) {
  const world: { project: ProjectInfo | null; status: StatusInfo } = {
    project,
    status: { changedDocs: [], hasChanges: false },
  };
  const ipc = mockCommands({
    ...serverHandlers(),
    get_project: () => world.project,
    open_project: ({ path }) => {
      world.project = { ...otherProject, path: path as string };
      return world.project;
    },
    get_tree: () => tree,
    get_status: () => world.status,
    get_author: () => author,
    read_doc: ({ path }) => makeDoc(path as string),
    write_doc: () => ({ hash: "hash-2", written: true }),
    ...overrides,
  });
  const user = userEvent.setup();
  renderWithClient(<App />);
  await screen.findByRole("button", { name: "가짜: 수강권 열기" });
  return { ...ipc, user };
}

async function openFakeDoc(user: UserEvent, label: string, path: string) {
  await user.click(screen.getByRole("button", { name: `가짜: ${label} 열기` }));
  await screen.findByText(`열린 문서: ${path}`);
}

async function openOtherProject(user: UserEvent) {
  await user.click(screen.getByRole("button", { name: /내신인강/ }));
  await user.click(await screen.findByRole("menuitem", { name: "프로젝트 열기" }));
  const dialog = await screen.findByRole("dialog", { name: "프로젝트 열기" });
  await user.type(within(dialog).getByRole("textbox", { name: "폴더 경로" }), otherProject.path);
  await user.click(within(dialog).getByRole("button", { name: "열기" }));
}

// 처리기가 사용자 선택(SaveFailedDialog)까지 기다릴 수 있으므로 반환값을 기다리지 않는다.
function requestClose(event: CloseEvent) {
  act(() => {
    void win.closeHandler?.(event);
  });
}

async function waitBriefly() {
  await act(() => new Promise((resolve) => setTimeout(resolve, 100)));
}

describe("AppShell 문서 전환", () => {
  it("AC-05 문서를 바꾸기 전에 flush가 끝날 때까지 기다린다", async () => {
    const { user } = await renderMain();
    await openFakeDoc(user, "수강권", PATH_A);
    const gate = deferred<FlushResult>();
    const guard = installFakeGuard([], () => gate.promise);

    await user.click(screen.getByRole("button", { name: "가짜: 환불 열기" }));
    await waitFor(() => expect(guard.flush).toHaveBeenCalledTimes(1));
    expect(screen.getByText(`열린 문서: ${PATH_A}`)).toBeInTheDocument();

    await act(async () => gate.resolve({ ok: true }));
    expect(await screen.findByText(`열린 문서: ${PATH_B}`)).toBeInTheDocument();
  });

  it("AC-05 문서 전환 전 flush가 실패하면 SaveFailedDialog를 표시하고, 저장하지 않고 계속을 누르면 대기 데이터를 버리고 전환한다", async () => {
    const { user } = await renderMain();
    await openFakeDoc(user, "수강권", PATH_A);
    let pending = true;
    const guard = installFakeGuard([], async () =>
      pending ? { ok: false, error: appError("IO") } : { ok: true },
    );
    guard.cancel.mockImplementation(() => {
      pending = false;
    });

    await user.click(screen.getByRole("button", { name: "가짜: 환불 열기" }));
    const dialog = await screen.findByRole("alertdialog");
    await waitFor(() => expect(within(dialog).getByRole("button", { name: "다시 시도" })).toHaveFocus());
    expect(within(dialog).getByRole("button", { name: "내용 복사" })).toBeInTheDocument();
    expect(screen.getByText(`열린 문서: ${PATH_A}`)).toBeInTheDocument();

    await user.click(within(dialog).getByRole("button", { name: "저장하지 않고 계속" }));
    expect(await screen.findByText(`열린 문서: ${PATH_B}`)).toBeInTheDocument();
    expect(guard.cancel).toHaveBeenCalled();
    await waitFor(() => expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument());
  });

  it("AC-05 flush 실패 원인이 CONFLICT이면 SaveFailedDialog를 표시하지 않고 문서를 바꾸지 않는다", async () => {
    const { user } = await renderMain();
    await openFakeDoc(user, "수강권", PATH_A);
    const guard = installFakeGuard([], async () => ({ ok: false, error: appError("CONFLICT") }));

    await user.click(screen.getByRole("button", { name: "가짜: 환불 열기" }));
    await waitFor(() => expect(guard.flush).toHaveBeenCalledTimes(1));
    await waitBriefly();

    expect(screen.queryByRole("button", { name: "저장하지 않고 계속" })).not.toBeInTheDocument();
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
    expect(screen.getByText(`열린 문서: ${PATH_A}`)).toBeInTheDocument();
  });
});

describe("AppShell 내용 영역 전환", () => {
  it("AC-05 설정 화면을 열기 전에 flush가 끝날 때까지 기다린다", async () => {
    const { user } = await renderMain();
    await openFakeDoc(user, "수강권", PATH_A);
    const gate = deferred<FlushResult>();
    const guard = installFakeGuard([], () => gate.promise);

    await user.click(screen.getByRole("button", { name: "설정" }));
    await waitFor(() => expect(guard.flush).toHaveBeenCalledTimes(1));
    expect(screen.queryByRole("heading", { name: "가짜 설정 화면" })).not.toBeInTheDocument();

    await act(async () => gate.resolve({ ok: true }));
    expect(await screen.findByRole("heading", { name: "가짜 설정 화면" })).toBeInTheDocument();
  });

  it("CT-04 공유·권한 화면을 열기 전에 flush가 끝날 때까지 기다린다", async () => {
    const owner: ServerLink = {
      serverUrl: "https://spec.example.com",
      projectId: "Ab3dEf6hIj9kLm2nOp5qRs",
      role: "owner",
      grants: [],
      state: "fresh",
    };
    const { user } = await renderMain(serverHandlers(owner));
    await openFakeDoc(user, "수강권", PATH_A);
    const gate = deferred<FlushResult>();
    const guard = installFakeGuard([], () => gate.promise);

    await user.click(await screen.findByRole("button", { name: "공유·권한" }));
    await waitFor(() => expect(guard.flush).toHaveBeenCalledTimes(1));
    expect(screen.queryByRole("heading", { name: "가짜 공유·권한 화면" })).not.toBeInTheDocument();

    await act(async () => gate.resolve({ ok: true }));
    expect(await screen.findByRole("heading", { name: "가짜 공유·권한 화면" })).toBeInTheDocument();
  });
});

describe("AppShell 프로젝트 전환", () => {
  it("AC-05 다른 프로젝트를 열기 전에 flush 한다", async () => {
    const log: string[] = [];
    const { user, calls } = await renderMain({
      open_project: ({ path }) => {
        log.push("open_project");
        return { ...otherProject, path: path as string };
      },
    });
    await openFakeDoc(user, "수강권", PATH_A);
    installFakeGuard(log);

    await openOtherProject(user);

    await waitFor(() => expect(log).toContain("open_project"));
    expect(log).toEqual(["flush", "open_project"]);
    expect(callsOf(calls, "open_project")[0].args).toEqual({ path: otherProject.path });
  });

  it("AC-05 다른 프로젝트를 열면 편집기를 닫고 write_doc을 호출하지 않는다", async () => {
    const { user, calls } = await renderMain();
    await openFakeDoc(user, "수강권", PATH_A);

    await openOtherProject(user);

    expect(await screen.findByRole("button", { name: /다른 프로젝트/ })).toBeInTheDocument();
    expect(screen.queryByText(/열린 문서:/)).not.toBeInTheDocument();
    expect(callsOf(calls, "write_doc")).toHaveLength(0);
  });
});

describe("AppShell 창 닫기", () => {
  it("AC-05 창 닫기 요청은 닫기를 멈추고 flush가 성공한 다음 창을 닫는다", async () => {
    const log: string[] = [];
    win.destroy.mockImplementation(async () => {
      log.push("destroy");
    });
    const { user } = await renderMain();
    await openFakeDoc(user, "수강권", PATH_A);
    installFakeGuard(log);
    await waitFor(() => expect(win.closeHandler).not.toBeNull());

    const event = { preventDefault: vi.fn() };
    requestClose(event);

    await waitFor(() => expect(win.destroy).toHaveBeenCalledTimes(1));
    expect(event.preventDefault).toHaveBeenCalled();
    expect(log).toEqual(["flush", "destroy"]);
  });

  it("AC-05 문서가 삭제되어 flush가 실패하면 문서가 삭제되었습니다를 표시하고, 저장하지 않고 계속으로 창을 닫는다", async () => {
    const { user } = await renderMain();
    await openFakeDoc(user, "수강권", PATH_A);
    let pending = true;
    const guard = installFakeGuard([], async () =>
      pending ? { ok: false, error: appError("NOT_FOUND") } : { ok: true },
    );
    guard.cancel.mockImplementation(() => {
      pending = false;
    });
    await waitFor(() => expect(win.closeHandler).not.toBeNull());

    requestClose({ preventDefault: vi.fn() });

    const dialog = await screen.findByRole("alertdialog");
    expect(within(dialog).getByText(/문서가 삭제되었습니다/)).toBeInTheDocument();
    expect(win.destroy).not.toHaveBeenCalled();

    await user.click(within(dialog).getByRole("button", { name: "저장하지 않고 계속" }));
    await waitFor(() => expect(win.destroy).toHaveBeenCalledTimes(1));
    expect(guard.cancel).toHaveBeenCalled();
  });
});
