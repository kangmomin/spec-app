import * as Y from "yjs";
import { encodeFrame, type FrameKind } from "@/features/collab/frame";

export type GoneReason = "deleted" | "hidden" | "unsupported";
export type PresenceUser = { id: string; name: string };
export type StateVector = Map<number, number>;

/** Why: 서버·다른 사람에게서 온 update를 표시한다. 이 origin의 update는 다시 보내지 않는다 */
export const REMOTE = Symbol("web-live-remote");

// Why: 웹은 서버의 DOC_MAX_BYTES를 모른다. 서버 기본값으로 계약의 문서 프레임 상한을 계산한다.
export const DEFAULT_DOC_MAX_BYTES = 4 * 1024 * 1024;
export const SMALL_FRAME_MAX = 64 * 1024;
export const MAX_FRAME_BYTES = DEFAULT_DOC_MAX_BYTES * 2 + SMALL_FRAME_MAX;

/** 아무것도 없는 Y 문서의 state vector(처음 join·다시 만들기) */
export const EMPTY_SV = Uint8Array.of(0);

const EMPTY = new Uint8Array();

function frame(kind: FrameKind, docId: string, json: unknown = null, bin: Uint8Array = EMPTY, sv: Uint8Array = EMPTY): Uint8Array {
  return encodeFrame({ kind, docId, json, bin, sv });
}

export function joinFrame(docId: string, sv: Uint8Array): Uint8Array {
  return frame("join", docId, null, EMPTY, sv);
}

export function updateFrame(docId: string, seq: number, update: Uint8Array): Uint8Array {
  return frame("update", docId, { seq }, update);
}

export function leaveFrame(docId: string): Uint8Array {
  return frame("leave", docId);
}

export function pingFrame(): Uint8Array {
  return frame("ping", "");
}

export function decodeSv(bytes: Uint8Array): StateVector {
  if (bytes.length === 0) return new Map();
  try {
    return Y.decodeStateVector(bytes);
  } catch {
    return new Map();
  }
}

export function stateOf(doc: Y.Doc): StateVector {
  return Y.decodeStateVector(Y.encodeStateVector(doc));
}

/** Why: 지운 범위가 서버가 지운 범위 안에 모두 들어 있는지. 서버 범위는 정렬·병합된 것이다 */
function covered(ranges: { clock: number; len: number }[], clock: number, len: number): boolean {
  return ranges.some((range) => range.clock <= clock && clock + len <= range.clock + range.len);
}

/**
 * `diff`에 서버가 모르는 변경이 있는지: 서버 sv 밖의 블록, 또는 서버가 보낸 update의 delete set에 없는 삭제.
 * Why: diff는 로컬의 delete set 전부를 담는다. 삭제를 한 번이라도 한 문서는 join할 때마다 빈 변경을 다시 보내게 된다.
 */
export function addsToServer(local: StateVector, server: StateVector, diff: Uint8Array, serverUpdate: Uint8Array): boolean {
  for (const [client, clock] of local) {
    if (clock > (server.get(client) ?? 0)) return true;
  }
  let diffDs;
  try {
    diffDs = Y.decodeUpdate(diff).ds;
  } catch {
    return true;
  }
  let serverDs;
  try {
    serverDs = Y.mergeDeleteSets([Y.decodeUpdate(serverUpdate).ds]);
  } catch {
    serverDs = Y.createDeleteSet();
  }
  for (const [client, items] of diffDs.clients) {
    const ranges = serverDs.clients.get(client) ?? [];
    if (items.some((item) => !covered(ranges, item.clock, item.len))) return true;
  }
  return false;
}

/** 이 탭의 client가 저장된 sv보다 앞서는지 */
export function isAhead(local: StateVector, saved: StateVector, mine: Iterable<number>): boolean {
  for (const client of mine) {
    if ((local.get(client) ?? 0) > (saved.get(client) ?? 0)) return true;
  }
  return false;
}

/** 서버에 저장되었다고 확인하지 못한 내 편집이 있다 */
export function hasUnsentChanges(state: { local: StateVector; saved: StateVector; mine: Iterable<number>; unconfirmed: boolean }): boolean {
  return state.unconfirmed || isAhead(state.local, state.saved, state.mine);
}

function record(json: unknown): Record<string, unknown> {
  return typeof json === "object" && json !== null ? (json as Record<string, unknown>) : {};
}

export type JoinedInfo = { gen: string; editable: boolean; path: string | null; title: string | null };

export function joinedInfo(json: unknown): JoinedInfo | null {
  const value = record(json);
  if (typeof value.gen !== "string") return null;
  return {
    gen: value.gen,
    editable: value.editable === true,
    path: typeof value.path === "string" ? value.path : null,
    title: typeof value.title === "string" ? value.title : null,
  };
}

export function seqOf(json: unknown): number | null {
  const seq = record(json).seq;
  return typeof seq === "number" && Number.isSafeInteger(seq) ? seq : null;
}

export function errorOf(json: unknown): { code: string; seq: number | null } | null {
  const code = record(json).code;
  return typeof code === "string" ? { code, seq: seqOf(json) } : null;
}

export function editableOf(json: unknown): boolean {
  return record(json).editable === true;
}

export function usersOf(json: unknown): PresenceUser[] {
  const users = record(json).users;
  if (!Array.isArray(users)) return [];
  return users.filter(
    (u): u is PresenceUser => typeof u === "object" && u !== null && typeof u.id === "string" && typeof u.name === "string",
  );
}

export function goneOf(json: unknown): GoneReason {
  const reason = record(json).reason;
  return reason === "hidden" || reason === "unsupported" ? reason : "deleted";
}

/** 1초 동안 보낸 수를 센다. 서버 상한보다 낮게 둔다 */
export class RateWindow {
  private readonly limit: number;
  private readonly times: number[] = [];

  constructor(limit: number) {
    this.limit = limit;
  }

  /** 지금 보내려면 기다려야 하는 ms. 0이면 바로 보낼 수 있다 */
  wait(now: number): number {
    while (this.times.length > 0 && now - this.times[0] >= 1000) this.times.shift();
    return this.times.length < this.limit ? 0 : this.times[0] + 1000 - now;
  }

  hit(now: number) {
    this.times.push(now);
  }
}
