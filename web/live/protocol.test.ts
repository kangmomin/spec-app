import { readFileSync } from "node:fs";
import path from "node:path";
import { describe, expect, it } from "vitest";
import * as Y from "yjs";
import {
  addsToServer,
  decodeSv,
  EMPTY_SV,
  hasUnsentChanges,
  joinedInfo,
  joinFrame,
  leaveFrame,
  MAX_FRAME_BYTES,
  pingFrame,
  RateWindow,
  updateFrame,
} from "./protocol";

type FrameCase = { name: string; kind: string; docId: string; json: string | null; bin: string; sv: string; hex: string };
type FramesContract = { limits: { smallFrameMax: number; docFrameMax: string }; cases: FrameCase[] };

const contract = JSON.parse(readFileSync(path.join(process.cwd(), "contract/ws/frames.json"), "utf8")) as FramesContract;
const fromHex = (hex: string) => Uint8Array.from(hex.match(/../g) ?? [], (byte) => parseInt(byte, 16));
const toHex = (bytes: Uint8Array) => Array.from(bytes, (byte) => byte.toString(16).padStart(2, "0")).join("");
const caseOf = (name: string) => {
  const found = contract.cases.find((c) => c.name === name);
  if (!found) throw new Error(name);
  return found;
};

function textDoc(text: string, clientID?: number): Y.Doc {
  const doc = new Y.Doc();
  if (clientID !== undefined) doc.clientID = clientID;
  doc.getText("t").insert(0, text);
  return doc;
}

function svOf(doc: Y.Doc) {
  return decodeSv(Y.encodeStateVector(doc));
}

describe("웹 실시간 프레임 (contract/ws/frames.json)", () => {
  it("join·update·leave·ping 프레임이 계약 사례와 같은 바이트다", () => {
    expect(toHex(joinFrame("ENR-001", fromHex(caseOf("join").sv)))).toBe(caseOf("join").hex);
    expect(toHex(updateFrame("ENR-001", 12, fromHex(caseOf("update from client").bin)))).toBe(caseOf("update from client").hex);
    expect(toHex(leaveFrame("ENR-001"))).toBe(caseOf("leave").hex);
    expect(toHex(pingFrame())).toBe(caseOf("ping").hex);
  });

  it("처음 join의 빈 sv는 계약 사례와 같다", () => {
    expect(toHex(EMPTY_SV)).toBe(caseOf("join").sv);
    expect(toHex(Y.encodeStateVector(new Y.Doc()))).toBe(caseOf("join").sv);
  });

  it("joined JSON을 읽는다", () => {
    const joined = caseOf("joined");
    expect(joinedInfo(JSON.parse(joined.json ?? "null"))).toEqual({
      gen: "7c9e6679-7425-40de-944b-e07fc1f90ae7",
      editable: true,
      path: "정책/수강권.md",
      title: "수강권",
    });
    expect(joinedInfo({ editable: true })).toBeNull();
  });

  it("보내기 상한은 계약 기본값(4 MiB × 2 + 작은 프레임 상한)이다", () => {
    expect(contract.limits.docFrameMax).toBe("DOC_MAX_BYTES * 2 + smallFrameMax");
    expect(MAX_FRAME_BYTES).toBe(4 * 1024 * 1024 * 2 + contract.limits.smallFrameMax);
  });
});

describe("addsToServer (앱 adds_to_server와 같은 판정)", () => {
  it("서버와 같은 상태면 보내지 않는다(빈 diff)", () => {
    const server = textDoc("가나다", 1);
    const local = new Y.Doc();
    Y.applyUpdate(local, Y.encodeStateAsUpdate(server));
    const serverSv = Y.encodeStateVector(server);
    const diff = Y.encodeStateAsUpdate(local, serverSv);
    expect(addsToServer(svOf(local), decodeSv(serverSv), diff, Y.encodeStateAsUpdate(server, Y.encodeStateVector(local)))).toBe(false);
  });

  it("서버가 모르는 블록이 있으면 보낸다", () => {
    const server = textDoc("가", 1);
    const local = new Y.Doc();
    local.clientID = 2;
    Y.applyUpdate(local, Y.encodeStateAsUpdate(server));
    local.getText("t").insert(1, "나");
    const serverSv = Y.encodeStateVector(server);
    const diff = Y.encodeStateAsUpdate(local, serverSv);
    expect(addsToServer(svOf(local), decodeSv(serverSv), diff, Y.encodeStateAsUpdate(server, Y.encodeStateVector(local)))).toBe(true);
  });

  it("지우기만 한 편집은 clock이 늘지 않아도 보낸다", () => {
    const server = textDoc("가나다", 1);
    const local = new Y.Doc();
    local.clientID = 2;
    Y.applyUpdate(local, Y.encodeStateAsUpdate(server));
    local.getText("t").delete(0, 1);
    expect(svOf(local)).toEqual(svOf(server));
    const serverSv = Y.encodeStateVector(server);
    const diff = Y.encodeStateAsUpdate(local, serverSv);
    expect(addsToServer(svOf(local), decodeSv(serverSv), diff, Y.encodeStateAsUpdate(server, Y.encodeStateVector(local)))).toBe(true);
  });

  it("서버도 이미 지운 것은 다시 보내지 않는다", () => {
    const server = textDoc("가나다", 1);
    server.getText("t").delete(0, 1);
    const local = new Y.Doc();
    Y.applyUpdate(local, Y.encodeStateAsUpdate(server));
    const serverSv = Y.encodeStateVector(server);
    const diff = Y.encodeStateAsUpdate(local, serverSv);
    expect(addsToServer(svOf(local), decodeSv(serverSv), diff, Y.encodeStateAsUpdate(server, Y.encodeStateVector(local)))).toBe(false);
  });
});

describe("hasUnsentChanges (앱 mine·unconfirmed와 같은 판정)", () => {
  it("내 client가 저장된 sv보다 앞서면 보내지 않은 변경이다", () => {
    const doc = textDoc("가", 7);
    expect(hasUnsentChanges({ local: svOf(doc), saved: new Map(), mine: [7], unconfirmed: false })).toBe(true);
    expect(hasUnsentChanges({ local: svOf(doc), saved: svOf(doc), mine: [7], unconfirmed: false })).toBe(false);
  });

  it("다른 사람의 변경만 앞서면 보내지 않은 변경이 아니다", () => {
    const doc = textDoc("가", 7);
    expect(hasUnsentChanges({ local: svOf(doc), saved: new Map(), mine: [8], unconfirmed: false })).toBe(false);
  });

  it("확인 안 된 편집(지우기만 한 편집 포함)이 있으면 보내지 않은 변경이다", () => {
    expect(hasUnsentChanges({ local: new Map(), saved: new Map(), mine: [], unconfirmed: true })).toBe(true);
  });
});

describe("decodeSv", () => {
  it("빈 바이트는 빈 상태다", () => {
    expect(decodeSv(new Uint8Array())).toEqual(new Map());
  });
});

describe("RateWindow", () => {
  it("1초에 상한까지만 허락하고 기다릴 시간을 알려 준다", () => {
    const window = new RateWindow(4);
    for (let i = 0; i < 4; i += 1) {
      expect(window.wait(1000 + i)).toBe(0);
      window.hit(1000 + i);
    }
    expect(window.wait(1004)).toBe(996);
    expect(window.wait(2000)).toBe(0);
  });
});
