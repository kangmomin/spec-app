import { act, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { DocEditor } from "@/features/editor/DocEditor";
import type { DocFile, DocMeta, Grant, ProjectInfo, Role, ServerLink, ServerLinkState, TreeNode } from "@/lib/ipc";
import { queryKeys } from "@/lib/queryKeys";
import { appError, callsOf, mockCommands, serverHandlers, type IpcHandler } from "@/test/ipcMock";
import { renderWithClient } from "@/test/render";

// CT-10 AC-16: 서버 권한이 편집이 아니면 편집기·도구 모음·속성이 읽기 전용이다. 속성 패널은 실제 컴포넌트를 쓴다.

const project: ProjectInfo = { path: "C:\\specs\\naesin", name: "내신인강", prefix: "NSI", docsRoot: "docs" };
const PAY = "결제/환불.md";
const ENR = "수강/수강권.md";
const BODY = "# 환불\n\n결제 후 7일 안에 환불한다.\n";
const READ_ONLY = "읽기 전용";

const meta: DocMeta = {
  id: "PAY-001",
  title: "환불",
  status: "review",
  version: "v1.0.0",
  features: [],
  related: [],
  qa: [],
};

const tree: TreeNode[] = [];

function link(role: Role | null, grants: Grant[] = [], state: ServerLinkState = "fresh"): ServerLink {
  return { serverUrl: "https://spec.example.com", projectId: "Ab3dEf6hIj9kLm2nOp5qRs", role, grants, state };
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((res) => {
    resolve = res;
  });
  return { promise, resolve };
}

type Setup = { serverLink?: Record<string, IpcHandler>; write?: IpcHandler };

async function renderEditor(path: string, { serverLink = serverHandlers(null), write }: Setup) {
  const ipc = mockCommands({
    get_project: () => project,
    read_doc: ({ path: p }) => ({ path: p as string, meta, body: BODY, metaError: null, hash: "hash-1" }) satisfies DocFile,
    write_doc: write ?? (() => ({ hash: "hash-2", written: true })),
    get_tree: () => tree,
    get_status: () => ({ changedDocs: [], hasChanges: false }),
    ...serverLink,
  });
  const user = userEvent.setup({ advanceTimers: vi.advanceTimersByTime });
  const view = renderWithClient(<DocEditor key={project.path + path} path={path} />);
  const body = await screen.findByLabelText("문서 본문");
  await waitFor(() => expect(body).toHaveTextContent("결제 후 7일 안에 환불한다."));
  return { ...ipc, ...view, user, body };
}

async function advance(ms: number) {
  await act(async () => {
    await vi.advanceTimersByTimeAsync(ms);
  });
}

function describedText(el: HTMLElement): string {
  const ids = (el.getAttribute("aria-describedby") ?? "").split(/\s+/).filter(Boolean);
  return ids.map((id) => document.getElementById(id)?.textContent ?? "").join(" ");
}

async function expectReadOnly(body: HTMLElement) {
  await waitFor(() => expect(body).toHaveAttribute("aria-readonly", "true"));
  expect(describedText(body)).toContain(READ_ONLY);
  // Why: 읽기 전용 본문도 키보드로 읽을 수 있어야 한다(RawDocView와 같음).
  expect(body).toHaveAttribute("tabindex", "0");
  // Why: 충돌 대화 상자(modal)가 열리면 바깥 요소가 aria-hidden이 된다. 그 상태에서도 같은 비활성 규칙을 확인한다.
  // aria-hidden 요소는 이름 계산에서 빠지므로 속성으로 찾는다.
  const group = document.querySelector<HTMLElement>('[role="group"][aria-label="편집 도구"]');
  expect(group).not.toBeNull();
  const tools = within(group!).getAllByRole("button", { hidden: true });
  expect(tools.length).toBeGreaterThan(0);
  for (const tool of tools) {
    expect(tool).toBeDisabled();
  }
  expect(screen.getByLabelText("적용 버전")).toBeDisabled();
}

async function expectEditable(body: HTMLElement) {
  await waitFor(() => expect(body).not.toHaveAttribute("aria-readonly", "true"));
  expect(within(screen.getByRole("group", { name: "편집 도구" })).getByRole("button", { name: "제목 1" })).toBeEnabled();
  expect(screen.getByRole("textbox", { name: "적용 버전" })).toBeEnabled();
}

beforeEach(() => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
});

afterEach(() => {
  vi.useRealTimers();
});

