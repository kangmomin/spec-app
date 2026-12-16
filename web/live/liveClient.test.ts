import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import * as Y from "yjs";
import type { Frame } from "@/features/collab/frame";
import { FakeWebSocket, frameOf } from "../test/fakeWebSocket";
import { LiveClient, type LiveSnapshot } from "./liveClient";
import { EMPTY_SV, REMOTE } from "./protocol";

const PROJECT = "AAAAAAAAAAAAAAAAAAAAAA";
const DOC = "PAY-001";
const GEN = "gen-1";
// 프레임 상한을 작게 두고, 상한의 절반을 넘는 update를 만든다
const BIG_LIMIT = 600;
const BIG_TEXT = "가".repeat(120);

type Setup = {
  client: LiveClient;
  checkTree: ReturnType<typeof vi.fn<() => Promise<number>>>;
  onTree: ReturnType<typeof vi.fn<() => void>>;
  snap: () => LiveSnapshot;
};

let clients: LiveClient[] = [];

beforeEach(() => {
  vi.useFakeTimers();
  FakeWebSocket.reset();
});

afterEach(() => {
  clients.forEach((client) => client.dispose());
  clients = [];
  vi.useRealTimers();
});

function setup(options: { maxFrameBytes?: number } = {}): Setup {
  const checkTree = vi.fn<() => Promise<number>>(async () => 200);
  const onTree = vi.fn<() => void>();
  const client = new LiveClient({
    projectId: PROJECT,
    url: "ws://test/live",
    createSocket: (url) => new FakeWebSocket(url) as unknown as WebSocket,
    checkTree,
    onTree,
    describeLost: (doc) => doc.getText("t").toString(),
    maxFrameBytes: options.maxFrameBytes,
  });
  clients.push(client);
  return { client, checkTree, onTree, snap: () => client.getSnapshot() };
}

function serverDoc(text = "서버 본문"): Y.Doc {
  const doc = new Y.Doc();
  doc.clientID = 1;
  if (text) doc.getText("t").insert(0, text);
  return doc;
}

function joined(server: Y.Doc, clientSv: Uint8Array, json: Record<string, unknown> = {}): Frame {
  return frameOf(
    "joined",
    DOC,
    { gen: GEN, editable: true, path: "결제/결제 흐름.md", title: "결제 흐름", ...json },
    Y.encodeStateAsUpdate(server, clientSv),
    Y.encodeStateVector(server),
  );
}

function saved(sv: Uint8Array, docId = DOC): Frame {
  return frameOf("saved", docId, null, new Uint8Array(), sv);
}

/** 연결 → join → joined → saved까지 마친 상태 */
function openDoc(server = serverDoc(), options: { maxFrameBytes?: number } = {}): Setup & { socket: FakeWebSocket; doc: Y.Doc } {
  const ctx = setup(options);
  ctx.client.start();
  ctx.client.open(DOC);
  const socket = FakeWebSocket.latest();
  socket.open();
  const join = socket.takeFrames().find((f) => f.kind === "join");
  if (!join) throw new Error("join 없음");
  socket.receive(joined(server, join.sv));
  socket.receive(saved(Y.encodeStateVector(server)));
  const doc = ctx.snap().doc;
  if (!doc) throw new Error("doc 없음");
  return { ...ctx, socket, doc };
}

function typeLocal(doc: Y.Doc, text: string) {
  const t = doc.getText("t");
  t.insert(t.length, text);
}

function updates(frames: Frame[]): Frame[] {
  return frames.filter((f) => f.kind === "update");
}

