import { act, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { DocFile, DocMeta, ProjectInfo, WriteResult } from "@/lib/ipc";
import { queryKeys } from "@/lib/queryKeys";
import { getSaveGuard, type FlushResult } from "@/lib/saveGuard";
import { appError, callsOf, mockCommands, serverHandlers, type IpcHandler } from "@/test/ipcMock";
import { renderWithClient } from "@/test/render";
import { DocEditor } from "./DocEditor";

// 속성 패널(U7)은 이 파일의 대상이 아니다. 본문 편집과 자동 저장만 검증한다.
vi.mock("@/features/properties/PropertiesPanel", () => ({ PropertiesPanel: () => null }));

const project: ProjectInfo = { path: "C:\\specs\\naesin", name: "내신인강", prefix: "NSI", docsRoot: "docs" };
const otherProject: ProjectInfo = { path: "C:\\specs\\other", name: "다른 프로젝트", prefix: "OTH", docsRoot: "docs" };

const PATH_A = "수강/수강권.md";
const PATH_B = "결제/환불.md";
const BODY_A = "# 수강권\n\n유예 기간 7일\n";

const metaA: DocMeta = {
  id: "ENR-001",
  title: "수강권",
  status: "review",
  version: "v1.1.0",
  features: ["결제"],
  related: ["PAY-001"],
  qa: [],
};
const metaB: DocMeta = { ...metaA, id: "PAY-001", title: "환불", related: [] };

function docFile(path: string, body: string, hash: string, meta: DocMeta = metaA): DocFile {
  return { path, meta, body, metaError: null, hash };
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((res) => {
    resolve = res;
  });
  return { promise, resolve };
}

type Setup = {
  docs: Record<string, DocFile>;
  write?: IpcHandler;
  getProject?: () => ProjectInfo | null;
};

function handlers({ docs, write, getProject }: Setup): Record<string, IpcHandler> {
  return {
    ...serverHandlers(),
    get_project: getProject ?? (() => project),
    read_doc: ({ path }) => {
      const doc = docs[path as string];
      if (!doc) throw appError("NOT_FOUND");
      return doc;
    },
    write_doc: write ?? (() => ({ hash: "hash-2", written: true })),
    get_tree: () => [],
    get_status: () => ({ changedDocs: [], hasChanges: false }),
  };
}

function editorKey(path: string) {
  return project.path + path;
}

async function renderEditor(path: string, setup: Setup, waitText = "유예 기간 7일") {
  const ipc = mockCommands(handlers(setup));
  const user = userEvent.setup({ advanceTimers: vi.advanceTimersByTime });
  const view = renderWithClient(<DocEditor key={editorKey(path)} path={path} />);
  const body = await screen.findByLabelText("문서 본문");
  await waitFor(() => expect(body).toHaveTextContent(waitText));
  return { ...ipc, ...view, user, body };
}

async function advance(ms: number) {
  await act(async () => {
    await vi.advanceTimersByTimeAsync(ms);
  });
}

beforeEach(() => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
});

afterEach(() => {
  vi.useRealTimers();
});

