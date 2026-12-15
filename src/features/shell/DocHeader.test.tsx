import { act, screen, waitFor } from "@testing-library/react";
import userEvent, { type UserEvent } from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";
import App from "@/App";
import type { Author, DocFile, ErrorCode, ProjectInfo, StatusInfo, TreeNode } from "@/lib/ipc";
import { registerSaveGuard } from "@/lib/saveGuard";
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
vi.mock("@/features/settings/SettingsView", () => ({ SettingsView: () => null }));

const project: ProjectInfo = { path: "C:\\specs\\naesin", name: "내신인강", prefix: "NSI", docsRoot: "docs" };
const author: Author = { name: "김기획", email: "planner@example.com" };
const PATH_A = "수강/수강권.md";
const PATH_B = "결제/환불.md";
const RENAMED = "수강/수강권 정책.md";

function titleOf(path: string) {
  return (path.split("/").pop() ?? path).replace(/\.md$/, "");
}

function makeDoc(path: string): DocFile {
  const title = titleOf(path);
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
  return { kind: "doc", name, path, prefix: null, id, title: titleOf(path), metaError: false, children: null };
}

const tree: TreeNode[] = [
  { kind: "folder", name: "결제", path: "결제", prefix: "PAY", id: null, title: null, metaError: false, children: [docNode(PATH_B, "PAY-001")] },
  { kind: "folder", name: "수강", path: "수강", prefix: "ENR", id: null, title: null, metaError: false, children: [docNode(PATH_A, "ENR-001")] },
];

// Rust rename_entry처럼 같은 폴더 안의 새 경로를 돌려준다.
const renameInPlace: IpcHandler = ({ path, newName }) => {
  const dir = (path as string).split("/").slice(0, -1).join("/");
  return `${dir ? `${dir}/` : ""}${newName as string}.md`;
};

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((res) => {
    resolve = res;
  });
  return { promise, resolve };
}

let unregister: (() => void) | null = null;

afterEach(() => {
  unregister?.();
  unregister = null;
});

function installFakeGuard(log: string[]) {
  const guard = {
    flush: vi.fn(async () => {
      log.push("flush");
      return { ok: true } as const;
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
    getPendingBody: vi.fn(() => null),
  };
  unregister = registerSaveGuard(guard);
  return guard;
}

type Options = { status?: StatusInfo; handlers?: Record<string, IpcHandler> };

async function renderMain({ status = { changedDocs: [], hasChanges: false }, handlers = {} }: Options = {}) {
  const ipc = mockCommands({
    ...serverHandlers(),
    get_project: () => project,
    get_tree: () => tree,
    get_status: () => status,
    get_author: () => author,
    read_doc: ({ path }) => makeDoc(path as string),
    write_doc: () => ({ hash: "hash-2", written: true }),
    ...handlers,
  });
  const user = userEvent.setup();
  renderWithClient(<App />);
  await screen.findByRole("button", { name: "가짜: 수강권 열기" });
  return { ...ipc, user };
}

async function openTitleOfA(user: UserEvent) {
  await user.click(screen.getByRole("button", { name: "가짜: 수강권 열기" }));
  await screen.findByText(`열린 문서: ${PATH_A}`);
  const title = await screen.findByRole("textbox", { name: "문서 제목" });
  await waitFor(() => expect(title).toHaveValue("수강권"));
  return title;
}

describe("DocHeader 기록 상태", () => {
  it.each([
    { changedDocs: [PATH_A, PATH_B], hasChanges: true, text: "기록 안 한 변경 2건" },
    { changedDocs: [], hasChanges: false, text: "기록 안 한 변경 0건" },
  ])("AC-08 머리말에 $text 를 표시한다", async ({ changedDocs, hasChanges, text }) => {
    await renderMain({ status: { changedDocs, hasChanges } });

    expect(await screen.findByText(text)).toBeInTheDocument();
  });

  it("AC-08 문서가 아닌 변경만 있으면 문서 외 변경 있음을 표시하고 변경 기록 버튼은 활성이다", async () => {
    await renderMain({ status: { changedDocs: [], hasChanges: true } });

    expect(await screen.findByText("문서 외 변경 있음")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "변경 기록" })).toBeEnabled();
  });

  it("EC-04 변경이 없으면 변경 기록 버튼이 비활성이고 이유를 표시한다", async () => {
    await renderMain({ status: { changedDocs: [], hasChanges: false } });

    expect(await screen.findByText("기록할 변경이 없습니다")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "변경 기록" })).toBeDisabled();
  });
});

