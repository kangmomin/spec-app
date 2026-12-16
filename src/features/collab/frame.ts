// Why: Rust `spec_core::collab::frame`과 같은 배치다. 앱 channel 메시지도 이 형식으로 온다.

export type FrameKind =
  | "join"
  | "joined"
  | "update"
  | "ack"
  | "saved"
  | "leave"
  | "presence"
  | "access"
  | "gone"
  | "tree"
  | "error"
  | "ping"
  | "pong"
  | "ready"
  | "reset"
  | "rejected";

export type Frame = {
  kind: FrameKind;
  /** 문서와 무관한 프레임은 빈 문자열 */
  docId: string;
  /** JSON 칸을 푼 값. 칸이 비었으면 null */
  json: unknown;
  bin: Uint8Array;
  sv: Uint8Array;
};

const KINDS: FrameKind[] = [
  "join",
  "joined",
  "update",
  "ack",
  "saved",
  "leave",
  "presence",
  "access",
  "gone",
  "tree",
  "error",
  "ping",
  "pong",
  "ready",
  "reset",
  "rejected",
];

// Why: docId는 파일 이름·프레임에 들어가므로 Rust `is_valid_doc_id`와 같은 글자만 받는다.
const DOC_ID = /^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$/;

const encoder = new TextEncoder();
const decoder = new TextDecoder("utf-8", { fatal: true });

export function encodeFrame(frame: Frame): Uint8Array {
  if (frame.docId !== "" && !DOC_ID.test(frame.docId)) throw new Error("InvalidDocId");
  const id = encoder.encode(frame.docId);
  const json = frame.json === null || frame.json === undefined ? new Uint8Array() : encoder.encode(JSON.stringify(frame.json));
  const out = new Uint8Array(2 + id.length + 12 + json.length + frame.bin.length + frame.sv.length);
  const view = new DataView(out.buffer);
  out[0] = KINDS.indexOf(frame.kind) + 1;
  out[1] = id.length;
  out.set(id, 2);
  let at = 2 + id.length;
  for (const field of [json, frame.bin, frame.sv]) {
    view.setUint32(at, field.length, false);
    out.set(field, at + 4);
    at += 4 + field.length;
  }
  return out;
}

export function decodeFrame(bytes: ArrayBuffer | Uint8Array): Frame {
  const data = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
  if (data.length === 0) throw new Error("Empty");
  const kind = KINDS[data[0] - 1];
  if (!kind) throw new Error("UnknownKind");
  const view = new DataView(data.buffer, data.byteOffset, data.byteLength);
  if (data.length < 2) throw new Error("Truncated");
  const idLength = data[1];
  let at = 2;
  if (data.length < at + idLength) throw new Error("Truncated");
  let docId: string;
  try {
    docId = decoder.decode(data.subarray(at, at + idLength));
  } catch {
    throw new Error("InvalidDocId");
  }
  if (docId !== "" && !DOC_ID.test(docId)) throw new Error("InvalidDocId");
  at += idLength;
  const fields: Uint8Array[] = [];
  for (let i = 0; i < 3; i += 1) {
    if (data.length < at + 4) throw new Error("Truncated");
    const length = view.getUint32(at, false);
    at += 4;
    if (data.length < at + length) throw new Error("Truncated");
    fields.push(data.slice(at, at + length));
    at += length;
  }
  if (at !== data.length) throw new Error("TrailingBytes");
  const [jsonBytes, bin, sv] = fields;
  const json: unknown = jsonBytes.length === 0 ? null : JSON.parse(decoder.decode(jsonBytes));
  return { kind, docId, json, bin, sv };
}
