import { getSchema } from "@tiptap/core";
import { prosemirrorJSONToYXmlFragment } from "@tiptap/y-tiptap";
import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import * as Y from "yjs";
import tree from "../contract/http/tree.json";
import { schemaExtensions } from "@/lib/editorExtensions";
import { parseMarkdown } from "@/lib/markdown";
import { renderWithClient } from "@/test/render";
import { DocsPage } from "./DocsPage";
import { FakeWebSocket, frameOf } from "./test/fakeWebSocket";
import { emptyResponse, jsonResponse, mockFetch, requestsTo } from "./test/fetchMock";

const PROJECT = "Ab3dEf6hIj9kLm2nOp5qRs";
const TREE = `GET /api/projects/${PROJECT}/tree`;
const BODY = "# 개요\n\n결제는 카드로 한다.\n\n- [ ] 확인할 일";

beforeEach(() => {
  FakeWebSocket.reset();
  vi.stubGlobal("WebSocket", FakeWebSocket);
});

afterEach(() => {
  vi.unstubAllGlobals();
  window.history.replaceState(null, "", "/");
  document.title = "";
});

function treeRoutes(response: () => Response = () => jsonResponse(200, tree)) {
  return mockFetch({ [TREE]: response });
}

function renderDocs(search = "") {
  window.history.replaceState(null, "", `/p/${PROJECT}${search}`);
  const navigate = vi.fn();
  const setLeaveGuard = vi.fn();
  const user = userEvent.setup();
  const result = renderWithClient(<DocsPage projectId={PROJECT} navigate={navigate} setLeaveGuard={setLeaveGuard} />);
  return { ...result, navigate, setLeaveGuard, user };
}

function serverDoc(markdown = BODY, meta: Record<string, unknown> = { status: "review", version: "1.0" }): Y.Doc {
  const doc = new Y.Doc();
  doc.clientID = 1;
  prosemirrorJSONToYXmlFragment(getSchema(schemaExtensions), parseMarkdown(markdown), doc.getXmlFragment("body"));
  const map = doc.getMap("meta");
  for (const [key, value] of Object.entries(meta)) map.set(key, value);
  return doc;
}

function joinedFrame(docId: string, server: Y.Doc, clientSv: Uint8Array, json: Record<string, unknown> = {}) {
  return frameOf(
    "joined",
    docId,
    { gen: "g1", editable: true, path: "결제/결제 흐름.md", title: "결제 흐름", ...json },
    Y.encodeStateAsUpdate(server, clientSv),
    Y.encodeStateVector(server),
  );
}

async function connected(): Promise<FakeWebSocket> {
  const socket = await waitFor(() => FakeWebSocket.latest());
  if (socket.readyState !== FakeWebSocket.OPEN) act(() => socket.open());
  return socket;
}

async function joinOf(socket: FakeWebSocket, docId: string) {
  return waitFor(() => {
    const join = socket.frames().find((f) => f.kind === "join" && f.docId === docId);
    if (!join) throw new Error(`join 없음: ${docId}`);
    return join;
  });
}

async function openDoc(options: { docId?: string; editable?: boolean; server?: Y.Doc; tree?: () => Response } = {}) {
  const { docId = "PAY-001", editable = true, server = serverDoc() } = options;
  const fetchMock = treeRoutes(options.tree);
  const view = renderDocs(`?doc=${docId}`);
  const socket = await connected();
  const join = await joinOf(socket, docId);
  socket.sent = [];
  act(() => {
    socket.receive(joinedFrame(docId, server, join.sv, { editable }));
    socket.receive(frameOf("saved", docId, null, new Uint8Array(), Y.encodeStateVector(server)));
  });
  await screen.findByRole("textbox", { name: "문서 본문" });
  return { ...view, socket, server, fetchMock };
}

/** 편집 → update 보냄 → FORBIDDEN → 다시 받기까지 마쳐 "보내지 못한 변경"이 남은 상태 */
async function lostByForbidden() {
  const ctx = await openDoc();
  await ctx.user.type(versionInput(), "9");
  const update = await waitFor(() => {
    const [first] = sentUpdates(ctx.socket);
    if (!first) throw new Error("update 없음");
    return first;
  });
  ctx.socket.sent = [];
  act(() =>
    ctx.socket.receive(frameOf("error", "PAY-001", { code: "FORBIDDEN", message: "x", seq: (update.json as { seq: number }).seq })),
  );
  const rejoin = await joinOf(ctx.socket, "PAY-001");
  act(() => ctx.socket.receive(joinedFrame("PAY-001", ctx.server, rejoin.sv)));
  await screen.findByText("보내지 못한 변경이 있습니다");
  return ctx;
}