describe("LiveClient 연결·join", () => {
  it("처음 join은 빈 sv이고, joined를 적용하기 전에는 문서를 내보내지 않는다", () => {
    const { client, snap } = setup();
    client.start();
    client.open(DOC);
    const socket = FakeWebSocket.latest();
    expect(socket.url).toBe("ws://test/live");
    expect(snap().connection).toBe("connecting");
    socket.open();

    const [join] = socket.takeFrames();
    expect(join.kind).toBe("join");
    expect(join.docId).toBe(DOC);
    expect(Array.from(join.sv)).toEqual(Array.from(EMPTY_SV));
    expect(snap().connection).toBe("open");
    expect(snap().doc).toBeNull();

    socket.receive(joined(serverDoc(), join.sv));
    expect(snap().doc?.getText("t").toString()).toBe("서버 본문");
    expect(snap().source).toBe("open");
    expect(snap().title).toBe("결제 흐름");
    expect(snap().path).toBe("결제/결제 흐름.md");
    expect(snap().editable).toBe(true);
    expect(socket.takeFrames()).toEqual([]);
  });

  it("다른 사람의 update는 적용하고 다시 보내지 않으며, 보내지 않은 변경으로 세지 않는다", () => {
    const server = serverDoc();
    const { socket, doc, snap } = openDoc(server);
    const other = new Y.Doc();
    other.clientID = 9;
    Y.applyUpdate(other, Y.encodeStateAsUpdate(server));
    const before = Y.encodeStateVector(other);
    other.getText("t").insert(0, "남의 글 ");
    socket.receive(frameOf("update", DOC, null, Y.encodeStateAsUpdate(other, before)));
    vi.advanceTimersByTime(100);

    expect(doc.getText("t").toString()).toBe("남의 글 서버 본문");
    expect(updates(socket.takeFrames())).toEqual([]);
    expect(snap().unsaved).toBe(false);
  });

  it("로컬 편집은 50ms 동안 합쳐 seq를 붙여 보내고, ack·saved 뒤에는 보내지 않은 변경이 없다", () => {
    const { socket, doc, snap } = openDoc();
    typeLocal(doc, "가");
    typeLocal(doc, "나");
    expect(snap().unsaved).toBe(true);
    vi.advanceTimersByTime(49);
    expect(updates(socket.frames())).toHaveLength(0);
    vi.advanceTimersByTime(1);

    const [first] = updates(socket.takeFrames());
    expect(first.json).toEqual({ seq: 1 });
    const check = new Y.Doc();
    Y.applyUpdate(check, Y.encodeStateAsUpdate(serverDoc()));
    Y.applyUpdate(check, first.bin);
    expect(check.getText("t").toString()).toBe("서버 본문가나");

    typeLocal(doc, "다");
    vi.advanceTimersByTime(50);
    expect(updates(socket.takeFrames())[0].json).toEqual({ seq: 2 });

    socket.receive(frameOf("ack", DOC, { seq: 1 }));
    socket.receive(saved(Y.encodeStateVector(doc)));
    expect(snap().unsaved).toBe(true);
    socket.receive(frameOf("ack", DOC, { seq: 2 }));
    socket.receive(saved(Y.encodeStateVector(doc)));
    expect(snap().unsaved).toBe(false);
  });

  it("지우기만 한 편집도 보내지 않은 변경이다", () => {
    const { doc, snap } = openDoc();
    doc.getText("t").delete(0, 1);
    expect(snap().unsaved).toBe(true);
  });

  it("문서를 바꾸면 leave 뒤 새 문서를 join한다", () => {
    const { client, socket, snap } = openDoc();
    client.open("PAY-002");
    const frames = socket.takeFrames();
    expect(frames.map((f) => [f.kind, f.docId])).toEqual([
      ["leave", DOC],
      ["join", "PAY-002"],
    ]);
    expect(Array.from(frames[1].sv)).toEqual(Array.from(EMPTY_SV));
    expect(snap().doc).toBeNull();
    expect(snap().docId).toBe("PAY-002");
  });

  it("presence·tree·access·gone을 반영한다", () => {
    const { socket, snap, onTree, doc } = openDoc();
    socket.receive(frameOf("presence", DOC, { users: [{ id: "u_1", name: "김기획" }] }));
    expect(snap().presence).toEqual([{ id: "u_1", name: "김기획" }]);

    socket.receive(frameOf("tree", "", { head: "abc" }));
    expect(onTree).toHaveBeenCalledTimes(1);

    socket.receive(frameOf("access", DOC, { editable: false }));
    expect(snap().editable).toBe(false);
    socket.receive(frameOf("access", DOC, { editable: true }));
    expect(snap().editable).toBe(true);

    socket.receive(frameOf("gone", DOC, { reason: "hidden" }));
    expect(snap().gone).toBe("hidden");
    expect(snap().editable).toBe(false);
    typeLocal(doc, "가");
    vi.advanceTimersByTime(100);
    expect(updates(socket.takeFrames())).toEqual([]);
  });

  it("A → B → A로 빨리 바꾸면 앞의 join에 대한 응답은 버리고 마지막 join의 응답만 받는다", () => {
    const { client, snap } = setup();
    client.start();
    const socket = FakeWebSocket.latest();
    socket.open();
    client.open(DOC);
    client.open("PAY-002");
    client.open(DOC);
    expect(socket.takeFrames().map((f) => [f.kind, f.docId])).toEqual([
      ["join", DOC],
      ["leave", DOC],
      ["join", "PAY-002"],
      ["leave", "PAY-002"],
      ["join", DOC],
    ]);

    socket.receive(frameOf("error", DOC, { code: "RATE_LIMITED", message: "바쁨" }));
    expect(snap().joinRetrying).toBe(false);
    socket.receive(frameOf("joined", "PAY-002", { gen: GEN, editable: true, path: "b.md", title: "B" }, Y.encodeStateAsUpdate(serverDoc("B 본문"))));
    socket.receive(joined(serverDoc("새 본문"), EMPTY_SV));
    expect(snap().doc?.getText("t").toString()).toBe("새 본문");

    client.open("PAY-002");
    socket.takeFrames();
    socket.receive(frameOf("joined", "PAY-002", { gen: GEN, editable: true, path: "b.md", title: "B" }, Y.encodeStateAsUpdate(serverDoc("B 본문"))));
    expect(snap().doc?.getText("t").toString()).toBe("B 본문");
  });

  it("앞의 join에 대한 joined가 먼저 와도 받지 않는다", () => {
    const { client, snap } = setup();
    client.start();
    const socket = FakeWebSocket.latest();
    socket.open();
    client.open(DOC);
    client.open("PAY-002");
    client.open(DOC);
    socket.receive(joined(serverDoc("옛 본문"), EMPTY_SV));
    expect(snap().doc).toBeNull();
    socket.receive(joined(serverDoc("새 본문"), EMPTY_SV));
    expect(snap().doc?.getText("t").toString()).toBe("새 본문");
  });

  it.each(["hidden", "deleted"])("gone %s 때 보내지 않은 변경이 있으면 복사할 수 있게 남긴다", (reason) => {
    const { socket, doc, snap } = openDoc();
    typeLocal(doc, " 내 글");
    socket.receive(frameOf("gone", DOC, { reason }));
    expect(snap().gone).toBe(reason);
    expect(snap().lost).toBe("서버 본문 내 글");
  });

  it("joined의 본문을 적용하지 못하면 백오프 뒤 다시 join한다", () => {
    const { client, snap } = setup();
    client.start();
    client.open(DOC);
    const socket = FakeWebSocket.latest();
    socket.open();
    socket.takeFrames();
    socket.receive(frameOf("joined", DOC, { gen: GEN, editable: true, path: "a.md", title: "A" }, Uint8Array.of(1, 2, 3)));
    expect(snap().doc).toBeNull();
    expect(snap().joinRetrying).toBe(true);
    vi.advanceTimersByTime(2000);
    const [join] = socket.takeFrames();
    expect(join?.kind).toBe("join");
    socket.receive(joined(serverDoc(), join.sv));
    expect(snap().doc?.getText("t").toString()).toBe("서버 본문");
    expect(snap().joinRetrying).toBe(false);
  });

  it("gone 뒤에는 다시 연결해도 그 문서를 join하지 않는다", () => {
    const { socket } = openDoc();
    socket.receive(frameOf("gone", DOC, { reason: "deleted" }));
    socket.receive(frameOf("ping"));
    socket.serverClose(1012);
    vi.advanceTimersByTime(2000);
    const next = FakeWebSocket.latest();
    next.open();
    expect(next.kinds()).not.toContain("join");
  });
});

