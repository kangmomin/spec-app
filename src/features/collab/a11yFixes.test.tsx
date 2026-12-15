import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { useState } from "react";
import { describe, expect, it, vi } from "vitest";
import { DocEditor } from "@/features/editor/DocEditor";
import { RawDocView } from "@/features/editor/RawDocView";
import { RecordDialog } from "@/features/record/RecordDialog";
import { takeMainFocusRequest } from "@/features/shell/mainFocus";
import { EntryMenu, type EntryAction } from "@/features/tree/EntryMenu";
import type { CollabReason, DocFile, DocMeta, ProjectInfo, RecordInfo, ServerLink, SyncState, TreeNode } from "@/lib/ipc";
import { FakeRelay, installRelay, yState, type YMeta } from "@/test/collabMock";
import { callsOf, mockCommands, serverHandlers, type IpcHandler } from "@/test/ipcMock";
import { renderWithClient } from "@/test/render";
import { SyncNotices } from "./SyncNotices";
import { SyncSwitch } from "./SyncSwitch";

vi.mock("@/lib/ipc", async (importOriginal) => (await import("@/test/collabIpcMock")).collabIpcMock(importOriginal));

const current = vi.hoisted(() => ({ closeDoc: vi.fn() }));

vi.mock("@/features/shell/CurrentDocContext", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/features/shell/CurrentDocContext")>();
  return {
    ...actual,
    useCurrentDoc: () => ({ path: "결제/환불.md", docId: "PAY-001", openDoc: async () => {}, replacePath: () => {}, closeDoc: current.closeDoc }),
  };
});

const project: ProjectInfo = { path: "C:\\specs\\naesin", name: "내신인강", prefix: "NSI", docsRoot: "docs" };
const PAY = "결제/환불.md";
const Y_TEXT = "결제 후 7일 안에 환불한다.";
const Y_META: YMeta = { status: "review", version: "v1.0.0", features: [], related: [], qa: [] };
const fileMeta: DocMeta = { id: "PAY-001", title: "환불", ...Y_META };
const LINK: ServerLink = { serverUrl: "https://spec.example.com", projectId: "Ab3dEf6hIj9kLm2nOp5qRs", role: "editor", grants: [], state: "fresh" };

function describedText(el: Element): string {
  const ids = (el.getAttribute("aria-describedby") ?? "").split(/\s+/).filter(Boolean);
  return ids.map((id) => document.getElementById(id)?.textContent ?? "").join(" ");
}

async function settle() {
  await act(() => new Promise((resolve) => setTimeout(resolve, 50)));
}

type CollabSetup = { state?: SyncState; editable?: boolean; reason?: CollabReason; readDoc?: () => unknown };

function renderCollab({ state = "on", editable = true, reason, readDoc }: CollabSetup = {}) {
  current.closeDoc.mockClear();
  const relay = new FakeRelay(yState(`${Y_TEXT}\n`, Y_META), { editable, reason, docId: "PAY-001", title: "환불" });
  installRelay(relay);
  mockCommands({
    get_project: () => project,
    read_doc: readDoc ?? (({ path }) => ({ path: path as string, meta: fileMeta, body: "로컬 파일 본문\n", metaError: null, hash: "h1" }) satisfies DocFile),
    get_tree: () => [],
    get_status: () => ({ changedDocs: [], hasChanges: false }),
    get_sync_status: () => ({ enabled: state !== "off", state, pendingPaths: [] }),
    ...serverHandlers(LINK),
  });
  const user = userEvent.setup();
  const view = renderWithClient(
    <>
      <button type="button">바깥 버튼</button>
      <div role="tree" aria-label="문서 트리">
        <div role="treeitem" aria-selected="false" tabIndex={-1}>
          환불
        </div>
      </div>
      <SyncNotices />
      <DocEditor key={project.path + PAY} path={PAY} />
    </>,
  );
  return { ...view, relay, user };
}