function statusTexts(): string[] {
  return screen.queryAllByRole("status").map((el) => el.textContent ?? "");
}

function sentUpdates(socket: FakeWebSocket) {
  return socket.frames().filter((f) => f.kind === "update");
}

function versionInput() {
  return screen.getByRole("textbox", { name: "적용 버전" });
}

describe("DocsPage 트리", () => {
  it("권한 있는 문서를 폴더로 묶어 보이고, 폴더는 펼치기 버튼이다", async () => {
    treeRoutes();
    const { user } = renderDocs();

    const nav = await screen.findByRole("navigation", { name: "문서" });
    const folder = within(nav).getByRole("button", { name: "결제" });
    expect(folder).toHaveAttribute("aria-expanded", "true");
    expect(within(nav).getByRole("link", { name: "결제 흐름" })).toHaveAttribute("href", `/p/${PROJECT}?doc=PAY-001`);
    expect(within(nav).getByRole("link", { name: "환불 규칙" })).toBeInTheDocument();
    expect(within(nav).getByRole("link", { name: "로그인" })).toBeInTheDocument();

    await user.click(folder);
    expect(folder).toHaveAttribute("aria-expanded", "false");
    expect(within(nav).queryByRole("link", { name: "결제 흐름" })).toBeNull();
    expect(within(nav).queryByRole("link", { name: "환불 규칙" })).toBeNull();
  });

  it("?doc이 없으면 문서를 고르라고 안내하고 join하지 않는다", async () => {
    treeRoutes();
    renderDocs();
    expect(await screen.findByText("왼쪽에서 문서를 고르십시오")).toBeInTheDocument();
    const socket = await connected();
    expect(socket.kinds()).not.toContain("join");
  });

  it("볼 수 있는 문서가 없으면 그렇게 알린다", async () => {
    treeRoutes(() => jsonResponse(200, { head: "x", docs: [] }));
    renderDocs();
    expect(await screen.findByText("볼 수 있는 문서가 없습니다")).toBeInTheDocument();
  });

  it("처음 연 ?doc이 트리에 없으면 찾을 수 없다고 알리고 join하지 않는다", async () => {
    treeRoutes();
    renderDocs("?doc=NOPE-404");
    expect(await screen.findByText("문서를 찾을 수 없습니다")).toBeInTheDocument();
    const socket = await connected();
    expect(socket.kinds()).not.toContain("join");
  });

  it("트리를 읽지 못하면 알리고 다시 시도할 수 있다", async () => {
    let fail = true;
    const fetchMock = treeRoutes(() => (fail ? emptyResponse(500) : jsonResponse(200, tree)));
    const { user } = renderDocs();
    expect(await screen.findByText("문서 목록을 읽지 못했습니다")).toBeInTheDocument();
    fail = false;
    await user.click(screen.getByRole("button", { name: "다시 시도" }));
    expect(await screen.findByRole("navigation", { name: "문서" })).toBeInTheDocument();
    expect(requestsTo(fetchMock, TREE)).toBe(2);
  });

  it("트리가 401이면 돌아올 주소를 담아 로그인으로 보낸다", async () => {
    treeRoutes(() => emptyResponse(401));
    const { navigate } = renderDocs("?doc=PAY-001");
    await waitFor(() =>
      expect(navigate).toHaveBeenCalledWith("/login", `?next=${encodeURIComponent(`/p/${PROJECT}?doc=PAY-001`)}`),
    );
  });

  it("트리가 404면 이 프로젝트를 볼 권한이 없다고 알린다", async () => {
    treeRoutes(() => emptyResponse(404));
    renderDocs();
    expect(await screen.findByText("이 프로젝트를 볼 권한이 없습니다")).toBeInTheDocument();
  });

  it("tree 프레임이 오면 트리를 다시 읽는다", async () => {
    const fetchMock = treeRoutes();
    renderDocs();
    await screen.findByRole("navigation", { name: "문서" });
    const socket = await connected();
    act(() => socket.receive(frameOf("tree", "", { head: "y" })));
    await waitFor(() => expect(requestsTo(fetchMock, TREE)).toBe(2));
  });
});

