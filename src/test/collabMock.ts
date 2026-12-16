import { getSchema } from "@tiptap/core";
import { prosemirrorJSONToYDoc } from "@tiptap/y-tiptap";
import { vi } from "vitest";
import * as Y from "yjs";
import { schemaExtensions } from "@/lib/editorExtensions";
import * as ipc from "@/lib/ipc";
import type { CollabOpenResult, CollabReason, DocMeta } from "@/lib/ipc";
import { parseMarkdown } from "@/lib/markdown";

// Why: 테스트가 Rust 대신 channel 프레임을 만든다. 배치는 contract/ws/frames.json과 같다(길이 big-endian).
const KIND_CODES = {
  join: 1,
  joined: 2,
  update: 3,
  ack: 4,
  saved: 5,
  leave: 6,
  presence: 7,
  access: 8,
  gone: 9,
  tree: 10,
  error: 11,
  ping: 12,
  pong: 13,
  ready: 14,
  reset: 15,
  rejected: 16,
} as const;

export type TestFrameKind = keyof typeof KIND_CODES;
export type TestFrame = { kind: TestFrameKind; docId?: string; json?: unknown; bin?: Uint8Array; sv?: Uint8Array };

export function encodeTestFrame({ kind, docId = "", json, bin = new Uint8Array(), sv = new Uint8Array() }: TestFrame): ArrayBuffer {
  const text = new TextEncoder();
  const id = text.encode(docId);
  const jsonBytes = json === undefined || json === null ? new Uint8Array() : text.encode(JSON.stringify(json));
  const out = new Uint8Array(2 + id.length + 12 + jsonBytes.length + bin.length + sv.length);
  const view = new DataView(out.buffer);
  out[0] = KIND_CODES[kind];
  out[1] = id.length;
  out.set(id, 2);
  let at = 2 + id.length;
  for (const field of [jsonBytes, bin, sv]) {
    view.setUint32(at, field.length, false);
    out.set(field, at + 4);
    at += 4 + field.length;
  }
  return out.buffer;
}

const schema = getSchema(schemaExtensions);

export type YMeta = Pick<DocMeta, "status" | "version" | "features" | "related" | "qa">;

/** Markdown 본문과 meta로 서버 Y 상태(v1 update)를 만든다 */
export function yState(markdown: string, meta?: YMeta): Uint8Array {
  const doc = prosemirrorJSONToYDoc(schema, parseMarkdown(markdown), "body");
  if (meta) {
    const map = doc.getMap("meta");
    doc.transact(() => {
      map.set("status", meta.status);
      map.set("version", meta.version);
      map.set("features", meta.features);
      map.set("related", meta.related);
      map.set("qa", meta.qa);
    });
  }
  return Y.encodeStateAsUpdate(doc);
}

/** 다른 사람(다른 client id)의 변경을 base 상태 위에서 만들어 그 차이 update만 돌려준다 */
export function remoteChange(base: Uint8Array, change: (doc: Y.Doc) => void): Uint8Array {
  const doc = new Y.Doc();
  Y.applyUpdate(doc, base);
  const before = Y.encodeStateVector(doc);
  change(doc);
  return Y.encodeStateAsUpdate(doc, before);
}

/** body 끝에 문단 1개를 붙인다 */
export function appendParagraph(doc: Y.Doc, text: string) {
  const paragraph = new Y.XmlElement("paragraph");
  paragraph.insert(0, [new Y.XmlText(text)]);
  doc.getXmlFragment("body").push([paragraph]);
}

export function bodyText(doc: Y.Doc): string {
  return doc.getXmlFragment("body").toDOM().textContent ?? "";
}

type RelaySession = {
  id: string;
  path: string;
  docId: string;
  onMessage: (message: ArrayBuffer) => void;
};

type OpenReply = { editable: boolean; reason?: CollabReason; title: string; docId: string; gen: string };

export type RelayPush = { session: string; seq: number; update: Uint8Array };

/**
 * 가짜 relay: 서버 Y.Doc 1개와 세션들. 받은 update는 다른 세션에만 보내고(echo 없음) 보낸 세션에는 ack만 보낸다.
 */
export class FakeRelay {
  readonly server = new Y.Doc();
  readonly sessions: RelaySession[] = [];
  readonly pushes: RelayPush[] = [];
  readonly flushes: string[] = [];
  readonly closes: string[] = [];
  reply: OpenReply;
  private count = 0;

  constructor(
    private readonly initial: Uint8Array,
    reply: Partial<OpenReply> = {},
  ) {
    Y.applyUpdate(this.server, initial);
    this.reply = { editable: true, title: "환불", docId: "PAY-001", gen: "g1", ...reply };
  }

  open = async (path: string, docId: string | null, onMessage: (message: ArrayBuffer) => void): Promise<CollabOpenResult> => {
    this.count += 1;
    const session: RelaySession = { id: `s-${this.count}`, path, docId: docId ?? this.reply.docId, onMessage };
    this.sessions.push(session);
    const { editable, reason, title, gen } = this.reply;
    return {
      session: session.id,
      docId: session.docId,
      gen,
      path,
      title,
      editable,
      ...(reason ? { reason } : {}),
      update: Y.encodeStateAsUpdate(this.server),
    };
  };

  push = async (session: string, seq: number, update: Uint8Array): Promise<void> => {
    this.pushes.push({ session, seq, update });
    Y.applyUpdate(this.server, update, "relay");
    for (const other of this.sessions) {
      if (other.id !== session) other.onMessage(encodeTestFrame({ kind: "update", docId: other.docId, bin: update }));
    }
    this.send(session, { kind: "ack", json: { seq } });
  };

  flush = async (session: string): Promise<void> => {
    this.flushes.push(session);
  };

  close = async (session: string): Promise<void> => {
    this.closes.push(session);
  };

  /** 세션 channel로 프레임을 보낸다. docId를 주지 않으면 그 세션의 docId */
  send(sessionId: string, frame: TestFrame) {
    const session = this.sessions.find((s) => s.id === sessionId);
    if (!session) throw new Error(`FakeRelay: 없는 세션입니다: ${sessionId}`);
    session.onMessage(encodeTestFrame({ docId: session.docId, ...frame }));
  }

  /** 다른 사람의 변경을 서버에 적용하고 모든 세션에 보낸다 */
  remote(change: (doc: Y.Doc) => void): Uint8Array {
    const update = remoteChange(Y.encodeStateAsUpdate(this.server), change);
    Y.applyUpdate(this.server, update, "relay");
    for (const session of this.sessions) {
      session.onMessage(encodeTestFrame({ kind: "update", docId: session.docId, bin: update }));
    }
    return update;
  }

  pushesOf(session: string): RelayPush[] {
    return this.pushes.filter((p) => p.session === session);
  }

  /** 받은 update가 바꾼 meta 키 */
  changedMetaKeys(): string[] {
    const mirror = new Y.Doc();
    const keys = new Set<string>();
    Y.applyUpdate(mirror, this.initial);
    mirror.getMap("meta").observe((event) => event.keysChanged.forEach((key) => keys.add(key)));
    for (const push of this.pushes) Y.applyUpdate(mirror, push.update);
    return [...keys].sort();
  }
}

export function installRelay(relay: FakeRelay) {
  vi.mocked(ipc.collabOpen).mockImplementation(relay.open);
  vi.mocked(ipc.collabPush).mockImplementation(relay.push);
  vi.mocked(ipc.collabFlush).mockImplementation(relay.flush);
  vi.mocked(ipc.collabClose).mockImplementation(relay.close);
}