describe("DocEditor 자동 저장", () => {
  it("AC-05 입력을 멈추고 1초가 지나면 write_doc을 1번 호출하고 저장됨을 표시한다", async () => {
    const { user, body, calls } = await renderEditor(PATH_A, {
      docs: { [PATH_A]: docFile(PATH_A, BODY_A, "hash-1") },
    });

    await user.type(body, "추가 문장");
    await advance(900);
    expect(callsOf(calls, "write_doc")).toHaveLength(0);

    await advance(200);
    const writes = callsOf(calls, "write_doc");
    expect(writes).toHaveLength(1);
    expect(writes[0].args).toEqual({
      path: PATH_A,
      meta: metaA,
      body: expect.stringContaining("추가 문장"),
      baseHash: "hash-1",
    });
    expect(await screen.findByText("저장됨")).toBeInTheDocument();
  });

  it("AC-05 flush는 대기 중인 저장을 바로 실행하고 저장이 끝날 때까지 기다린다", async () => {
    const gate = deferred<WriteResult>();
    const { user, body, calls } = await renderEditor(PATH_A, {
      docs: { [PATH_A]: docFile(PATH_A, BODY_A, "hash-1") },
      write: () => gate.promise,
    });

    await user.type(body, "추가 문장");
    let result: FlushResult | undefined;
    const flushing = getSaveGuard()
      .flush()
      .then((r) => {
        result = r;
      });
    await advance(0);

    expect(callsOf(calls, "write_doc")).toHaveLength(1);
    expect(result).toBeUndefined();

    await act(async () => {
      gate.resolve({ hash: "hash-2", written: true });
      await flushing;
    });
    expect(result).toEqual({ ok: true });
  });

  it("AC-05 cancel은 대기 중인 저장을 버린다", async () => {
    const { user, body, calls } = await renderEditor(PATH_A, {
      docs: { [PATH_A]: docFile(PATH_A, BODY_A, "hash-1") },
    });

    await user.type(body, "추가 문장");
    act(() => getSaveGuard().cancel());
    await advance(2000);
    expect(callsOf(calls, "write_doc")).toHaveLength(0);

    let result: FlushResult | undefined;
    await act(async () => {
      result = await getSaveGuard().flush();
    });
    expect(result).toEqual({ ok: true });
    expect(callsOf(calls, "write_doc")).toHaveLength(0);
  });

  it("AC-05 pause는 저장을 멈추고 대기 데이터를 유지한다. resume 후 그 데이터를 저장한다", async () => {
    const { user, body, calls } = await renderEditor(PATH_A, {
      docs: { [PATH_A]: docFile(PATH_A, BODY_A, "hash-1") },
    });

    await user.type(body, "추가 문장");
    await act(() => getSaveGuard().pause());
    await advance(2000);
    expect(callsOf(calls, "write_doc")).toHaveLength(0);

    act(() => getSaveGuard().resume());
    await advance(1100);
    const writes = callsOf(calls, "write_doc");
    expect(writes).toHaveLength(1);
    expect(writes[0].args).toEqual(expect.objectContaining({ body: expect.stringContaining("추가 문장") }));
  });

  it("AC-05 pause는 실행 중인 저장이 끝날 때까지 기다린다", async () => {
    const gate = deferred<WriteResult>();
    const { user, body, calls } = await renderEditor(PATH_A, {
      docs: { [PATH_A]: docFile(PATH_A, BODY_A, "hash-1") },
      write: () => gate.promise,
    });

    await user.type(body, "추가 문장");
    await advance(1100);
    expect(callsOf(calls, "write_doc")).toHaveLength(1);

    let paused = false;
    const pausing = getSaveGuard()
      .pause()
      .then(() => {
        paused = true;
      });
    await advance(0);
    expect(paused).toBe(false);

    await act(async () => {
      gate.resolve({ hash: "hash-2", written: true });
      await pausing;
    });
    expect(paused).toBe(true);
  });

  it("AC-05 저장 실행 중의 입력은 다음 저장에서 새 해시를 baseHash로 보낸다(거짓 CONFLICT 없음)", async () => {
    // Rust write_doc처럼 디스크 해시와 baseHash가 다르면 CONFLICT를 던진다.
    let diskHash = "hash-1";
    let count = 0;
    const firstWrite = deferred<void>();
    const { user, body, calls } = await renderEditor(PATH_A, {
      docs: { [PATH_A]: docFile(PATH_A, BODY_A, "hash-1") },
      write: async ({ baseHash }) => {
        count += 1;
        const nth = count;
        if (baseHash !== diskHash) throw appError("CONFLICT");
        if (nth === 1) await firstWrite.promise;
        diskHash = `hash-${nth + 1}`;
        return { hash: diskHash, written: true };
      },
    });

    await user.type(body, "첫 입력");
    await advance(1100);
    expect(callsOf(calls, "write_doc")).toHaveLength(1);

    await user.type(body, "둘째 입력");
    await act(async () => {
      firstWrite.resolve();
    });
    await advance(1100);

    const writes = callsOf(calls, "write_doc");
    expect(writes).toHaveLength(2);
    expect(writes[1].args).toEqual(
      expect.objectContaining({ baseHash: "hash-2", body: expect.stringContaining("둘째 입력") }),
    );
    expect(await screen.findByText("저장됨")).toBeInTheDocument();
  });

  it("AC-05 현재 프로젝트와 projectPath가 다른 대기 데이터는 저장하지 않는다", async () => {
    let currentProject: ProjectInfo = project;
    const { user, body, calls, queryClient, unmount } = await renderEditor(PATH_A, {
      docs: { [PATH_A]: docFile(PATH_A, BODY_A, "hash-1") },
      getProject: () => currentProject,
    });

    await user.type(body, "추가 문장");
    currentProject = otherProject;
    act(() => {
      queryClient.clear();
      queryClient.setQueryData(queryKeys.project, otherProject);
    });
    unmount();
    await advance(2000);

    expect(callsOf(calls, "write_doc")).toHaveLength(0);
  });
});

