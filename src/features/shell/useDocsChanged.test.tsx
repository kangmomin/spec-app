import { emit } from "@tauri-apps/api/event";
import type { Editor } from "@tiptap/react";
import { act, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { DocEditor } from "@/features/editor/DocEditor";
import { useTree } from "@/features/tree/useTree";
import type { DocFile, DocMeta, ProjectInfo } from "@/lib/ipc";
import { appError, callsOf, mockCommands, serverHandlers } from "@/test/ipcMock";
import { renderWithClient } from "@/test/render";
import { useDocsChanged } from "./useDocsChanged";
import { useStatus } from "./useStatus";

// 속성 패널은 이 파일의 대상이 아니다. 본문 다시 읽기와 저장만 검증한다.
vi.mock("@/features/properties/PropertiesPanel", () => ({ PropertiesPanel: () => null }));

const unsupportedHook = vi.hoisted(() => ({ current: null as (() => void) | null }));

// Why: 표시할 수 없다고 판정한 순간을 테스트가 알도록 감싼다. 판정 결과는 바꾸지 않는다.
vi.mock("@/lib/markdown", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/markdown")>();
  return {
    ...actual,
    hasUnsupportedMarkdown: (body: string) => {
      const unsupported = actual.hasUnsupportedMarkdown(body);
      if (unsupported) unsupportedHook.current?.();
      return unsupported;
    },
  };
});

const project: ProjectInfo = { path: "C:\\specs\\naesin", name: "내신인강", prefix: "NSI", docsRoot: "docs" };
const PATH_A = "수강/수강권.md";
const PATH_B = "결제/환불.md";
const meta: DocMeta = {
  id: "ENR-001",
  title: "수강권",
  status: "draft",
  version: "",
  features: [],
  related: [],
  qa: [],
};

function docFile(path: string, body: string, hash: string): DocFile {
  return { path, meta, body, metaError: null, hash };
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((res) => {
    resolve = res;
  });
  return { promise, resolve };
}

type World = { docs: Record<string, DocFile>; readGate?: Promise<void> };

// Why: write_doc은 Rust처럼 baseHash가 파일의 현재 hash와 다르면 CONFLICT를 돌려준다.
function mockWorld(world: World) {
  return mockCommands(
    {
      ...serverHandlers(),
      get_project: () => project,
      get_tree: () => [],
      get_status: () => ({ changedDocs: [], hasChanges: false }),
      read_doc: async ({ path }) => {
        if (world.readGate) await world.readGate;
        const doc = world.docs[path as string];
        if (!doc) throw appError("NOT_FOUND");
        return doc;
      },
      write_doc: ({ path, body, baseHash }) => {
        const doc = world.docs[path as string];
        if (!doc) throw appError("NOT_FOUND");
        if (doc.hash !== baseHash) throw appError("CONFLICT");
        const hash = `${doc.hash}+`;
        world.docs[path as string] = { ...doc, body: body as string, hash };
        return { hash, written: true };
      },
    },
    { events: true },
  );
}

function Listener() {
  useDocsChanged();
  return null;
}

function Observers() {
  useTree();
  useStatus();
  return null;
}

async function emitDocsChanged(paths: string[]) {
  await act(async () => {
    await emit("docs-changed", { paths });
  });
}

async function advance(ms: number) {
  await act(async () => {
    await vi.advanceTimersByTimeAsync(ms);
  });
}

async function renderOpenDoc(world: World) {
  const ipc = mockWorld(world);
  const user = userEvent.setup({ advanceTimers: vi.advanceTimersByTime });
  renderWithClient(
    <>
      <Listener />
      <DocEditor path={PATH_A} />
    </>,
  );
  const body = await screen.findByLabelText("문서 본문");
  await waitFor(() => expect(body).toHaveTextContent("유예 기간 7일"));
  return { ...ipc, user, body };
}

// Why: 읽기 전용 화면으로 바뀌기 전의 순간에 입력 1번을 넣는다. React의 화면 갱신도 microtask라서,
// 판정 중에 넣은 microtask가 그보다 먼저 실행된다.
function typeOnceBeforeReadOnly(body: HTMLElement): { typed: boolean } {
  const state = { typed: false };
  unsupportedHook.current = () => {
    unsupportedHook.current = null;
    queueMicrotask(() => {
      (body as HTMLElement & { editor: Editor }).editor.commands.insertContent("한 글자");
      state.typed = true;
    });
  };
  return state;
}

beforeEach(() => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
});

afterEach(() => {
  unsupportedHook.current = null;
  vi.useRealTimers();
});

