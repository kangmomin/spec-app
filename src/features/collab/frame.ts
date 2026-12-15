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

export function encodeFrame(frame: Frame): Uint8Array {
  void frame;
  return new Uint8Array();
}

export function decodeFrame(bytes: ArrayBuffer | Uint8Array): Frame {
  void bytes;
  return { kind: "ping", docId: "", json: null, bin: new Uint8Array(), sv: new Uint8Array() };
}