describe("DocEditor 이름 변경 후 다시 읽기", () => {
  it("AC-06 새 경로로 다시 열면 read_doc을 실행하고 새 해시를 baseHash로 쓴다", async () => {
    const renamed = "수강/수강권 정책.md";
    const { calls, rerender } = await renderEditor(PATH_A, {
      docs: {
        [PATH_A]: docFile(PATH_A, BODY_A, "hash-1"),
        [renamed]: docFile(renamed, BODY_A, "hash-9", { ...metaA, title: "수강권 정책" }),
      },
    });

    rerender(<DocEditor key={editorKey(renamed)} path={renamed} />);
    await waitFor(() =>
      expect(callsOf(calls, "read_doc").map((c) => c.args.path)).toContain(renamed),
    );
    const body = await screen.findByLabelText("문서 본문");
    await waitFor(() => expect(body).toHaveTextContent("유예 기간 7일"));

    const user = userEvent.setup({ advanceTimers: vi.advanceTimersByTime });
    await user.type(body, "추가 문장");
    await advance(1100);

    const writes = callsOf(calls, "write_doc");
    expect(writes).toHaveLength(1);
    expect(writes[0].args).toEqual(expect.objectContaining({ path: renamed, baseHash: "hash-9" }));
  });
});

describe("DocEditor 읽기 전용", () => {
  it("EC-17 속성을 읽을 수 없는 파일은 안내 문구를 표시하고 입력을 받지 않는다", async () => {
    const raw = "---\nid: [깨진 값\n---\n\n유예 기간 7일\n";
    const broken: DocFile = { path: "깨진.md", meta: null, body: raw, metaError: "YAML 오류", hash: "hash-x" };
    const { user, body, calls } = await renderEditor("깨진.md", { docs: { "깨진.md": broken } });

    expect(screen.getByText("속성을 읽을 수 없는 파일입니다. 읽기 전용입니다")).toBeInTheDocument();
    await user.type(body, "추가 문장");
    await advance(2000);

    expect(body).not.toHaveTextContent("추가 문장");
    expect(callsOf(calls, "write_doc")).toHaveLength(0);
  });
});