async function findBody(text: string = Y_TEXT): Promise<HTMLElement> {
  await waitFor(() => expect(screen.getByLabelText("문서 본문")).toHaveTextContent(text));
  return screen.getByLabelText("문서 본문");
}

function sendReset(relay: FakeRelay, text: string) {
  act(() =>
    relay.send(relay.sessions[0].id, {
      kind: "reset",
      json: { session: "s-reset", editable: true },
      bin: yState(`${text}\n`, Y_META),
    }),
  );
}

describe("EntryMenu 비활성 이유", () => {
  const doc: TreeNode = { kind: "doc", name: "개요.md", path: "개요.md", prefix: null, id: "NSI-001", title: "개요", metaError: false, children: null };

  function Harness({ onSelect, reason }: { onSelect: (action: EntryAction) => void; reason: string }) {
    const [open, setOpen] = useState(false);
    return <EntryMenu node={doc} label="개요" open={open} onOpenChange={setOpen} onSelect={onSelect} getReturnElement={() => null} disabledReason={reason} />;
  }

  it("비활성 항목도 키보드로 갈 수 있고 이유를 aria-describedby로 읽으며 누름은 무시한다", async () => {
    const onSelect = vi.fn();
    const user = userEvent.setup();
    render(<Harness onSelect={onSelect} reason="sync를 켜야 합니다" />);

    await user.click(screen.getByRole("button", { name: "개요 메뉴" }));
    const menu = await screen.findByRole("menu");
    const items = within(menu).getAllByRole("menuitem");
    for (const item of items) {
      expect(item).toHaveAttribute("aria-disabled", "true");
      expect(describedText(item)).toBe("sync를 켜야 합니다");
    }

    await user.keyboard("{ArrowDown}");
    await waitFor(() => expect(items).toContain(document.activeElement));

    await user.click(within(menu).getByRole("menuitem", { name: "삭제" }));
    expect(onSelect).not.toHaveBeenCalled();
  });

  it("이유 글은 menu 안의 메뉴 아닌 자식으로 읽히지 않는다", async () => {
    const user = userEvent.setup();
    render(<Harness onSelect={() => {}} reason="sync를 켜야 합니다" />);

    await user.click(screen.getByRole("button", { name: "개요 메뉴" }));
    const menu = await screen.findByRole("menu");
    const reason = within(menu).getByText("sync를 켜야 합니다");
    expect(reason).toHaveAttribute("aria-hidden", "true");
  });
});

describe("SyncSwitch 바꾸는 중", () => {
  it("바꾸는 중에도 스위치의 포커스를 지키고 다시 눌러도 무시한다", async () => {
    let release!: () => void;
    const ipc = mockCommands({
      get_sync_status: () => ({ enabled: true, state: "on", pendingPaths: [] }),
      set_sync: () =>
        new Promise<null>((resolve) => {
          release = () => resolve(null);
        }),
    });
    const user = userEvent.setup();
    renderWithClient(<SyncSwitch />);

    const toggle = await screen.findByRole("switch", { name: "sync" });
    await user.click(toggle);

    await waitFor(() => expect(toggle).toHaveAttribute("aria-disabled", "true"));
    expect(toggle).not.toBeDisabled();
    expect(toggle).toHaveFocus();
    await user.click(toggle);
    expect(callsOf(ipc.calls, "set_sync")).toHaveLength(1);

    await act(async () => release());
    await waitFor(() => expect(toggle).not.toHaveAttribute("aria-disabled"));
    expect(toggle).toHaveFocus();
  });

  it("revoked 문구는 live region 밖에 보인다(문서 머리의 status가 알린다)", async () => {
    mockCommands({ get_sync_status: () => ({ enabled: true, state: "revoked", pendingPaths: [] }) });
    renderWithClient(<SyncSwitch />);

    const text = await screen.findByText("이 프로젝트의 권한이 없습니다");
    expect(text.closest('[role="status"], [role="alert"], [aria-live]')).toBeNull();
  });
});