describe("DocEditor 읽기 전용 (CT-10, AC-16)", () => {
  it("CT-10 AC-16 project viewer면 본문·도구 모음·속성이 읽기 전용이고 입력해도 저장하지 않는다", async () => {
    const { body, user, calls } = await renderEditor(PAY, { serverLink: serverHandlers(link("viewer")) });

    await expectReadOnly(body);
    await user.type(body, "추가");
    await advance(1500);
    expect(callsOf(calls, "write_doc")).toHaveLength(0);
  });

  it("CT-10 링크가 없는 프로젝트는 기존처럼 편집하고 저장한다", async () => {
    const { body, user, calls } = await renderEditor(PAY, { serverLink: serverHandlers(null) });

    await expectEditable(body);
    await user.type(body, "추가 문장");
    await advance(1100);
    expect(callsOf(calls, "write_doc")).toHaveLength(1);
  });

  it("CT-10 project editor면 편집할 수 있다", async () => {
    const { body } = await renderEditor(PAY, { serverLink: serverHandlers(link("editor")) });

    await expectEditable(body);
  });

  it("CT-10 링크를 읽는 중이면 읽기 전용이다", async () => {
    const { body } = await renderEditor(PAY, {
      serverLink: { get_server_link: () => new Promise(() => {}), refresh_server_link: () => new Promise(() => {}) },
    });

    await expectReadOnly(body);
  });

  it("CT-10 링크 파일을 읽지 못하면(get_server_link 오류) 읽기 전용이다", async () => {
    const { body } = await renderEditor(PAY, {
      serverLink: {
        get_server_link: () => {
          throw appError("CONFIG_INVALID", "링크 파일을 읽을 수 없습니다");
        },
        refresh_server_link: () => {
          throw appError("CONFIG_INVALID", "링크 파일을 읽을 수 없습니다");
        },
      },
    });

    await expectReadOnly(body);
  });

  it("CT-10 revoked면 역할이 남아 있어도 읽기 전용이다", async () => {
    const { body } = await renderEditor(PAY, { serverLink: serverHandlers(link("owner", [], "revoked")) });

    await expectReadOnly(body);
  });

  it("CT-10 폴더 editor grant는 그 폴더 문서만 편집한다", async () => {
    const grants: Grant[] = [{ type: "folder", path: "결제", relation: "editor" }];
    const first = await renderEditor(PAY, { serverLink: serverHandlers(link(null, grants)) });
    await expectEditable(first.body);
    first.unmount();

    const second = await renderEditor(ENR, { serverLink: serverHandlers(link(null, grants)) });
    await expectReadOnly(second.body);
  });

  it("CT-10 Edit에서 View로 바뀌어도 남은 입력은 로컬에 저장한다", async () => {
    const { body, user, calls, queryClient } = await renderEditor(PAY, { serverLink: serverHandlers(link("editor")) });
    await expectEditable(body);

    await user.type(body, "남은 입력");
    act(() => {
      queryClient.setQueryData(queryKeys.serverLink, link("viewer"));
    });
    await advance(1100);

    const writes = callsOf(calls, "write_doc");
    expect(writes).toHaveLength(1);
    expect(writes[0].args).toMatchObject({ path: PAY, body: expect.stringContaining("남은 입력") });
    await expectReadOnly(body);
  });

  it("CT-10 읽기 전용이 되어도 충돌 대화 상자는 기존 버튼 3개를 쓸 수 있다", async () => {
    const gate = deferred<void>();
    const { body, user, queryClient } = await renderEditor(PAY, {
      serverLink: serverHandlers(link("editor")),
      write: async () => {
        await gate.promise;
        throw appError("CONFLICT");
      },
    });
    await expectEditable(body);

    await user.type(body, "충돌 입력");
    act(() => {
      queryClient.setQueryData(queryKeys.serverLink, link("viewer"));
    });
    await advance(1100);
    await act(async () => {
      gate.resolve();
    });

    const dialog = await screen.findByRole("alertdialog", { name: "다른 프로그램이 이 문서를 바꾸었습니다" });
    for (const name of ["나중에 고르기", "파일 내용 사용", "앱 내용 유지"]) {
      expect(within(dialog).getByRole("button", { name })).toBeEnabled();
    }
    await expectReadOnly(body);
  });

  it("CT-10 읽기 전용이면 속성의 '상태' 선택 상자도 비활성이다", async () => {
    const { body, user } = await renderEditor(PAY, { serverLink: serverHandlers(link("viewer")) });
    await expectReadOnly(body);

    const trigger = screen.getByRole("combobox", { name: "상태" });
    expect(trigger).toBeDisabled();
    await user.click(trigger);
    expect(screen.queryByRole("option")).not.toBeInTheDocument();
  });

  it("CT-10 편집 중 View로 바뀌면 status로 알리고 속성 입력란에 있던 포커스를 본문으로 옮긴다", async () => {
    const { body, user, queryClient } = await renderEditor(PAY, { serverLink: serverHandlers(link("editor")) });
    await expectEditable(body);
    const tool = within(screen.getByRole("group", { name: "편집 도구" })).getByRole("button", { name: "제목 1" });
    await user.click(screen.getByRole("textbox", { name: "적용 버전" }));

    act(() => {
      queryClient.setQueryData(queryKeys.serverLink, link("viewer"));
    });

    await expectReadOnly(body);
    expect(body).toHaveFocus();
    expect(tool).toBeDisabled();
    expect(screen.getByText("편집 권한이 없어져 읽기 전용이 되었습니다")).toHaveAttribute("role", "status");
    expect(describedText(screen.getByRole("group", { name: "편집 도구" }))).toContain(READ_ONLY);
  });

  it("CT-10 처음 열 때 읽기 전용이면 권한 변경을 알리지 않는다", async () => {
    const { body } = await renderEditor(PAY, { serverLink: serverHandlers(link("viewer")) });

    await expectReadOnly(body);
    expect(screen.queryByText("편집 권한이 없어져 읽기 전용이 되었습니다")).not.toBeInTheDocument();
  });
});