describe("useDocsChanged 트리와 변경 상태", () => {
  it("docs-changed 이벤트를 받으면 트리와 변경 상태를 다시 읽는다", async () => {
    const { calls } = mockWorld({ docs: {} });
    renderWithClient(
      <>
        <Listener />
        <Observers />
      </>,
    );
    await waitFor(() => expect(callsOf(calls, "get_status")).toHaveLength(1));
    await waitFor(() => expect(callsOf(calls, "get_tree")).toHaveLength(1));

    await emitDocsChanged([PATH_B]);

    await waitFor(() => expect(callsOf(calls, "get_tree")).toHaveLength(2));
    expect(callsOf(calls, "get_status")).toHaveLength(2);
  });

  it("StrictMode에서 effect가 두 번 실행되어도 이벤트 1번에 1번만 다시 읽는다", async () => {
    const { calls } = mockWorld({ docs: {} });
    // Why: wrapper 안쪽의 <StrictMode>는 React 19에서 첫 mount의 effect를 두 번 실행하지 않는다. root에서 켠다.
    renderWithClient(
      <>
        <Listener />
        <Observers />
      </>,
      { reactStrictMode: true },
    );
    await waitFor(() => expect(callsOf(calls, "get_tree").length).toBeGreaterThan(0));
    const before = callsOf(calls, "get_tree").length;

    await emitDocsChanged([PATH_B]);
    await waitFor(() => expect(callsOf(calls, "get_tree")).toHaveLength(before + 1));
    await advance(100);

    expect(callsOf(calls, "get_tree")).toHaveLength(before + 1);
  });

  it("언마운트한 뒤의 이벤트는 무시한다", async () => {
    const { calls } = mockWorld({ docs: {} });
    // Why: 트리를 계속 보는 화면을 남겨야 새는 listener가 있을 때 다시 읽기가 일어난다.
    function Harness({ listening }: { listening: boolean }) {
      return (
        <>
          {listening && <Listener />}
          <Observers />
        </>
      );
    }
    const { rerender } = renderWithClient(<Harness listening />);
    await waitFor(() => expect(callsOf(calls, "get_tree")).toHaveLength(1));

    rerender(<Harness listening={false} />);
    await emitDocsChanged([PATH_B]);
    await advance(100);

    expect(callsOf(calls, "get_tree")).toHaveLength(1);
    expect(callsOf(calls, "get_status")).toHaveLength(1);
  });
});