describe("CollabEditor 다시 그릴 때 포커스", () => {
  it("reset이 와도 편집기 밖의 포커스는 빼앗지 않는다", async () => {
    const { relay, user } = renderCollab();
    await findBody();
    const outside = screen.getByRole("button", { name: "바깥 버튼" });
    await user.click(outside);

    sendReset(relay, "서버 상태로 다시 만든 본문");

    await findBody("서버 상태로 다시 만든 본문");
    await settle();
    expect(outside).toHaveFocus();
  });

  it("속성 패널에 포커스가 있었으면 reset 뒤 본문으로 되돌린다", async () => {
    const { relay, user } = renderCollab();
    await findBody();
    await user.click(screen.getByRole("textbox", { name: "적용 버전" }));

    sendReset(relay, "서버 상태로 다시 만든 본문");

    const body = await findBody("서버 상태로 다시 만든 본문");
    await waitFor(() => expect(body).toHaveFocus());
  });

  it("ready로 다시 그릴 때 본문에 있던 포커스를 되돌린다", async () => {
    const { relay } = renderCollab({ editable: false, reason: "connecting", state: "connecting" });
    const before = await findBody();
    act(() => before.focus());
    expect(before).toHaveFocus();

    act(() => relay.send(relay.sessions[0].id, { kind: "ready", json: { editable: true }, bin: yState("연결 뒤 받은 본문\n", Y_META) }));

    const body = await findBody("연결 뒤 받은 본문");
    expect(body).not.toBe(before);
    await waitFor(() => expect(body).toHaveFocus());
  });

  it("ready로 다시 그릴 때 편집기 밖의 포커스는 그대로 둔다", async () => {
    const { relay, user } = renderCollab({ editable: false, reason: "connecting", state: "connecting" });
    await findBody();
    const outside = screen.getByRole("button", { name: "바깥 버튼" });
    await user.click(outside);

    act(() => relay.send(relay.sessions[0].id, { kind: "ready", json: { editable: true }, bin: yState("연결 뒤 받은 본문\n", Y_META) }));

    await findBody("연결 뒤 받은 본문");
    await settle();
    expect(outside).toHaveFocus();
  });
});

describe("CollabEditor gone 포커스 요청", () => {
  it("포커스가 편집기·트리 밖이면 주 영역 포커스를 요청하지 않는다", async () => {
    const { relay, user } = renderCollab();
    await findBody();
    await user.click(screen.getByRole("button", { name: "바깥 버튼" }));
    takeMainFocusRequest();

    act(() => relay.send(relay.sessions[0].id, { kind: "gone", json: { reason: "deleted" } }));

    await waitFor(() => expect(current.closeDoc).toHaveBeenCalledTimes(1));
    expect(takeMainFocusRequest()).toBe(false);
  });

  it.each([
    ["편집기", () => screen.getByLabelText("문서 본문")],
    ["트리", () => screen.getByRole("treeitem", { name: "환불" })],
  ] as const)("포커스가 %s 안이면 주 영역 포커스를 요청한다", async (_where, target) => {
    const { relay } = renderCollab();
    await findBody();
    act(() => target().focus());
    takeMainFocusRequest();

    act(() => relay.send(relay.sessions[0].id, { kind: "gone", json: { reason: "hidden" } }));

    await waitFor(() => expect(current.closeDoc).toHaveBeenCalledTimes(1));
    expect(takeMainFocusRequest()).toBe(true);
  });
});

describe("문서를 읽는 중", () => {
  it("읽는 중 문구는 role=status 안에 있다", async () => {
    renderCollab({ editable: false, reason: "unsupported", readDoc: () => new Promise(() => {}) });

    await waitFor(() =>
      expect(screen.queryAllByRole("status").some((el) => el.textContent?.includes("문서를 읽는 중입니다"))).toBe(true),
    );
  });
});