describe("LiveClient 다시 연결", () => {
  it("다시 연결하면 지금 sv로 join하고 서버가 모르는 변경만 diff로 보낸다", () => {
    const server = serverDoc();
    const { socket, doc, snap } = openDoc(server);
    socket.receive(frameOf("ping"));
    socket.serverClose(1006);
    typeLocal(doc, " 끊긴 동안");
    expect(snap().unsaved).toBe(true);

    vi.advanceTimersByTime(2000);
    const next = FakeWebSocket.latest();
    expect(next).not.toBe(socket);
    next.open();
    const [join] = next.takeFrames();
    expect(join.kind).toBe("join");
    expect(Array.from(join.sv)).toEqual(Array.from(Y.encodeStateVector(doc)));

    next.receive(joined(server, join.sv));
    const sent = updates(next.takeFrames());
    expect(sent).toHaveLength(1);
    Y.applyUpdate(server, sent[0].bin);
    expect(server.getText("t").toString()).toBe("서버 본문 끊긴 동안");
    expect(snap().source).toBe("open");
  });

  it("다시 연결해도 바뀐 것이 없으면 빈 diff를 보내지 않는다", () => {
    const server = serverDoc();
    const { socket } = openDoc(server);
    socket.receive(frameOf("ping"));
    socket.serverClose(1006);
    vi.advanceTimersByTime(2000);
    const next = FakeWebSocket.latest();
    next.open();
    const [join] = next.takeFrames();
    next.receive(joined(server, join.sv));
    vi.advanceTimersByTime(100);
    expect(updates(next.takeFrames())).toEqual([]);
  });

  it("끊긴 동안 지우기만 했으면 다시 연결할 때 보낸다", () => {
    const server = serverDoc();
    const { socket, doc } = openDoc(server);
    socket.receive(frameOf("ping"));
    socket.serverClose(1006);
    doc.getText("t").delete(0, 2);
    vi.advanceTimersByTime(2000);
    const next = FakeWebSocket.latest();
    next.open();
    const [join] = next.takeFrames();
    next.receive(joined(server, join.sv));
    const sent = updates(next.takeFrames());
    expect(sent).toHaveLength(1);
    Y.applyUpdate(server, sent[0].bin);
    expect(server.getText("t").toString()).toBe(" 본문");
  });

  it("gen이 바뀌면 보내지 못한 변경을 남기고 빈 sv로 다시 join해 새 문서로 바꾼다", () => {
    const server = serverDoc();
    const { socket, doc, snap } = openDoc(server);
    socket.receive(frameOf("ping"));
    socket.serverClose(1006);
    typeLocal(doc, " 내 글");
    vi.advanceTimersByTime(2000);
    const next = FakeWebSocket.latest();
    next.open();
    const [join] = next.takeFrames();

    const rebuilt = serverDoc("새 계보");
    next.receive(joined(rebuilt, join.sv, { gen: "gen-2" }));
    expect(snap().lost).toBe("서버 본문 내 글");
    expect(snap().doc).toBe(doc);
    expect(snap().editable).toBe(false);
    const [rejoin] = next.takeFrames();
    expect(rejoin.kind).toBe("join");
    expect(Array.from(rejoin.sv)).toEqual(Array.from(EMPTY_SV));

    next.receive(joined(rebuilt, rejoin.sv, { gen: "gen-2" }));
    expect(snap().doc).not.toBe(doc);
    expect(snap().doc?.getText("t").toString()).toBe("새 계보");
    expect(snap().source).toBe("reset");
    expect(snap().unsaved).toBe(false);
    expect(snap().lost).toBe("서버 본문 내 글");
  });

  it("gen이 바뀌어도 보내지 않은 변경이 없으면 알리지 않는다", () => {
    const server = serverDoc();
    const { socket, snap } = openDoc(server);
    socket.receive(frameOf("ping"));
    socket.serverClose(1006);
    vi.advanceTimersByTime(2000);
    const next = FakeWebSocket.latest();
    next.open();
    const [join] = next.takeFrames();
    next.receive(joined(serverDoc("새 계보"), join.sv, { gen: "gen-2" }));
    expect(snap().lost).toBeNull();
  });
});

