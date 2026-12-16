import { act, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { DocEditor } from "@/features/editor/DocEditor";
import { collabOpen } from "@/lib/ipc";
import type { CollabReason, DocFile, DocMeta, ProjectInfo, Role, ServerLink, SyncState } from "@/lib/ipc";
import { getSaveGuard } from "@/lib/saveGuard";
import { appendParagraph, FakeRelay, installRelay, yState, type YMeta } from "@/test/collabMock";
import { callsOf, mockCommands, serverHandlers } from "@/test/ipcMock";
import { renderWithClient } from "@/test/render";
import { SyncNotices } from "./SyncNotices";

vi.mock("@/lib/ipc", async (importOriginal) => (await import("@/test/collabIpcMock")).collabIpcMock(importOriginal));

const project: ProjectInfo = { path: "C:\\specs\\naesin", name: "내신인강", prefix: "NSI", docsRoot: "docs" };
const PAY = "결제/환불.md";
const Y_TEXT = "결제 후 7일 안에 환불한다.";
// Why: 연결된 프로젝트의 편집기는 로컬 파일이 아니라 Y 상태를 보여야 한다. 둘을 다른 글자로 둔다.
const FILE_TEXT = "로컬 파일 본문";
const Y_META: YMeta = { status: "review", version: "v1.0.0", features: ["환불"], related: [], qa: [] };
const fileMeta: DocMeta = { id: "PAY-001", title: "환불", ...Y_META };

function link(role: Role | null = "editor"): ServerLink {
  return { serverUrl: "https://spec.example.com", projectId: "Ab3dEf6hIj9kLm2nOp5qRs", role, grants: [], state: "fresh" };
}

type Setup = {
  role?: Role | null;
  state?: SyncState;
  editable?: boolean;
  reason?: CollabReason;
  linked?: boolean;
};

async function renderCollab({ role = "editor", state = "on", editable = true, reason, linked = true }: Setup = {}) {
  const relay = new FakeRelay(yState(`${Y_TEXT}\n`, Y_META), { editable, reason, docId: "PAY-001", title: "환불" });
  installRelay(relay);
  const ipc = mockCommands({
    get_project: () => project,
    read_doc: ({ path }) => ({ path: path as string, meta: fileMeta, body: `${FILE_TEXT}\n`, metaError: null, hash: "h1" }) satisfies DocFile,
    write_doc: () => ({ hash: "h2", written: true }),
    get_tree: () => [],
    get_status: () => ({ changedDocs: [], hasChanges: false }),
    get_sync_status: () => (linked ? { enabled: state !== "off", state, pendingPaths: [] } : null),
    ...serverHandlers(linked ? link(role) : null),
  });
  const user = userEvent.setup();
  const view = renderWithClient(
    <>
      <SyncNotices />
      <DocEditor key={project.path + PAY} path={PAY} />
    </>,
  );
  return { ...ipc, ...view, relay, user };
}

async function findBody(text: string = Y_TEXT): Promise<HTMLElement> {
  await screen.findByLabelText("문서 본문");
  await waitFor(() => expect(screen.getByLabelText("문서 본문")).toHaveTextContent(text));
  return screen.getByLabelText("문서 본문");
}

function describedText(el: HTMLElement): string {
  const ids = (el.getAttribute("aria-describedby") ?? "").split(/\s+/).filter(Boolean);
  return ids.map((id) => document.getElementById(id)?.textContent ?? "").join(" ");
}

async function settle() {
  await act(() => new Promise((resolve) => setTimeout(resolve, 50)));
}

describe("DocEditor 분기", () => {
  it("ct10 연결된 프로젝트는 collab_open 결과(Y 상태)로 편집기를 열고 로컬 파일에 쓰지 않는다", async () => {
    const { user, calls } = await renderCollab();

    const body = await findBody();
    expect(body).not.toHaveTextContent(FILE_TEXT);
    expect(vi.mocked(collabOpen)).toHaveBeenCalledWith(PAY, expect.anything(), expect.any(Function));
    await user.type(body, "추가");
    await settle();
    expect(callsOf(calls, "write_doc")).toHaveLength(0);
  });

  it("ct10 연결되지 않은 프로젝트는 지금과 같게 로컬 편집기를 쓴다", async () => {
    await renderCollab({ linked: false });

    await findBody(FILE_TEXT);
    expect(vi.mocked(collabOpen)).not.toHaveBeenCalled();
  });

  it.each([
    ["unsupported", "이 문서에는 편집기가 지원하지 않는 내용이 있어 읽기 전용입니다"],
    ["notInManifest", "서버에 없는 파일입니다. 읽기 전용입니다"],
    ["metaError", "속성을 읽을 수 없는 파일입니다. 읽기 전용입니다"],
  ] as const)("ct10 reason %s 이면 RawDocView로 읽기 전용 원문을 보이고 이유를 aria-describedby로 잇는다", async (reason, text) => {
    await renderCollab({ editable: false, reason });

    await waitFor(() => expect(describedText(screen.getByLabelText("문서 본문"))).toContain(text));
    const body = screen.getByLabelText("문서 본문");
    expect(body.tagName).toBe("PRE");
    expect(body).toHaveAttribute("aria-readonly", "true");
  });
});

describe("CollabEditor 이유 문구", () => {
  it.each([
    ["noLocalState", "off", "sync를 켜면 편집할 수 있습니다"],
    ["connecting", "connecting", "서버에 연결하는 중입니다. 잠시 뒤 편집할 수 있습니다"],
    ["connecting", "offline", "서버에 연결되면 이 문서를 편집할 수 있습니다"],
    ["tooLarge", "on", "문서가 너무 커서 더 편집할 수 없습니다. 기록한 뒤 다시 여십시오"],
    ["viewer", "on", "읽기 전용입니다. 이 문서를 바꿀 권한이 없습니다"],
  ] as const)("ct10 reason %s (sync %s) → 읽기 전용, 문구 %s", async (reason, state, text) => {
    await renderCollab({ editable: false, reason, state, role: reason === "viewer" ? "viewer" : "editor" });

    const body = await findBody();
    expect(body).toHaveAttribute("aria-readonly", "true");
    expect(describedText(body)).toContain(text);
  });

  it("ct10 offline이어도 편집할 수 있으면 이유 문구 없이 편집한다(로컬 저장 계속)", async () => {
    await renderCollab({ state: "offline" });

    const body = await findBody();
    expect(body).not.toHaveAttribute("aria-readonly", "true");
    expect(body).not.toHaveAttribute("aria-describedby");
  });

  it("ct10 로그인하지 않았어도 로컬 Y가 있으면 편집할 수 있고 로그인 안내를 보인다", async () => {
    await renderCollab({ state: "signedOut" });

    const body = await findBody();
    expect(body).not.toHaveAttribute("aria-readonly", "true");
    expect(screen.getByText("서버에 로그인하면 함께 편집할 수 있습니다")).toBeInTheDocument();
  });

  it("ct10 connecting으로 열린 뒤 ready가 오면 서버 상태로 편집할 수 있게 된다", async () => {
    const { relay } = await renderCollab({ editable: false, reason: "connecting", state: "connecting" });
    await waitFor(() => expect(relay.sessions).toHaveLength(1));

    act(() =>
      relay.send(relay.sessions[0].id, { kind: "ready", json: { editable: true }, bin: yState("연결 뒤 받은 본문\n", Y_META) }),
    );

    const body = await findBody("연결 뒤 받은 본문");
    await waitFor(() => expect(body).not.toHaveAttribute("aria-readonly", "true"));
  });
});

describe("CollabEditor 편집", () => {
  it("ct10 읽기 전용이면 입력해도 update를 보내지 않는다", async () => {
    const { user, relay } = await renderCollab({ editable: false, reason: "viewer", role: "viewer" });

    const body = await findBody();
    await user.type(body, "추가");
    await settle();

    expect(relay.pushes).toHaveLength(0);
  });

  it("ct10 다른 사람의 update를 편집기에 그리고 다시 보내지 않는다", async () => {
    const { relay } = await renderCollab();
    await findBody();

    act(() => {
      relay.remote((doc) => appendParagraph(doc, "다른 사람이 쓴 문장"));
    });

    await findBody("다른 사람이 쓴 문장");
    await settle();
    expect(relay.pushes).toHaveLength(0);
  });

  it("ct10 reset이 오면 편집기를 새 Y.Doc으로 다시 그리고 포커스를 본문에 둔다", async () => {
    const { relay } = await renderCollab();
    await findBody();

    act(() =>
      relay.send(relay.sessions[0].id, {
        kind: "reset",
        json: { session: "s-reset", editable: true },
        bin: yState("서버 상태로 다시 만든 본문\n", Y_META),
      }),
    );

    const body = await findBody("서버 상태로 다시 만든 본문");
    expect(body).not.toHaveTextContent(Y_TEXT);
    await waitFor(() => expect(body).toHaveFocus());
  });

  it("ct10 access{editable:false}가 오면 읽기 전용이 되고 알린다", async () => {
    const { relay } = await renderCollab();
    const body = await findBody();
    expect(body).not.toHaveAttribute("aria-readonly", "true");

    act(() => relay.send(relay.sessions[0].id, { kind: "access", json: { editable: false } }));

    await waitFor(() => expect(screen.getByLabelText("문서 본문")).toHaveAttribute("aria-readonly", "true"));
    expect(await screen.findByText("편집 권한이 없어져 읽기 전용이 되었습니다")).toBeInTheDocument();
  });

  it.each([
    ["deleted", "이 문서가 삭제되었습니다"],
    ["hidden", "이 문서를 볼 권한이 없어졌습니다"],
  ] as const)("ct10 gone{%s}이 오면 알림 영역에 %s 를 보인다", async (reason, text) => {
    const { relay } = await renderCollab();
    await findBody();

    act(() => relay.send(relay.sessions[0].id, { kind: "gone", json: { reason } }));

    await waitFor(() => expect(screen.queryAllByRole("status").some((el) => el.textContent?.includes(text))).toBe(true));
  });

  it("ct10 presence가 오면 함께 보는 사람 이름을 보인다", async () => {
    const { relay } = await renderCollab();
    await findBody();

    act(() =>
      relay.send(relay.sessions[0].id, {
        kind: "presence",
        json: { users: [{ id: "u_2", name: "이개발" }, { id: "u_3", name: "박디자인" }] },
      }),
    );

    const names = await screen.findByText(/함께 보는 사람:/);
    expect(names).toHaveTextContent("이개발");
    expect(names).toHaveTextContent("박디자인");
  });
});

describe("CollabEditor 속성", () => {
  it("ct10 속성을 바꾸면 바뀐 키만 meta에 쓴다", async () => {
    const { user, relay } = await renderCollab();
    await findBody();

    const version = screen.getByRole("textbox", { name: "적용 버전" });
    await user.clear(version);
    await user.type(version, "v2.0.0");
    await waitFor(() => expect(relay.pushes.length).toBeGreaterThan(0));

    expect(relay.changedMetaKeys()).toEqual(["version"]);
  });

  it("ct10 남의 meta 변경을 반영해도 입력 중인 칸의 포커스와 글자를 지킨다", async () => {
    const { user, relay } = await renderCollab();
    await findBody();
    const features = screen.getByRole("textbox", { name: "관련 기능" });
    await user.click(features);
    await user.type(features, ", 결제");

    act(() => {
      relay.remote((doc) => doc.getMap("meta").set("version", "v9.9.9"));
    });

    await waitFor(() => expect(screen.getByRole("textbox", { name: "적용 버전" })).toHaveValue("v9.9.9"));
    expect(screen.getByRole("textbox", { name: "관련 기능" })).toBe(features);
    expect(features).toHaveFocus();
    expect(features).toHaveValue("환불, 결제");
  });
});

describe("CollabEditor SaveGuard", () => {
  it("ct10 flush는 collab_flush를 부르고 offline에서도 막지 않는다", async () => {
    const { relay } = await renderCollab({ state: "offline" });
    await findBody();

    const result = await act(() => getSaveGuard().flush());

    expect(result).toEqual({ ok: true });
    expect(relay.flushes).toEqual([relay.sessions[0].id]);
  });

  it("ct10 getPendingBody는 지금 본문을 돌려준다", async () => {
    await renderCollab();
    await findBody();

    expect(getSaveGuard().getPendingBody()).toContain(Y_TEXT);
  });
});