describe("RawDocView", () => {
  it("읽기 전용 원문은 textbox가 아니라 이름 있는 document이다", () => {
    const file: DocFile = { path: PAY, meta: fileMeta, body: "원문\n", metaError: null, hash: "h1" };
    mockCommands({});
    renderWithClient(<RawDocView path={PAY} file={file} notice="읽기 전용입니다" />);

    expect(screen.getByRole("document", { name: "문서 본문" })).toHaveTextContent("원문");
    expect(screen.queryByRole("textbox", { name: "문서 본문" })).not.toBeInTheDocument();
  });
});

describe("RecordDialog 결과", () => {
  function renderDialog(recordChanges: IpcHandler) {
    mockCommands({
      get_project: () => project,
      get_status: () => ({ changedDocs: [PAY], hasChanges: true }),
      get_author: () => null,
      get_sync_status: () => null,
      record_changes: recordChanges,
      ...serverHandlers(null),
    });
    const user = userEvent.setup();
    renderWithClient(<RecordDialog open onOpenChange={() => {}} />);
    return user;
  }

  async function record(user: ReturnType<typeof userEvent.setup>) {
    await user.type(await screen.findByRole("textbox", { name: "변경 사유" }), "환불 기간 변경");
    await user.click(screen.getByRole("button", { name: "기록" }));
  }

  it("변경 사유 입력란은 aria-required이다", async () => {
    renderDialog(() => ({ commitId: "c0ffee", fileCount: 1 }));

    expect(await screen.findByRole("textbox", { name: "변경 사유" })).toHaveAttribute("aria-required", "true");
  });

  it("빈 status를 먼저 두고 skipped 결과는 그 안에 채우며, 닫기 버튼이 결과를 설명으로 읽는다", async () => {
    const user = renderDialog((): RecordInfo => ({ commitId: "c0ffee", fileCount: 1, skipped: [{ path: "결제/큰문서.md", code: "TOO_LARGE" }] }));

    const dialog = await screen.findByRole("dialog", { name: "변경 기록" });
    const status = within(dialog).getByRole("status");
    expect(status).toBeEmptyDOMElement();

    await record(user);

    await waitFor(() => expect(status).toHaveTextContent("1개 문서는 너무 커서 기록하지 않았습니다: 결제/큰문서.md"));
    const close = within(dialog).getByRole("button", { name: "닫기" });
    expect(describedText(close)).toContain("너무 커서 기록하지 않았습니다");
  });

  it("UNSUPPORTED는 지원하지 않는 형식 문구로 따로 보인다", async () => {
    const user = renderDialog(
      (): RecordInfo => ({
        commitId: "c0ffee",
        fileCount: 1,
        skipped: [
          { path: "결제/큰문서.md", code: "TOO_LARGE" },
          { path: "결제/표.md", code: "UNSUPPORTED" },
          { path: "수강/그림.md", code: "UNSUPPORTED" },
        ],
      }),
    );

    await record(user);

    const status = await screen.findByText(/지원하지 않는 형식/);
    expect(status).toHaveTextContent("2개 문서는 편집기가 지원하지 않는 형식이라 기록하지 않았습니다: 결제/표.md, 수강/그림.md");
    expect(screen.getByText(/너무 커서/)).toHaveTextContent("1개 문서는 너무 커서 기록하지 않았습니다: 결제/큰문서.md");
  });

  it("UNSUPPORTED만 있으면 너무 커서 문구를 보이지 않는다", async () => {
    const user = renderDialog((): RecordInfo => ({ commitId: "c0ffee", fileCount: 1, skipped: [{ path: "결제/표.md", code: "UNSUPPORTED" }] }));

    await record(user);

    await screen.findByText("1개 문서는 편집기가 지원하지 않는 형식이라 기록하지 않았습니다: 결제/표.md");
    expect(screen.queryByText(/너무 커서/)).not.toBeInTheDocument();
  });
});