describe("LiveClient 거부·상한", () => {
  it("FORBIDDEN이면 보내지 못한 변경을 남기고 서버 상태로 다시 만든다", () => {
    const server = serverDoc();
    const { socket, doc, snap } = openDoc(server);
    typeLocal(doc, " 거부될 글");
    vi.advanceTimersByTime(50);
    const [update] = updates(socket.takeFrames());
    socket.receive(frameOf("error", DOC, { code: "FORBIDDEN", message: "x", seq: update.json && (update.json as { seq: number }).seq }));

    expect(snap().lost).toBe("서버 본문 거부될 글");
    const [rejoin] = socket.takeFrames();
    expect(rejoin.kind).toBe("join");
    expect(Array.from(rejoin.sv)).toEqual(Array.from(EMPTY_SV));
    socket.receive(joined(server, rejoin.sv, { editable: false }));
    expect(snap().doc?.getText("t").toString()).toBe("서버 본문");
    expect(snap().editable).toBe(false);
    expect(snap().source).toBe("reset");
  });

  it("TOO_LARGE면 다시 만든 뒤 읽기 전용으로 둔다", () => {
    const server = serverDoc();
    const { socket, doc, snap } = openDoc(server);
    typeLocal(doc, " 큰 글");
    vi.advanceTimersByTime(50);
    const [update] = updates(socket.takeFrames());
    socket.receive(frameOf("error", DOC, { code: "TOO_LARGE", message: "x", seq: (update.json as { seq: number }).seq }));
    expect(snap().tooLarge).toBe(true);
    const [rejoin] = socket.takeFrames();
    socket.receive(joined(server, rejoin.sv));
    expect(snap().editable).toBe(false);
    expect(snap().tooLarge).toBe(true);
    typeLocal(snap().doc as Y.Doc, "더");
    vi.advanceTimersByTime(100);
    expect(updates(socket.takeFrames())).toEqual([]);
  });

  it("그 밖의 거부(seq 있음)는 다시 만들지 않는다", () => {
    const { socket, doc, snap } = openDoc();
    typeLocal(doc, "가");
    vi.advanceTimersByTime(50);
    const [update] = updates(socket.takeFrames());
    socket.receive(frameOf("error", DOC, { code: "BAD_REQUEST", message: "x", seq: (update.json as { seq: number }).seq }));
    expect(socket.takeFrames()).toEqual([]);
    expect(snap().lost).toBeNull();
    expect(snap().doc).toBe(doc);
  });

  it("프레임이 상한을 넘으면 보내지 않고 TOO_LARGE와 같이 다룬다", () => {
    const ctx = setup({ maxFrameBytes: 200 });
    ctx.client.start();
    ctx.client.open(DOC);
    const socket = FakeWebSocket.latest();
    socket.open();
    const [join] = socket.takeFrames();
    socket.receive(joined(serverDoc(), join.sv));
    const doc = ctx.snap().doc as Y.Doc;
    typeLocal(doc, "가".repeat(300));
    vi.advanceTimersByTime(50);
    const frames = socket.takeFrames();
    expect(updates(frames)).toEqual([]);
    expect(frames.map((f) => f.kind)).toEqual(["join"]);
    expect(ctx.snap().tooLarge).toBe(true);
    expect(ctx.snap().lost).toContain("가가가");
  });

  it("update를 보낸 직후 비정상 닫힘이 2번 이어지면 TOO_LARGE로 다룬다", () => {
    const server = serverDoc();
    const { socket, doc, snap } = openDoc(server, { maxFrameBytes: BIG_LIMIT });
    typeLocal(doc, BIG_TEXT);
    vi.advanceTimersByTime(50);
    socket.serverClose(1006);
    expect(snap().tooLarge).toBe(false);

    vi.advanceTimersByTime(2000);
    const second = FakeWebSocket.latest();
    second.open();
    const [join] = second.takeFrames();
    second.receive(joined(server, join.sv));
    expect(updates(second.takeFrames())).toHaveLength(1);
    second.serverClose(1006);
    expect(snap().tooLarge).toBe(true);
    expect(snap().editable).toBe(false);
  });

  it("update와 무관한 닫힘이 사이에 있으면 이어진 것으로 세지 않는다", () => {
    const server = serverDoc();
    const { socket, doc, snap } = openDoc(server, { maxFrameBytes: BIG_LIMIT });
    typeLocal(doc, BIG_TEXT);
    vi.advanceTimersByTime(50);
    socket.serverClose(1006);

    vi.advanceTimersByTime(2000);
    const quiet = FakeWebSocket.latest();
    quiet.open();
    quiet.serverClose(1006);

    vi.advanceTimersByTime(4000);
    const third = FakeWebSocket.latest();
    third.open();
    const [join] = third.takeFrames();
    third.receive(joined(server, join.sv));
    expect(updates(third.takeFrames())).toHaveLength(1);
    third.serverClose(1006);
    expect(snap().tooLarge).toBe(false);
  });

  /** 큰 update를 보낸 직후 1006으로 닫히고, 다시 연결해 같은 큰 차이를 보낸 상태 */
  function bigCloseThenResend() {
    const server = serverDoc();
    const ctx = openDoc(server, { maxFrameBytes: BIG_LIMIT });
    typeLocal(ctx.doc, BIG_TEXT);
    vi.advanceTimersByTime(50);
    const [first] = updates(ctx.socket.takeFrames());
    expect(first).toBeDefined();
    ctx.socket.serverClose(1006);
    vi.advanceTimersByTime(2000);
    const second = FakeWebSocket.latest();
    second.open();
    const [join] = second.takeFrames();
    second.receive(joined(server, join.sv));
    expect(updates(second.takeFrames())).toHaveLength(1);
    return { ...ctx, second };
  }

  it.each([1009])("큰 update를 보낸 직후 %i로 닫혀도 센다", (code) => {
    const { second, snap } = bigCloseThenResend();
    second.serverClose(code);
    expect(snap().tooLarge).toBe(true);
  });

  it.each([1011, 4401, 4404])("%i로 닫히면 큰 update를 보낸 뒤라도 세지 않는다", (code) => {
    const { second, snap } = bigCloseThenResend();
    second.serverClose(code);
    expect(snap().tooLarge).toBe(false);
  });

  it("작은 update 뒤의 끊김은 세지 않는다", () => {
    const server = serverDoc();
    const { socket, doc, snap } = openDoc(server);
    typeLocal(doc, " 작은 글");
    vi.advanceTimersByTime(50);
    socket.serverClose(1006);
    vi.advanceTimersByTime(2000);
    const second = FakeWebSocket.latest();
    second.open();
    const [join] = second.takeFrames();
    second.receive(joined(server, join.sv));
    expect(updates(second.takeFrames())).toHaveLength(1);
    second.serverClose(1006);
    expect(snap().tooLarge).toBe(false);
  });

  it("보낸 뒤 5초가 지나 닫히면 세지 않는다", () => {
    const { second, snap } = bigCloseThenResend();
    vi.advanceTimersByTime(6000);
    second.serverClose(1006);
    expect(snap().tooLarge).toBe(false);
  });

  it("받은 것이 없어 내가 버린 연결은 세지 않는다", () => {
    const { second, snap, client } = bigCloseThenResend();
    vi.advanceTimersByTime(57_000);
    typeLocal(client.getSnapshot().doc as Y.Doc, BIG_TEXT);
    vi.advanceTimersByTime(50);
    expect(updates(second.takeFrames())).toHaveLength(1);
    vi.advanceTimersByTime(3000);
    expect(second.closedWith).not.toBeNull();
    expect(snap().tooLarge).toBe(false);
  });

  it("seq 없는 join 오류면 다시 시도 중으로 두고 백오프 뒤 다시 join한다", () => {
    const { client, snap } = setup();
    client.start();
    client.open(DOC);
    const socket = FakeWebSocket.latest();
    socket.open();
    socket.takeFrames();
    socket.receive(frameOf("error", DOC, { code: "RATE_LIMITED", message: "바쁨" }));
    expect(snap().joinRetrying).toBe(true);
    vi.advanceTimersByTime(1999);
    expect(socket.kinds()).not.toContain("join");
    vi.advanceTimersByTime(1);
    const [join] = socket.takeFrames();
    expect(join.kind).toBe("join");
    socket.receive(joined(serverDoc(), join.sv));
    expect(snap().joinRetrying).toBe(false);
  });
});