describe("useDocsChanged 열린 문서", () => {
  it("저장하지 않은 입력이 없으면 바뀐 파일 내용으로 다시 읽고 다음 저장은 새 hash를 쓴다", async () => {
    const world: World = { docs: { [PATH_A]: docFile(PATH_A, "# 수강권\n\n유예 기간 7일\n", "hash-1") } };
    const { user, body, calls } = await renderOpenDoc(world);

    world.docs[PATH_A] = docFile(PATH_A, "# 수강권\n\n유예 기간 14일\n", "hash-ai");
    await emitDocsChanged([PATH_A]);
    await waitFor(() => expect(body).toHaveTextContent("유예 기간 14일"));
    expect(body).not.toHaveTextContent("유예 기간 7일");

    await user.type(body, "추가 문장");
    await advance(1100);

    const writes = callsOf(calls, "write_doc");
    expect(writes).toHaveLength(1);
    expect(writes[0].args).toEqual(expect.objectContaining({ path: PATH_A, baseHash: "hash-ai" }));
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
  });

  it("저장하지 않은 입력이 있으면 입력을 남기고, 다음 저장은 이전 hash로 보내서 충돌 대화 상자를 연다", async () => {
    const world: World = { docs: { [PATH_A]: docFile(PATH_A, "# 수강권\n\n유예 기간 7일\n", "hash-1") } };
    const { user, body, calls } = await renderOpenDoc(world);

    await user.type(body, "추가 문장");
    world.docs[PATH_A] = docFile(PATH_A, "# 수강권\n\n유예 기간 14일\n", "hash-ai");
    await emitDocsChanged([PATH_A]);
    await advance(1100);

    expect(body).toHaveTextContent("추가 문장");
    expect(body).toHaveTextContent("유예 기간 7일");
    const writes = callsOf(calls, "write_doc");
    expect(writes.map((w) => w.args.baseHash)).toEqual(["hash-1"]);
    expect(world.docs[PATH_A].body).toBe("# 수강권\n\n유예 기간 14일\n");
    const dialog = await screen.findByRole("alertdialog");
    expect(within(dialog).getByRole("button", { name: "나중에 고르기" })).toBeInTheDocument();
  });

  it("파일을 다시 읽는 동안 들어온 입력은 덮지 않는다", async () => {
    const world: World = { docs: { [PATH_A]: docFile(PATH_A, "# 수강권\n\n유예 기간 7일\n", "hash-1") } };
    const { user, body, calls } = await renderOpenDoc(world);
    const gate = deferred<void>();
    world.readGate = gate.promise;
    world.docs[PATH_A] = docFile(PATH_A, "# 수강권\n\n유예 기간 14일\n", "hash-ai");

    await emitDocsChanged([PATH_A]);
    await waitFor(() => expect(callsOf(calls, "read_doc")).toHaveLength(2));
    await user.type(body, "추가 문장");
    world.readGate = undefined;
    await act(async () => gate.resolve());
    await advance(1100);

    expect(body).toHaveTextContent("추가 문장");
    expect(body).toHaveTextContent("유예 기간 7일");
    expect(callsOf(calls, "write_doc").map((w) => w.args.baseHash)).toEqual(["hash-1"]);
    expect(await screen.findByRole("alertdialog")).toBeInTheDocument();
  });

  it("다른 문서만 바뀌었으면 열린 문서를 다시 읽지 않는다", async () => {
    const world: World = { docs: { [PATH_A]: docFile(PATH_A, "# 수강권\n\n유예 기간 7일\n", "hash-1") } };
    const { calls } = await renderOpenDoc(world);

    await emitDocsChanged([PATH_B]);
    await advance(100);

    expect(callsOf(calls, "read_doc")).toHaveLength(1);
  });

  it("열린 문서가 삭제되면 편집기와 입력을 그대로 두고, 다음 저장에서 문서가 삭제되었습니다를 표시한다", async () => {
    const world: World = { docs: { [PATH_A]: docFile(PATH_A, "# 수강권\n\n유예 기간 7일\n", "hash-1") } };
    const { user, body } = await renderOpenDoc(world);

    delete world.docs[PATH_A];
    await emitDocsChanged([PATH_A]);
    await advance(100);
    expect(screen.getByLabelText("문서 본문")).toHaveTextContent("유예 기간 7일");

    await user.type(body, "추가 문장");
    await advance(1100);

    expect(body).toHaveTextContent("추가 문장");
    expect(await screen.findByRole("alert")).toHaveTextContent("저장하지 못했습니다. 문서가 삭제되었습니다");
  });

  it("읽기 전용으로 연 문서는 바뀐 파일 내용으로 다시 읽는다", async () => {
    const raw = "---\nid: [깨진 값\n---\n\n유예 기간 7일\n";
    const changedRaw = "---\nid: [깨진 값\n---\n\n유예 기간 14일\n";
    const world: World = {
      docs: { [PATH_A]: { path: PATH_A, meta: null, body: raw, metaError: "YAML 오류", hash: "hash-1" } },
    };
    await renderOpenDoc(world);
    expect(screen.getByText("속성을 읽을 수 없는 파일입니다. 읽기 전용입니다")).toBeInTheDocument();

    world.docs[PATH_A] = { path: PATH_A, meta: null, body: changedRaw, metaError: "YAML 오류", hash: "hash-ai" };
    await emitDocsChanged([]);

    await waitFor(() => expect(screen.getByLabelText("문서 본문")).toHaveTextContent("유예 기간 14일"));
  });

  const UNSUPPORTED_AI = "# 수강권\n\n![구성도](a.png)\n\nAI가 바꾼 본문\n";

  it("표시할 수 없는 내용으로 다시 읽은 직후의 입력은 편집기가 내려가도 AI 변경을 덮어쓰지 않는다", async () => {
    const world: World = { docs: { [PATH_A]: docFile(PATH_A, "# 수강권\n\n유예 기간 7일\n", "hash-1") } };
    const { body, calls } = await renderOpenDoc(world);
    const aiFile = docFile(PATH_A, UNSUPPORTED_AI, "hash-ai");
    world.docs[PATH_A] = aiFile;
    const input = typeOnceBeforeReadOnly(body);

    await emitDocsChanged([PATH_A]);
    await advance(1100);

    expect(input.typed).toBe(true);
    expect(screen.getByText("이 앱이 표시할 수 없는 내용이 있습니다. 읽기 전용입니다")).toBeInTheDocument();
    expect(callsOf(calls, "write_doc").map((w) => w.args.baseHash)).not.toContain("hash-ai");
    expect(world.docs[PATH_A]).toEqual(aiFile);
  });

  it("충돌에서 파일 내용 사용을 골랐는데 표시할 수 없는 내용이면, 그 직후의 입력이 AI 변경을 덮어쓰지 않는다", async () => {
    const world: World = { docs: { [PATH_A]: docFile(PATH_A, "# 수강권\n\n유예 기간 7일\n", "hash-1") } };
    const { user, body, calls } = await renderOpenDoc(world);
    await user.type(body, "추가 문장");
    const aiFile = docFile(PATH_A, UNSUPPORTED_AI, "hash-ai");
    world.docs[PATH_A] = aiFile;
    await advance(1100);
    const dialog = await screen.findByRole("alertdialog");
    const input = typeOnceBeforeReadOnly(body);

    await user.click(within(dialog).getByRole("button", { name: "파일 내용 사용" }));
    await advance(1100);

    expect(input.typed).toBe(true);
    expect(screen.getByText("이 앱이 표시할 수 없는 내용이 있습니다. 읽기 전용입니다")).toBeInTheDocument();
    expect(callsOf(calls, "write_doc").map((w) => w.args.baseHash)).not.toContain("hash-ai");
    expect(world.docs[PATH_A]).toEqual(aiFile);
  });
});
