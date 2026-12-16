import { QueryClientProvider } from "@tanstack/react-query";
import { act, renderHook, waitFor } from "@testing-library/react";
import type { ReactNode } from "react";
import { describe, expect, it, vi } from "vitest";
import * as Y from "yjs";
import { createQueryClient } from "@/lib/queryClient";
import { appendParagraph, bodyText, FakeRelay, installRelay, yState } from "@/test/collabMock";
import { mockCommands, serverHandlers } from "@/test/ipcMock";
import { useCollabDoc } from "./useCollabDoc";

vi.mock("@/lib/ipc", async (importOriginal) => (await import("@/test/collabIpcMock")).collabIpcMock(importOriginal));

const PAY = "결제/환불.md";
const DOC_ID = "PAY-001";
const META = { status: "review", version: "v1.0.0", features: [], related: [], qa: [] } as const;
const LINK = {
  serverUrl: "https://spec.example.com",
  projectId: "Ab3dEf6hIj9kLm2nOp5qRs",
  role: "editor",
  grants: [],
  state: "fresh",
} as const;

function setup(reply: ConstructorParameters<typeof FakeRelay>[1] = {}) {
  const relay = new FakeRelay(yState("결제 후 7일 안에 환불한다.\n", { ...META, features: [], related: [], qa: [] }), reply);
  installRelay(relay);
  mockCommands({
    ...serverHandlers({ ...LINK, grants: [] }),
    get_sync_status: () => ({ enabled: true, state: "on", pendingPaths: [] }),
  });
  return relay;
}

function openHook() {
  const client = createQueryClient();
  const wrapper = ({ children }: { children: ReactNode }) => <QueryClientProvider client={client}>{children}</QueryClientProvider>;
  return renderHook(() => useCollabDoc(PAY, DOC_ID), { wrapper });
}

async function opened(hook: ReturnType<typeof openHook>): Promise<Y.Doc> {
  await waitFor(() => expect(hook.result.current.doc).not.toBeNull());
  return hook.result.current.doc!;
}

describe("useCollabDoc 가짜 relay (Y.Doc 2개)", () => {
  it("ct10 A의 로컬 변경은 B에 전해지고, B는 받은 변경을 다시 보내지 않는다(echo 없음)", async () => {
    const relay = setup();
    const a = openHook();
    const b = openHook();
    const docA = await opened(a);
    const docB = await opened(b);
    const [sessionA, sessionB] = [a.result.current.session!, b.result.current.session!];
    expect(sessionA).not.toBe(sessionB);

    act(() => appendParagraph(docA, "A가 쓴 문장"));

    await waitFor(() => expect(bodyText(docB)).toContain("A가 쓴 문장"));
    expect(relay.pushesOf(sessionA)).toHaveLength(1);
    expect(relay.pushesOf(sessionB)).toHaveLength(0);
  });

  it("ct10 로컬 변경은 seq 순서대로 보내고 B는 같은 순서로 받는다", async () => {
    const relay = setup();
    const a = openHook();
    const b = openHook();
    const docA = await opened(a);
    const docB = await opened(b);

    act(() => appendParagraph(docA, "첫째"));
    act(() => appendParagraph(docA, "둘째"));
    act(() => appendParagraph(docA, "셋째"));

    await waitFor(() => expect(relay.pushesOf(a.result.current.session!)).toHaveLength(3));
    const seqs = relay.pushesOf(a.result.current.session!).map((p) => p.seq);
    expect(seqs).toEqual([...seqs].sort((x, y) => x - y));
    expect(new Set(seqs).size).toBe(3);
    await waitFor(() => expect(bodyText(docB)).toBe(bodyText(docA)));
    expect(bodyText(docB).indexOf("첫째")).toBeLessThan(bodyText(docB).indexOf("셋째"));
  });

  it("ct10 읽기 전용 세션의 로컬 변경은 보내지 않는다", async () => {
    const relay = setup({ editable: false, reason: "viewer" });
    const a = openHook();
    const docA = await opened(a);
    expect(a.result.current.editable).toBe(false);
    expect(a.result.current.reason).toBe("viewer");

    act(() => appendParagraph(docA, "보내면 안 되는 문장"));
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 50));
    });

    expect(relay.pushes).toHaveLength(0);
  });

  it("ct10 access{editable:false} 뒤에는 로컬 변경을 보내지 않는다", async () => {
    const relay = setup();
    const a = openHook();
    const docA = await opened(a);
    const session = a.result.current.session!;

    act(() => relay.send(session, { kind: "access", json: { editable: false } }));
    await waitFor(() => expect(a.result.current.editable).toBe(false));
    act(() => appendParagraph(docA, "권한이 없어진 뒤 입력"));
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 50));
    });

    expect(relay.pushesOf(session)).toHaveLength(0);
  });

  it("ct10 reset이 오면 새 Y.Doc을 새 상태로 만들고 새 세션으로 보낸다", async () => {
    const relay = setup();
    const a = openHook();
    const before = await opened(a);
    const oldSession = a.result.current.session!;

    act(() =>
      relay.send(oldSession, {
        kind: "reset",
        json: { session: "s-reset", editable: true },
        bin: yState("서버에서 다시 받은 본문\n", { ...META, features: [], related: [], qa: [] }),
      }),
    );

    await waitFor(() => expect(a.result.current.doc).not.toBe(before));
    const after = a.result.current.doc!;
    expect(bodyText(after)).toContain("서버에서 다시 받은 본문");
    expect(bodyText(after)).not.toContain("결제 후 7일 안에 환불한다.");
    expect(a.result.current.session).toBe("s-reset");

    act(() => appendParagraph(after, "reset 뒤 입력"));
    await waitFor(() => expect(relay.pushesOf("s-reset")).toHaveLength(1));
    expect(relay.pushesOf(oldSession)).toHaveLength(0);
  });

  it("ct10 presence·gone 프레임을 상태로 돌려준다", async () => {
    const relay = setup();
    const a = openHook();
    await opened(a);
    const session = a.result.current.session!;

    act(() => relay.send(session, { kind: "presence", json: { users: [{ id: "u_2", name: "이개발" }] } }));
    await waitFor(() => expect(a.result.current.presence).toEqual([{ id: "u_2", name: "이개발" }]));

    act(() => relay.send(session, { kind: "gone", json: { reason: "deleted" } }));
    await waitFor(() => expect(a.result.current.gone).toBe("deleted"));
  });

  it("ct10 내려가면 세션을 닫는다", async () => {
    const relay = setup();
    const a = openHook();
    await opened(a);
    const session = a.result.current.session!;

    a.unmount();

    await waitFor(() => expect(relay.closes).toEqual([session]));
  });
});
