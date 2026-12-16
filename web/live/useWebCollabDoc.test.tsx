import { getSchema } from "@tiptap/core";
import { prosemirrorJSONToYXmlFragment } from "@tiptap/y-tiptap";
import { act, renderHook } from "@testing-library/react";
import { StrictMode, type ReactNode } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import * as Y from "yjs";
import { schemaExtensions } from "@/lib/editorExtensions";
import { parseMarkdown } from "@/lib/markdown";
import { FakeWebSocket, frameOf } from "../test/fakeWebSocket";
import { emptyResponse, mockFetch } from "../test/fetchMock";
import { bodyMarkdown, useWebCollabDoc } from "./useWebCollabDoc";

const PROJECT = "AAAAAAAAAAAAAAAAAAAAAA";

beforeEach(() => {
  FakeWebSocket.reset();
  vi.stubGlobal("WebSocket", FakeWebSocket);
});

afterEach(() => {
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

const strict = ({ children }: { children: ReactNode }) => <StrictMode>{children}</StrictMode>;

function live(sockets = FakeWebSocket.instances) {
  return sockets.filter((socket) => socket.closedWith === null);
}

describe("useWebCollabDoc", () => {
  it("StrictMode에서 두 번 붙여도 연결은 1개만 남고, 화면을 떠나면 닫는다", () => {
    const { unmount } = renderHook(() => useWebCollabDoc(PROJECT, "PAY-001"), { wrapper: strict });
    expect(live()).toHaveLength(1);
    expect(live()[0].url).toBe(`ws://${window.location.host}/api/projects/${PROJECT}/live`);
    unmount();
    expect(live()).toHaveLength(0);
  });

  it("문서를 바꾸면 leave 뒤 새 문서를 join하고, joined 전에는 문서가 없다", () => {
    const { result, rerender } = renderHook(({ docId }) => useWebCollabDoc(PROJECT, docId), {
      initialProps: { docId: "PAY-001" as string | null },
    });
    const socket = FakeWebSocket.latest();
    act(() => socket.open());
    expect(result.current.status).toBe("opening");
    expect(result.current.doc).toBeNull();
    socket.takeFrames();

    rerender({ docId: "PAY-002" });
    expect(socket.takeFrames().map((f) => [f.kind, f.docId])).toEqual([
      ["leave", "PAY-001"],
      ["join", "PAY-002"],
    ]);

    const server = new Y.Doc();
    server.getText("t").insert(0, "가");
    act(() =>
      socket.receive(
        frameOf("joined", "PAY-002", { gen: "g", editable: false, title: "환불 규칙" }, Y.encodeStateAsUpdate(server), Y.encodeStateVector(server)),
      ),
    );
    expect(result.current.status).toBe("open");
    expect(result.current.title).toBe("환불 규칙");
    expect(result.current.editable).toBe(false);
  });

  it("tree 프레임이 오면 onTree를 부른다", () => {
    const onTree = vi.fn();
    renderHook(() => useWebCollabDoc(PROJECT, null, onTree));
    const socket = FakeWebSocket.latest();
    act(() => {
      socket.open();
      socket.receive(frameOf("tree", "", { head: "x" }));
    });
    expect(onTree).toHaveBeenCalledTimes(1);
  });

  it("연결 실패가 3번 이어지면 트리 요청의 401로 로그인이 필요하다고 본다", async () => {
    vi.useFakeTimers();
    mockFetch({ [`GET /api/projects/${PROJECT}/tree`]: () => emptyResponse(401) });
    const { result } = renderHook(() => useWebCollabDoc(PROJECT, "PAY-001"));
    for (const wait of [2000, 4000]) {
      act(() => FakeWebSocket.latest().serverClose(1006));
      await act(async () => {
        await vi.advanceTimersByTimeAsync(wait);
      });
    }
    act(() => FakeWebSocket.latest().serverClose(1006));
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(result.current.connection).toBe("signedOut");
  });
});

describe("bodyMarkdown", () => {
  it("본문 Y를 Markdown 글로 바꾼다(속성은 넣지 않는다)", () => {
    const doc = new Y.Doc();
    prosemirrorJSONToYXmlFragment(getSchema(schemaExtensions), parseMarkdown("# 제목\n\n본문 글"), doc.getXmlFragment("body"));
    doc.getMap("meta").set("version", "1.0");
    expect(bodyMarkdown(doc)).toBe("# 제목\n\n본문 글");
  });
});