describe("LiveClient 생존 확인·백오프", () => {
  it("30초마다 ping을 보내고, 60초 동안 받은 것이 없으면 닫고 다시 연결한다", () => {
    const { socket } = openDoc();
    vi.advanceTimersByTime(30_000);
    expect(socket.takeFrames().map((f) => f.kind)).toEqual(["ping"]);
    vi.advanceTimersByTime(29_999);
    expect(socket.closedWith).toBeNull();
    vi.advanceTimersByTime(1);
    expect(socket.closedWith).not.toBeNull();
    const count = FakeWebSocket.instances.length;
    vi.advanceTimersByTime(2000);
    expect(FakeWebSocket.instances.length).toBe(count + 1);
  });

  it("받은 프레임이 있으면 60초 시계를 다시 잰다", () => {
    const { socket } = openDoc();
    vi.advanceTimersByTime(50_000);
    socket.receive(frameOf("pong"));
    vi.advanceTimersByTime(50_000);
    expect(socket.closedWith).toBeNull();
  });

  it("연결 실패가 이어지면 2초부터 두 배로 최대 30초까지 기다린다", () => {
    const { client, checkTree } = setup();
    checkTree.mockResolvedValue(0);
    client.start();
    const waits: number[] = [];
    for (let i = 0; i < 7; i += 1) {
      const socket = FakeWebSocket.latest();
      socket.serverClose(1006);
      const before = FakeWebSocket.instances.length;
      let waited = 0;
      while (FakeWebSocket.instances.length === before && waited < 60_000) {
        vi.advanceTimersByTime(1000);
        waited += 1000;
      }
      waits.push(waited);
    }
    expect(waits).toEqual([2000, 4000, 8000, 16000, 30000, 30000, 30000]);
  });

  it("열린 뒤 프레임을 받은 연결이 닫히면 2초로 돌아간다(4429는 제외)", () => {
    const { client } = setup();
    client.start();
    FakeWebSocket.latest().serverClose(1006);
    vi.advanceTimersByTime(2000);
    FakeWebSocket.latest().serverClose(1006);
    vi.advanceTimersByTime(4000);
    const healthy = FakeWebSocket.latest();
    healthy.open();
    healthy.receive(frameOf("ping"));
    healthy.serverClose(1012);
    const before = FakeWebSocket.instances.length;
    vi.advanceTimersByTime(2000);
    expect(FakeWebSocket.instances.length).toBe(before + 1);

    const limited = FakeWebSocket.latest();
    limited.open();
    limited.receive(frameOf("ping"));
    limited.serverClose(4429);
    const after = FakeWebSocket.instances.length;
    vi.advanceTimersByTime(2000);
    expect(FakeWebSocket.instances.length).toBe(after);
    vi.advanceTimersByTime(2000);
    expect(FakeWebSocket.instances.length).toBe(after + 1);
  });

  it("열렸지만 프레임을 받지 못하고 닫히면 대기를 되돌리지 않는다", () => {
    const { client } = setup();
    client.start();
    FakeWebSocket.latest().serverClose(1006);
    vi.advanceTimersByTime(2000);
    const silent = FakeWebSocket.latest();
    silent.open();
    silent.serverClose(1006);
    const before = FakeWebSocket.instances.length;
    vi.advanceTimersByTime(2000);
    expect(FakeWebSocket.instances.length).toBe(before);
    vi.advanceTimersByTime(2000);
    expect(FakeWebSocket.instances.length).toBe(before + 1);
  });

  it("4401이면 로그인이 필요하다고 알리고 다시 연결하지 않는다", () => {
    const { socket, snap } = openDoc();
    socket.serverClose(4401);
    expect(snap().connection).toBe("signedOut");
    expect(snap().editable).toBe(false);
    const count = FakeWebSocket.instances.length;
    vi.advanceTimersByTime(120_000);
    expect(FakeWebSocket.instances.length).toBe(count);
  });

  it("4404면 권한이 없다고 알리고 다시 연결하지 않는다", () => {
    const { socket, snap } = openDoc();
    socket.serverClose(4404);
    expect(snap().connection).toBe("noAccess");
    const count = FakeWebSocket.instances.length;
    vi.advanceTimersByTime(120_000);
    expect(FakeWebSocket.instances.length).toBe(count);
  });

  it.each([
    [401, "signedOut"],
    [404, "noAccess"],
  ] as const)("연결 실패가 3번 이어지면 트리로 확인한다: %i → %s", async (status, connection) => {
    const { client, checkTree, snap } = setup();
    checkTree.mockResolvedValue(status);
    client.start();
    FakeWebSocket.latest().serverClose(1006);
    vi.advanceTimersByTime(2000);
    FakeWebSocket.latest().serverClose(1006);
    vi.advanceTimersByTime(4000);
    expect(checkTree).not.toHaveBeenCalled();
    FakeWebSocket.latest().serverClose(1006);
    expect(checkTree).toHaveBeenCalledTimes(1);
    await vi.advanceTimersByTimeAsync(0);
    expect(snap().connection).toBe(connection);
    const count = FakeWebSocket.instances.length;
    await vi.advanceTimersByTimeAsync(120_000);
    expect(FakeWebSocket.instances.length).toBe(count);
  });

  it("트리는 되는데 연결이 계속 실패하면 읽기 전용 안내를 두고 30초 간격으로 다시 시도한다", async () => {
    const { client, snap } = setup();
    client.start();
    FakeWebSocket.latest().serverClose(1006);
    vi.advanceTimersByTime(2000);
    FakeWebSocket.latest().serverClose(1006);
    vi.advanceTimersByTime(4000);
    FakeWebSocket.latest().serverClose(1006);
    await vi.advanceTimersByTimeAsync(0);
    expect(snap().unavailable).toBe(true);
    const count = FakeWebSocket.instances.length;
    await vi.advanceTimersByTimeAsync(29_000);
    expect(FakeWebSocket.instances.length).toBe(count);
    await vi.advanceTimersByTimeAsync(1000);
    expect(FakeWebSocket.instances.length).toBe(count + 1);
  });

  it("3초 넘게 연결되지 않을 때만 끊김으로 알린다", () => {
    const { socket, snap } = openDoc();
    socket.receive(frameOf("ping"));
    socket.serverClose(1006);
    expect(snap().offline).toBe(false);
    vi.advanceTimersByTime(2000);
    FakeWebSocket.latest().open();
    vi.advanceTimersByTime(5000);
    expect(snap().offline).toBe(false);
    FakeWebSocket.latest().receive(frameOf("ping"));
    FakeWebSocket.latest().serverClose(1006);
    vi.advanceTimersByTime(3000);
    expect(snap().offline).toBe(true);
  });
});