describe("DocsPage 문서 열기", () => {
  it("연결 중·받는 중 상태를 알리고, joined 전에는 편집기를 그리지 않는다", async () => {
    treeRoutes();
    renderDocs("?doc=PAY-001");
    expect(await screen.findByText("연결 중입니다")).toBeInTheDocument();
    const socket = await connected();
    await joinOf(socket, "PAY-001");
    expect(await screen.findByText("문서를 받는 중입니다")).toBeInTheDocument();
    expect(screen.queryByRole("textbox", { name: "문서 본문" })).toBeNull();
  });

  it("editor는 제목·함께 보는 사람·도구 모음·본문·속성을 본다", async () => {
    const { socket } = await openDoc();
    act(() => socket.receive(frameOf("presence", "PAY-001", { users: [{ id: "u_1", name: "김기획" }] })));

    expect(screen.getByRole("heading", { level: 1, name: "결제 흐름" })).toBeInTheDocument();
    expect(await screen.findByText("함께 보는 사람: 김기획")).toBeInTheDocument();
    expect(screen.getByRole("group", { name: "편집 도구" })).toBeInTheDocument();
    expect(screen.getByRole("region", { name: "문서 속성" })).toBeInTheDocument();
    expect(versionInput()).toHaveValue("1.0");
    expect(versionInput()).toBeEnabled();
    const nav = screen.getByRole("navigation", { name: "문서" });
    expect(within(nav).getByRole("link", { name: "결제 흐름" })).toHaveAttribute("aria-current", "page");
    await waitFor(() => expect(document.title).toContain("결제 흐름"));
  });

  it("속성을 바꾸면 meta 변경이 update로 나간다", async () => {
    const { socket, server, user } = await openDoc();
    await user.clear(versionInput());
    await user.type(versionInput(), "2.0");

    await waitFor(() => expect(sentUpdates(socket).length).toBeGreaterThan(0));
    await waitFor(() => {
      const check = new Y.Doc();
      Y.applyUpdate(check, Y.encodeStateAsUpdate(server));
      for (const update of sentUpdates(socket)) Y.applyUpdate(check, update.bin);
      expect(check.getMap("meta").get("version")).toBe("2.0");
    });
  });

  it("편집 권한이 있으면 체크 상자를 눌러 update를 보낸다", async () => {
    const { socket } = await openDoc();
    const box = screen.getByRole("checkbox", { name: "체크 항목: 확인할 일" });
    expect(box).toBeEnabled();
    fireEvent.click(box);
    await waitFor(() => expect(sentUpdates(socket).length).toBeGreaterThan(0));
  });

  it("편집기 DOM에 style 속성과 <style>이 없다", async () => {
    const { container } = await openDoc();
    const editor = container.querySelector(".doc-editor");
    expect(editor).not.toBeNull();
    expect(editor?.querySelectorAll("[style]")).toHaveLength(0);
    expect(document.querySelectorAll("style")).toHaveLength(0);
  });

  it("viewer는 읽기 전용 안내를 보고 도구 모음·속성·체크 상자를 쓸 수 없다", async () => {
    const { socket } = await openDoc({ editable: false });
    expect(screen.getByText("읽기 전용입니다. 편집 권한이 없습니다")).toBeInTheDocument();
    expect(screen.queryByRole("group", { name: "편집 도구" })).toBeNull();
    expect(versionInput()).toBeDisabled();
    const box = screen.getByRole("checkbox", { name: "체크 항목: 확인할 일" });
    expect(box).toBeDisabled();
    fireEvent.click(box);
    await new Promise((resolve) => setTimeout(resolve, 80));
    expect(sentUpdates(socket)).toEqual([]);
  });

  it.each([
    ["hidden", "이 문서를 볼 권한이 없어졌습니다"],
    ["deleted", "문서가 삭제되었습니다"],
    ["unsupported", "이 문서는 웹에서 열 수 없습니다"],
  ])("gone %s이면 편집을 막고 알린다", async (reason, text) => {
    const { socket } = await openDoc();
    act(() => socket.receive(frameOf("gone", "PAY-001", { reason })));
    expect(await screen.findByText(text)).toBeInTheDocument();
    expect(screen.queryByRole("textbox", { name: "문서 본문" })).toBeNull();
  });

  it("join 오류가 오면 다시 시도한다고 알린다", async () => {
    treeRoutes();
    renderDocs("?doc=PAY-001");
    const socket = await connected();
    await joinOf(socket, "PAY-001");
    act(() => socket.receive(frameOf("error", "PAY-001", { code: "RATE_LIMITED", message: "x" })));
    expect(await screen.findByText("문서를 열 수 없습니다. 다시 시도하는 중입니다")).toBeInTheDocument();
  });

  it("TOO_LARGE면 더 저장할 수 없다고 알리고 읽기 전용이 된다", async () => {
    const { socket, server, user } = await openDoc();
    await user.type(versionInput(), "1");
    const update = await waitFor(() => {
      const [first] = sentUpdates(socket);
      if (!first) throw new Error("update 없음");
      return first;
    });
    socket.sent = [];
    act(() => socket.receive(frameOf("error", "PAY-001", { code: "TOO_LARGE", message: "x", seq: (update.json as { seq: number }).seq })));
    const rejoin = await joinOf(socket, "PAY-001");
    act(() => socket.receive(joinedFrame("PAY-001", server, rejoin.sv)));
    expect(await screen.findByText("문서가 너무 커서 더 저장할 수 없습니다")).toBeInTheDocument();
    await waitFor(() => expect(versionInput()).toBeDisabled());
  });

  it("4404로 닫히면 이 프로젝트를 볼 권한이 없다고 알린다", async () => {
    const { socket } = await openDoc();
    act(() => socket.serverClose(4404));
    expect(await screen.findByText("이 프로젝트를 볼 권한이 없습니다")).toBeInTheDocument();
  });

  it("4401로 닫히고 보내지 않은 변경이 없으면 바로 로그인으로 보낸다", async () => {
    const { socket, navigate } = await openDoc();
    act(() => socket.serverClose(4401));
    await waitFor(() =>
      expect(navigate).toHaveBeenCalledWith("/login", `?next=${encodeURIComponent(`/p/${PROJECT}?doc=PAY-001`)}`),
    );
  });

  it("4401로 닫혔는데 보내지 않은 변경이 있으면 묻고, 머무르면 읽기 전용으로 두고 다시 고를 때 로그인으로 간다", async () => {
    const { socket, navigate, user } = await openDoc();
    await user.type(versionInput(), "9");
    act(() => socket.serverClose(4401));

    const dialog = await screen.findByRole("alertdialog");
    expect(within(dialog).getByRole("button", { name: "내 변경 복사" })).toBeInTheDocument();
    await user.click(within(dialog).getByRole("button", { name: "머무르기" }));
    expect(await screen.findByText("로그인해야 편집할 수 있습니다", { selector: "[role=alert] p" })).toBeInTheDocument();
    expect(versionInput()).toBeDisabled();
    expect(navigate).not.toHaveBeenCalled();
    const count = FakeWebSocket.instances.length;
    await new Promise((resolve) => setTimeout(resolve, 50));
    expect(FakeWebSocket.instances.length).toBe(count);

    await user.click(screen.getByRole("button", { name: "로그인" }));
    await user.click(within(await screen.findByRole("alertdialog")).getByRole("button", { name: "이동" }));
    expect(navigate).toHaveBeenCalledWith("/login", `?next=${encodeURIComponent(`/p/${PROJECT}?doc=PAY-001`)}`);
  });
});

