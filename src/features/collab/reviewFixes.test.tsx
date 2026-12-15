import { QueryClientProvider } from "@tanstack/react-query";
import { act, renderHook, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { ReactNode } from "react";
import { describe, expect, it, vi } from "vitest";
import { DocEditor } from "@/features/editor/DocEditor";
import { takeMainFocusRequest } from "@/features/shell/mainFocus";
import { collabPush } from "@/lib/ipc";
import type { CollabReason, DocFile, DocMeta, ProjectInfo, ServerLink, SyncState } from "@/lib/ipc";
import { createQueryClient } from "@/lib/queryClient";
import { appendParagraph, FakeRelay, installRelay, yState, type YMeta } from "@/test/collabMock";
import { appError, mockCommands, serverHandlers } from "@/test/ipcMock";
import { renderWithClient } from "@/test/render";
import { Presence } from "./Presence";
import { useOpenDocPresence } from "./presenceStore";
import { SyncNotices } from "./SyncNotices";
import { useCollabDoc } from "./useCollabDoc";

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

type Setup = { state?: SyncState; editable?: boolean; reason?: CollabReason; readDoc?: () => unknown };

function renderCollab({ state = "on", editable = true, reason, readDoc }: Setup = {}) {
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
  const view = renderWithClient(
    <>
      <SyncNotices />
      <SidebarPresence />
      <DocEditor key={project.path + PAY} path={PAY} />
    </>,
  );
  return { ...view, relay };
}

// Why: 사이드바와 같은 방법(저장소 + Presence)으로 그린다. 사이드바 전체는 이 파일의 대상이 아니다.
function SidebarPresence() {
  return (
    <aside aria-label="사이드바">
      <Presence users={useOpenDocPresence()} className="px-4" />
    </aside>
  );
}

function describedText(el: HTMLElement): string {
  const ids = (el.getAttribute("aria-describedby") ?? "").split(/\s+/).filter(Boolean);
  return ids.map((id) => document.getElementById(id)?.textContent ?? "").join(" ");
}

async function settle() {
  await act(() => new Promise((resolve) => setTimeout(resolve, 50)));
}

describe("CollabEditor gone", () => {
  it.each(["deleted", "hidden"] as const)("gone{%s}이면 알린 뒤 편집기를 닫고 주 영역 포커스를 요청한다", async (reason) => {
    const { relay } = renderCollab();
    await screen.findByLabelText("문서 본문");
    takeMainFocusRequest();

    act(() => relay.send(relay.sessions[0].id, { kind: "gone", json: { reason } }));

    await waitFor(() => expect(current.closeDoc).toHaveBeenCalledTimes(1));
    expect(takeMainFocusRequest()).toBe(true);
  });

  it("gone{unsupported}이면 닫지 않고 읽기 전용 원문을 보인다", async () => {
    const { relay } = renderCollab();
    await screen.findByLabelText("문서 본문");

    act(() => relay.send(relay.sessions[0].id, { kind: "gone", json: { reason: "unsupported" } }));

    await waitFor(() => expect(screen.getByLabelText("문서 본문").tagName).toBe("PRE"));
    expect(describedText(screen.getByLabelText("문서 본문"))).toContain("이 문서에는 편집기가 지원하지 않는 내용이 있어 읽기 전용입니다");
    expect(current.closeDoc).not.toHaveBeenCalled();
  });
});

describe("CollabEditor 이유 문구(로컬 Y 없음)", () => {
  it.each([
    ["signedOut", "서버에 로그인하면 함께 편집할 수 있습니다"],
    ["revoked", "이 프로젝트의 권한이 없습니다"],
  ] as const)("noLocalState + %s → '%s'", async (state, text) => {
    renderCollab({ editable: false, reason: "noLocalState", state });

    const body = await screen.findByLabelText("문서 본문");
    await waitFor(() => expect(describedText(body)).toContain(text));
    expect(describedText(body)).not.toContain("sync를 켜면");
  });
});

describe("CollabEditor 원문 읽는 중", () => {
  it("읽기 전용 원문 파일을 읽는 동안 오류 대신 '읽는 중'을 보인다", async () => {
    renderCollab({ editable: false, reason: "unsupported", readDoc: () => new Promise(() => {}) });

    await screen.findByText("문서를 읽는 중입니다");
    await settle();
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });
});

describe("함께 보는 사람(사이드바)", () => {
  it("열린 문서의 presence를 사이드바에도 live region이 아닌 곳에 보이고, 닫으면 지운다", async () => {
    const { relay, unmount } = renderCollab();
    await screen.findByLabelText("문서 본문");

    act(() => relay.send(relay.sessions[0].id, { kind: "presence", json: { users: [{ id: "u_2", name: "이개발" }] } }));

    const sidebar = screen.getByRole("complementary", { name: "사이드바" });
    await waitFor(() => expect(sidebar).toHaveTextContent("함께 보는 사람: 이개발"));
    expect(sidebar.querySelector('[role="status"], [role="alert"], [aria-live]')).toBeNull();
    unmount();

    function Probe() {
      return <p>{useOpenDocPresence().length}명</p>;
    }
    renderWithClient(<Probe />);
    expect(screen.getByText("0명")).toBeInTheDocument();
  });
});

describe("sync 상태를 읽지 못한 연결된 프로젝트", () => {
  it("오류와 다시 읽기를 보이고, 누르면 sync 상태를 다시 읽는다", async () => {
    let fail = true;
    const { calls } = mockCommands({
      get_project: () => project,
      read_doc: ({ path }) => ({ path: path as string, meta: fileMeta, body: "로컬 파일 본문\n", metaError: null, hash: "h1" }) satisfies DocFile,
      get_tree: () => [],
      get_status: () => ({ changedDocs: [], hasChanges: false }),
      get_sync_status: () => {
        if (fail) throw appError("IO", "링크 파일을 잠깐 읽지 못했습니다");
        return { enabled: true, state: "on", pendingPaths: [] };
      },
      ...serverHandlers(LINK),
    });
    installRelay(new FakeRelay(yState(`${Y_TEXT}\n`, Y_META)));
    const user = userEvent.setup();
    renderWithClient(<DocEditor key={project.path + PAY} path={PAY} />);

    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("sync 상태를 읽지 못했습니다");
    fail = false;
    await user.click(screen.getByRole("button", { name: "다시 읽기" }));

    await waitFor(() => expect(screen.getByLabelText("문서 본문")).toHaveTextContent(Y_TEXT));
    expect(calls.filter((c) => c.cmd === "get_sync_status").length).toBeGreaterThan(1);
  });
});

describe("useCollabDoc 보내기", () => {
  function openHook(canSend: boolean) {
    const relay = new FakeRelay(yState(`${Y_TEXT}\n`, Y_META));
    installRelay(relay);
    mockCommands({ ...serverHandlers(LINK), get_sync_status: () => ({ enabled: true, state: "on", pendingPaths: [] }) });
    const client = createQueryClient();
    const wrapper = ({ children }: { children: ReactNode }) => <QueryClientProvider client={client}>{children}</QueryClientProvider>;
    const hook = renderHook(() => useCollabDoc(PAY, "PAY-001", canSend), { wrapper });
    return { relay, hook };
  }

  it("링크 권한으로 바꿀 수 없으면 서버가 editable이라 해도 로컬 변경을 보내지 않는다", async () => {
    const { relay, hook } = openHook(false);
    await waitFor(() => expect(hook.result.current.doc).not.toBeNull());

    act(() => appendParagraph(hook.result.current.doc!, "보내면 안 되는 문장"));
    await settle();

    expect(relay.pushes).toHaveLength(0);
  });

  it("push가 바뀐 세션 오류(CONFLICT)를 받으면 문서를 다시 연다", async () => {
    const { relay, hook } = openHook(true);
    await waitFor(() => expect(hook.result.current.session).toBe("s-1"));
    vi.mocked(collabPush).mockImplementationOnce(async () => {
      throw appError("CONFLICT", "편집 세션이 바뀌었습니다. 문서를 다시 여십시오");
    });

    act(() => appendParagraph(hook.result.current.doc!, "옛 세션의 문장"));

    await waitFor(() => expect(hook.result.current.session).toBe("s-2"));
    expect(relay.sessions).toHaveLength(2);
    expect(relay.closes).toContain("s-1");
  });
});