describe("LiveClient 한도·정리", () => {
  it("join은 1초에 4개까지만 보낸다", () => {
    const { client } = setup();
    client.start();
    const socket = FakeWebSocket.latest();
    socket.open();
    for (let i = 1; i <= 6; i += 1) client.open(`DOC-${i}`);
    expect(socket.kinds().filter((k) => k === "join")).toHaveLength(4);
    vi.advanceTimersByTime(1000);
    expect(socket.kinds().filter((k) => k === "join")).toHaveLength(6);
  });

  it("dispose 뒤에는 타이머·다시 연결·보내기가 모두 멈춘다", () => {
    const { client, socket, doc } = openDoc();
    const count = FakeWebSocket.instances.length;
    typeLocal(doc, "가");
    client.dispose();
    expect(socket.closedWith).toBe(1000);
    socket.sent = [];
    vi.advanceTimersByTime(120_000);
    typeLocal(doc, "나");
    vi.advanceTimersByTime(1000);
    expect(socket.sent).toEqual([]);
    expect(FakeWebSocket.instances.length).toBe(count);
    expect(vi.getTimerCount()).toBe(0);
  });

  it("REMOTE origin은 로컬 편집으로 세지 않는다", () => {
    const { doc, snap } = openDoc();
    const other = new Y.Doc();
    other.getText("t").insert(0, "x");
    Y.applyUpdate(doc, Y.encodeStateAsUpdate(other), REMOTE);
    expect(snap().unsaved).toBe(false);
  });
});
