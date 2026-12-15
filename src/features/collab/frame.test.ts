import { readFileSync } from "node:fs";
import path from "node:path";
import { describe, expect, it } from "vitest";
import { decodeFrame, encodeFrame, type FrameKind } from "./frame";

type FrameCase = { name: string; kind: FrameKind; docId: string; json: string | null; bin: string; sv: string; hex: string };
type InvalidCase = { name: string; hex: string; error: string };
type Contract = { cases: FrameCase[]; invalid: InvalidCase[] };

// Why: jsdom 환경에서는 import.meta.url이 파일 경로가 아니다. vitest는 저장소 루트에서 돈다.
const contract = JSON.parse(readFileSync(path.join(process.cwd(), "contract/ws/frames.json"), "utf8")) as Contract;
const fromHex = (hex: string) => Uint8Array.from(hex.match(/../g) ?? [], (byte) => parseInt(byte, 16));

describe("channel 프레임 codec (contract/ws/frames.json)", () => {
  it.each(contract.cases.map((c) => [c.name, c] as const))("ct10 %s: Rust가 만든 프레임을 같은 값으로 읽는다", (_name, c) => {
    const frame = decodeFrame(fromHex(c.hex).buffer);

    expect(frame.kind).toBe(c.kind);
    expect(frame.docId).toBe(c.docId);
    expect(frame.json).toEqual(c.json === null ? null : JSON.parse(c.json));
    expect([...frame.bin]).toEqual([...fromHex(c.bin)]);
    expect([...frame.sv]).toEqual([...fromHex(c.sv)]);
  });

  it.each(contract.cases.map((c) => [c.name, c] as const))("ct10 %s: 같은 바이트로 쓴다", (_name, c) => {
    const bytes = encodeFrame({
      kind: c.kind,
      docId: c.docId,
      json: c.json === null ? null : JSON.parse(c.json),
      bin: fromHex(c.bin),
      sv: fromHex(c.sv),
    });

    expect([...bytes]).toEqual([...fromHex(c.hex)]);
  });

  it.each(contract.invalid.map((c) => [c.name, c] as const))("ct10 %s: 틀린 프레임은 읽지 않는다", (_name, c) => {
    expect(() => decodeFrame(fromHex(c.hex))).toThrow();
  });
});