describe("DocHeader 제목 변경", () => {
  it("AC-06 Enter를 누르면 rename_entry를 1번 호출하고 현재 문서를 새 경로로 바꾼다", async () => {
    const { user, calls } = await renderMain({ handlers: { rename_entry: renameInPlace } });
    const title = await openTitleOfA(user);

    await user.clear(title);
    await user.type(title, "수강권 정책{Enter}");
    expect(await screen.findByText(`열린 문서: ${RENAMED}`)).toBeInTheDocument();
    await user.tab();

    expect(callsOf(calls, "rename_entry")).toEqual([
      { cmd: "rename_entry", args: { path: PATH_A, newName: "수강권 정책" } },
    ]);
  });

  it("AC-06 포커스가 떠나면 rename_entry를 1번 호출한다", async () => {
    const { user, calls } = await renderMain({ handlers: { rename_entry: renameInPlace } });
    const title = await openTitleOfA(user);

    await user.clear(title);
    await user.type(title, "수강권 정책");
    await user.click(screen.getByRole("textbox", { name: "문서 본문" }));

    expect(await screen.findByText(`열린 문서: ${RENAMED}`)).toBeInTheDocument();
    expect(callsOf(calls, "rename_entry")).toEqual([
      { cmd: "rename_entry", args: { path: PATH_A, newName: "수강권 정책" } },
    ]);
  });

  it("AC-06 Esc를 누르면 이름 변경을 취소하고 이전 제목으로 되돌린다", async () => {
    const { user, calls } = await renderMain({ handlers: { rename_entry: renameInPlace } });
    const title = await openTitleOfA(user);

    await user.clear(title);
    await user.type(title, "다른 이름{Escape}");
    expect(screen.getByRole("textbox", { name: "문서 제목" })).toHaveValue("수강권");
    await user.tab();
    await act(() => new Promise((resolve) => setTimeout(resolve, 100)));

    expect(callsOf(calls, "rename_entry")).toHaveLength(0);
    expect(screen.getByText(`열린 문서: ${PATH_A}`)).toBeInTheDocument();
  });

  it.each<{ code: ErrorCode; input: string }>([
    { code: "NAME_INVALID", input: "수강권?" },
    { code: "PATH_EXISTS", input: "환불" },
  ])("AC-06 $code 이면 입력란 아래에 오류를 표시하고 이전 제목으로 되돌린다", async ({ code, input }) => {
    const { user } = await renderMain({
      handlers: {
        rename_entry: () => {
          throw appError(code);
        },
      },
    });
    const title = await openTitleOfA(user);

    await user.clear(title);
    await user.type(title, `${input}{Enter}`);

    await waitFor(() =>
      expect(screen.getByRole("textbox", { name: "문서 제목" })).toHaveAccessibleDescription(/.+/),
    );
    expect(screen.getByRole("textbox", { name: "문서 제목" })).toHaveValue("수강권");
    expect(screen.getByText(`열린 문서: ${PATH_A}`)).toBeInTheDocument();
  });

  it("AC-06 제목 포커스가 떠난 직후의 본문 입력을 버리지 않는다(flush 후 rename_entry, cancel 없음)", async () => {
    const log: string[] = [];
    const { user } = await renderMain({
      handlers: {
        rename_entry: (args) => {
          log.push("rename_entry");
          return renameInPlace(args);
        },
      },
    });
    const title = await openTitleOfA(user);
    const guard = installFakeGuard(log);

    await user.clear(title);
    await user.type(title, "수강권 정책");
    await user.click(screen.getByRole("textbox", { name: "문서 본문" }));
    await user.keyboard("본문 입력");

    await waitFor(() => expect(log).toContain("rename_entry"));
    expect(log.slice(0, 2)).toEqual(["flush", "rename_entry"]);
    expect(guard.cancel).not.toHaveBeenCalled();
  });

  it("AC-06 제목 포커스 이탈과 문서 B 선택이 함께 일어나면 B가 열린다", async () => {
    const gate = deferred<string>();
    const { user, calls } = await renderMain({ handlers: { rename_entry: () => gate.promise } });
    const title = await openTitleOfA(user);

    await user.clear(title);
    await user.type(title, "수강권 정책");
    await user.click(screen.getByRole("button", { name: "가짜: 환불 열기" }));
    await waitFor(() => expect(callsOf(calls, "rename_entry")).toHaveLength(1));

    await act(async () => gate.resolve(RENAMED));
    expect(await screen.findByText(`열린 문서: ${PATH_B}`)).toBeInTheDocument();
    await act(() => new Promise((resolve) => setTimeout(resolve, 100)));
    expect(screen.getByText(`열린 문서: ${PATH_B}`)).toBeInTheDocument();
  });
});