describe("DocsPage 끊김·보내지 않은 변경", () => {
  it("끊김은 3초 넘게 이어질 때만 알리고, 보내지 않은 변경이 있으면 함께 알린다", async () => {
    const { socket, user } = await openDoc();
    act(() => socket.receive(frameOf("ping")));
    act(() => socket.serverClose(1006));
    await user.type(versionInput(), "9");
    expect(screen.queryByText("서버에 연결할 수 없습니다. 다시 연결하는 중입니다")).toBeNull();
    expect(
      await screen.findByText("서버에 연결할 수 없습니다. 다시 연결하는 중입니다", undefined, { timeout: 4000 }),
    ).toBeInTheDocument();
    expect(screen.getByText("보내지 않은 변경이 있습니다. 연결되면 보냅니다")).toBeInTheDocument();
  }, 10_000);

  it("보내지 않은 변경이 있으면 탭을 닫을 때 경고한다", async () => {
    const { user } = await openDoc();
    const clean = new Event("beforeunload", { cancelable: true });
    window.dispatchEvent(clean);
    expect(clean.defaultPrevented).toBe(false);

    await user.type(versionInput(), "9");
    const dirty = new Event("beforeunload", { cancelable: true });
    window.dispatchEvent(dirty);
    expect(dirty.defaultPrevented).toBe(true);
  });

  it("보내지 않은 변경이 있으면 다른 문서로 가기 전에 묻고, 머무르기면 그대로 둔다", async () => {
    const { socket, user } = await openDoc();
    act(() => socket.serverClose(1006));
    await user.type(versionInput(), "9");
    const nav = screen.getByRole("navigation", { name: "문서" });

    await user.click(within(nav).getByRole("link", { name: "환불 규칙" }));
    const dialog = await screen.findByRole("alertdialog");
    expect(dialog).toHaveTextContent("보내지 않은 변경이 있습니다. 이동하면 잃습니다");
    await user.click(within(dialog).getByRole("button", { name: "머무르기" }));
    await waitFor(() => expect(screen.queryByRole("alertdialog")).toBeNull());
    expect(window.location.search).toBe("?doc=PAY-001");

    await user.click(within(nav).getByRole("link", { name: "환불 규칙" }));
    await user.click(within(await screen.findByRole("alertdialog")).getByRole("button", { name: "이동" }));
    await waitFor(() => expect(window.location.search).toBe("?doc=PAY-002"));
  });

  it("뒤로 가기로 다른 문서가 되면 주소를 되돌리고 묻는다", async () => {
    const { socket, user } = await openDoc();
    act(() => socket.serverClose(1006));
    await user.type(versionInput(), "9");

    act(() => {
      window.history.pushState(null, "", `/p/${PROJECT}?doc=PAY-002`);
      window.dispatchEvent(new PopStateEvent("popstate"));
    });
    expect(await screen.findByRole("alertdialog")).toBeInTheDocument();
    expect(window.location.search).toBe("?doc=PAY-001");
  });

  it("문서를 고르면 주소에 남기고 leave·join 뒤 제목으로 포커스를 옮긴다", async () => {
    const { socket, user } = await openDoc();
    const nav = screen.getByRole("navigation", { name: "문서" });
    await user.click(within(nav).getByRole("link", { name: "환불 규칙" }));

    expect(window.location.search).toBe("?doc=PAY-002");
    await waitFor(() => expect(document.activeElement).toBe(screen.getByRole("heading", { level: 1 })));
    await waitFor(() => expect(socket.kinds()).toEqual(expect.arrayContaining(["leave", "join"])));
    expect(screen.getByRole("heading", { level: 1 })).toHaveTextContent("환불 규칙");

    act(() => {
      window.history.back();
    });
    await waitFor(() => expect(window.location.search).toBe("?doc=PAY-001"));
    await waitFor(() => expect(screen.getByRole("heading", { level: 1 })).toHaveTextContent("결제 흐름"));
  });

  it("gen이 바뀌어 다시 만들면 보내지 못한 변경을 알리고 내 변경을 복사할 수 있다", async () => {
    const { socket, server, user } = await openDoc();
    act(() => socket.receive(frameOf("ping")));
    act(() => socket.serverClose(1006));
    await user.type(versionInput(), "9");

    const next = await waitFor(
      () => {
        const latest = FakeWebSocket.latest();
        if (latest === socket) throw new Error("다시 연결 전");
        return latest;
      },
      { timeout: 3000 },
    );
    act(() => next.open());
    const join = await joinOf(next, "PAY-001");
    next.sent = [];
    act(() => next.receive(joinedFrame("PAY-001", serverDoc("# 새 계보"), join.sv, { gen: "g2" })));
    const rejoin = await joinOf(next, "PAY-001");
    act(() => next.receive(joinedFrame("PAY-001", serverDoc("# 새 계보"), rejoin.sv, { gen: "g2" })));

    expect(await screen.findByText("보내지 못한 변경이 있습니다")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "내 변경 복사" }));
    await waitFor(async () => expect(await navigator.clipboard.readText()).toBe(BODY));
    expect(server).toBeDefined();
  }, 10_000);
});