describe("DocEditor 열기만 할 때", () => {
  it("EC-20 표와 체크 목록이 있는 문서를 열기만 하면 write_doc을 호출하지 않는다", async () => {
    // 편집기가 표기를 정리하는 Markdown(별표 목록, 좁은 표)을 일부러 사용한다.
    const body = "# 점검표\n\n* [ ] 첫째 항목\n* [x] 둘째 항목\n\n|이름|값|\n|-|-|\n|유예|14일|\n";
    const { calls, unmount } = await renderEditor(
      "점검표.md",
      { docs: { "점검표.md": docFile("점검표.md", body, "hash-1") } },
      "첫째 항목",
    );

    await advance(3000);
    unmount();
    await advance(1000);

    expect(callsOf(calls, "write_doc")).toHaveLength(0);
  });

  it("EC-20 문서 A를 열었다가 문서 B로 바꾸면 write_doc을 호출하지 않는다", async () => {
    const { calls, rerender, unmount } = await renderEditor(PATH_A, {
      docs: {
        [PATH_A]: docFile(PATH_A, BODY_A, "hash-1"),
        [PATH_B]: docFile(PATH_B, "# 환불\n\n환불은 7일 안에 한다\n", "hash-b", metaB),
      },
    });

    rerender(<DocEditor key={editorKey(PATH_B)} path={PATH_B} />);
    await waitFor(() => expect(screen.getByLabelText("문서 본문")).toHaveTextContent("환불은 7일 안에 한다"));
    await advance(3000);
    unmount();
    await advance(1000);

    expect(callsOf(calls, "write_doc")).toHaveLength(0);
  });
});

async function deferConflict() {
  const user = userEvent.setup({ advanceTimers: vi.advanceTimersByTime });
  const dialog = await screen.findByRole("alertdialog");
  await user.click(within(dialog).getByRole("button", { name: "나중에 고르기" }));
  await waitFor(() => expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument());
}

describe("DocEditor 충돌 선택 보류", () => {
  const conflictSetup: Setup = {
    docs: { [PATH_A]: docFile(PATH_A, BODY_A, "hash-1") },
    write: () => {
      throw appError("CONFLICT");
    },
  };

  it("EC-11 나중에 고르기 뒤에는 입력해도 자동 저장이 대화 상자를 다시 열지 않고 파일에 쓰지 않는다", async () => {
    const { user, body, calls } = await renderEditor(PATH_A, conflictSetup);
    await user.type(body, "첫 입력");
    await advance(1100);
    await deferConflict();

    await user.type(body, "둘째 입력");
    await advance(3000);

    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
    expect(callsOf(calls, "write_doc")).toHaveLength(1);
    expect(screen.getByText(/다른 프로그램이 이 문서를 바꾸었습니다/)).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "선택하기" }));
    expect(await screen.findByRole("alertdialog")).toBeInTheDocument();
    expect(callsOf(calls, "write_doc")).toHaveLength(1);
  });

  it("EC-11 나중에 고르기 뒤의 flush는 대화 상자를 다시 열고 CONFLICT를 돌려준다", async () => {
    const { user, body, calls } = await renderEditor(PATH_A, conflictSetup);
    await user.type(body, "첫 입력");
    await advance(1100);
    await deferConflict();

    let result: FlushResult | undefined;
    await act(async () => {
      result = await getSaveGuard().flush();
    });

    expect(result).toEqual({ ok: false, error: expect.objectContaining({ code: "CONFLICT" }) });
    expect(await screen.findByRole("alertdialog")).toBeInTheDocument();
    expect(callsOf(calls, "write_doc")).toHaveLength(1);
  });
});

describe("DocEditor 표시할 수 없는 Markdown", () => {
  it("C-8 이미지가 있는 문서는 안내 문구를 표시하고 입력해도 write_doc을 호출하지 않는다", async () => {
    const markdown = "# 도식\n\n![구성도](a.png)\n\n유예 기간 7일\n";
    const { user, body, calls } = await renderEditor("도식.md", {
      docs: { "도식.md": docFile("도식.md", markdown, "hash-1") },
    });

    expect(screen.getByText("이 앱이 표시할 수 없는 내용이 있습니다. 읽기 전용입니다")).toBeInTheDocument();
    expect(body).toHaveTextContent("![구성도](a.png)");
    await user.type(body, "추가 문장");
    await advance(2000);
    let result: FlushResult | undefined;
    await act(async () => {
      result = await getSaveGuard().flush();
    });

    expect(body).not.toHaveTextContent("추가 문장");
    expect(result).toEqual({ ok: true });
    expect(callsOf(calls, "write_doc")).toHaveLength(0);
  });
});