describe("DocsPage 트리 다시 읽기·복사·알림", () => {
  it("트리를 다시 읽다 실패해도 연 문서와 보내지 않은 변경을 그대로 둔다", async () => {
    let fail = false;
    const { socket, user, fetchMock } = await openDoc({ tree: () => (fail ? emptyResponse(500) : jsonResponse(200, tree)) });
    await user.type(versionInput(), "9");
    fail = true;
    act(() => socket.receive(frameOf("tree", "", { head: "y" })));
    await waitFor(() => expect(requestsTo(fetchMock, TREE)).toBe(2));
    expect(await screen.findByText("문서 목록을 읽지 못했습니다")).toBeInTheDocument();
    expect(screen.getByRole("textbox", { name: "문서 본문" })).toBeInTheDocument();
    expect(socket.kinds()).not.toContain("leave");
    const unload = new Event("beforeunload", { cancelable: true });
    window.dispatchEvent(unload);
    expect(unload.defaultPrevented).toBe(true);
  });

  it("트리를 다시 읽다 401이면 묻고, 대화상자 안에서 내 변경을 복사하고 결과를 알린다", async () => {
    let signedOut = false;
    const { socket, user, navigate } = await openDoc({ tree: () => (signedOut ? emptyResponse(401) : jsonResponse(200, tree)) });
    await user.type(versionInput(), "9");
    signedOut = true;
    act(() => socket.receive(frameOf("tree", "", { head: "y" })));

    const dialog = await screen.findByRole("alertdialog");
    expect(navigate).not.toHaveBeenCalled();
    await user.click(within(dialog).getByRole("button", { name: "내 변경 복사" }));
    await waitFor(async () => expect(await navigator.clipboard.readText()).toBe(BODY));
    expect(await within(dialog).findByRole("status")).toHaveTextContent("복사했습니다");
  });

  it("대화상자 안에서 복사하지 못하면 대화상자 안에 알리고 글을 보인다", async () => {
    const { socket, user } = await openDoc();
    await user.type(versionInput(), "9");
    act(() => socket.serverClose(4401));
    const dialog = await screen.findByRole("alertdialog");
    vi.spyOn(navigator.clipboard, "writeText").mockRejectedValueOnce(new Error("거부"));
    await user.click(within(dialog).getByRole("button", { name: "내 변경 복사" }));
    expect(await within(dialog).findByRole("alert")).toHaveTextContent("복사하지 못했습니다. 아래 글을 직접 복사하십시오");
    expect(within(dialog).getByRole("textbox", { name: "내 변경" })).toHaveValue(BODY);
  });

  it("복사 결과는 따로 알리고 다른 문서로 가면 지운다. [닫기] 뒤 포커스는 제목이다", async () => {
    const { user } = await lostByForbidden();
    await user.click(screen.getByRole("button", { name: "내 변경 복사" }));
    await waitFor(() => expect(statusTexts()).toContain("복사했습니다"));

    await user.click(screen.getByRole("button", { name: "닫기" }));
    expect(document.activeElement).toBe(screen.getByRole("heading", { level: 1, name: "결제 흐름" }));

    const nav = screen.getByRole("navigation", { name: "문서" });
    await user.click(within(nav).getByRole("link", { name: "환불 규칙" }));
    expect(await screen.findByText("문서를 받는 중입니다")).toBeInTheDocument();
    expect(statusTexts()).not.toContain("복사했습니다");
  });

  it("알림 영역은 바뀐 문구만 읽는다", async () => {
    treeRoutes();
    renderDocs();
    await screen.findByRole("navigation", { name: "문서" });
    const alert = screen.getByRole("alert");
    expect(alert).toHaveAttribute("aria-atomic", "false");
    expect(alert).toHaveAttribute("aria-relevant", "additions text");
  });

  it("편집하다 읽기 전용이 되면 이유를 한 번 알리고, 처음 열 때는 알리지 않는다", async () => {
    const { socket } = await openDoc();
    expect(statusTexts().join()).not.toContain("이제 편집할 수 없습니다");
    act(() => socket.receive(frameOf("access", "PAY-001", { editable: false })));
    await waitFor(() => expect(statusTexts()).toContain("이제 편집할 수 없습니다. 읽기 전용입니다. 편집 권한이 없습니다"));
  });

  it("viewer로 처음 열면 읽기 전용 이유를 상태로 알리지 않는다", async () => {
    await openDoc({ editable: false });
    expect(statusTexts().join()).not.toContain("이제 편집할 수 없습니다");
  });

  it("대화상자에서 [이동]을 고르면 닫힘 애니메이션 뒤에도 포커스는 새 문서의 제목이다", async () => {
    const { socket, user } = await openDoc();
    act(() => socket.serverClose(1006));
    await user.type(versionInput(), "9");
    const nav = screen.getByRole("navigation", { name: "문서" });
    await user.click(within(nav).getByRole("link", { name: "환불 규칙" }));
    const dialog = await screen.findByRole("alertdialog");
    // 브라우저처럼 닫힘 애니메이션이 끝난 뒤에 포커스를 되돌리게 한다
    const animation = { finished: new Promise((resolve) => setTimeout(resolve, 100)), effect: { getTiming: () => ({ duration: 100, iterations: 1 }) } };
    Object.defineProperty(dialog, "getAnimations", { configurable: true, value: () => [animation] });
    await user.click(within(dialog).getByRole("button", { name: "이동" }));
    await waitFor(() => expect(screen.queryByRole("alertdialog")).toBeNull());
    await new Promise((resolve) => setTimeout(resolve, 50));
    expect(document.activeElement).toBe(screen.getByRole("heading", { level: 1 }));
  });

  it("뒤로 가기를 되돌리고 [이동]해도 방문 기록이 늘지 않는다", async () => {
    const { socket, user } = await openDoc();
    act(() => socket.serverClose(1006));
    await user.type(versionInput(), "9");
    act(() => window.history.pushState(null, "", `/p/${PROJECT}?doc=PAY-002`));
    const length = window.history.length;
    act(() => window.dispatchEvent(new PopStateEvent("popstate")));
    await user.click(within(await screen.findByRole("alertdialog")).getByRole("button", { name: "이동" }));
    await waitFor(() => expect(window.location.search).toBe("?doc=PAY-002"));
    expect(window.history.length).toBe(length);
  });

  it("대화상자 버튼은 보이는 순서와 Tab 순서가 같다", async () => {
    const { socket, user } = await openDoc();
    await user.type(versionInput(), "9");
    act(() => socket.serverClose(4401));
    const dialog = await screen.findByRole("alertdialog");
    const footer = within(dialog).getByRole("button", { name: "이동" }).parentElement;
    expect(footer?.className).not.toContain("flex-col-reverse");
    expect(footer?.className).toContain("flex-col");
  });

  it("본문으로 건너뛰기 링크는 제목으로 포커스를 옮긴다", async () => {
    const { user } = await openDoc();
    await user.click(screen.getByRole("link", { name: "본문으로 건너뛰기" }));
    expect(document.activeElement).toBe(screen.getByRole("heading", { level: 1, name: "결제 흐름" }));
    expect(window.location.hash).toBe("");
  });

  it("트리의 지금 문서는 왼쪽 테두리로도 보인다", async () => {
    await openDoc();
    const nav = screen.getByRole("navigation", { name: "문서" });
    expect(within(nav).getByRole("link", { name: "결제 흐름" }).className).toContain("aria-[current=page]:border-l");
  });

  it("로그인을 미루고 보내지 않은 변경이 있으면 그렇게 알린다", async () => {
    const { socket, user } = await openDoc();
    await user.type(versionInput(), "9");
    act(() => socket.serverClose(4401));
    await user.click(within(await screen.findByRole("alertdialog")).getByRole("button", { name: "머무르기" }));
    expect(await screen.findByText("보내지 않은 변경이 있습니다", { selector: "[role=alert] p" })).toBeInTheDocument();
  });

  it("gone hidden 때 보내지 않은 변경이 있으면 내 변경을 복사할 수 있다", async () => {
    const { socket, user } = await openDoc();
    act(() => socket.serverClose(1006));
    await user.type(versionInput(), "9");
    const next = await waitFor(
      () => {
        const latest = FakeWebSocket.latest();
        if (latest === socket) throw new Error("다시 연결 전");
        return latest;
      },
      { timeout: 3000 },
    );
    act(() => next.open());
    await joinOf(next, "PAY-001");
    act(() => next.receive(frameOf("gone", "PAY-001", { reason: "hidden" })));
    expect(await screen.findByText("보내지 못한 변경이 있습니다")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "내 변경 복사" }));
    await waitFor(async () => expect(await navigator.clipboard.readText()).toBe(BODY));
  }, 10_000);
});
