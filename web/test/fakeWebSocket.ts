import { decodeFrame, encodeFrame, type Frame, type FrameKind } from "@/features/collab/frame";

type Handler<E> = ((event: E) => void) | null;

const EMPTY = new Uint8Array();

export function frameOf(kind: FrameKind, docId = "", json: unknown = null, bin: Uint8Array = EMPTY, sv: Uint8Array = EMPTY): Frame {
  return { kind, docId, json, bin, sv };
}

/** 브라우저 WebSocket 대신 쓰는 가짜. 테스트가 서버 쪽(열기·받기·닫기)을 직접 움직인다 */
export class FakeWebSocket {
  static readonly CONNECTING = 0;
  static readonly OPEN = 1;
  static readonly CLOSING = 2;
  static readonly CLOSED = 3;
  static instances: FakeWebSocket[] = [];

  readonly url: string;
  readyState = FakeWebSocket.CONNECTING;
  binaryType: BinaryType = "blob";
  sent: Uint8Array[] = [];
  /** 클라이언트가 close()를 부른 코드. 부르지 않았으면 null */
  closedWith: number | null = null;
  onopen: Handler<Event> = null;
  onmessage: Handler<MessageEvent> = null;
  onclose: Handler<CloseEvent> = null;
  onerror: Handler<Event> = null;

  constructor(url: string | URL) {
    this.url = String(url);
    FakeWebSocket.instances.push(this);
  }

  static reset() {
    FakeWebSocket.instances = [];
  }

  static latest(): FakeWebSocket {
    const socket = FakeWebSocket.instances.at(-1);
    if (!socket) throw new Error("FakeWebSocket: 연결이 없습니다");
    return socket;
  }

  send(data: ArrayBufferLike | ArrayBufferView | string | Blob) {
    if (this.readyState !== FakeWebSocket.OPEN) throw new Error("FakeWebSocket: 열리지 않은 연결입니다");
    if (typeof data === "string" || data instanceof Blob) throw new Error("FakeWebSocket: binary만 보냅니다");
    const bytes = ArrayBuffer.isView(data)
      ? new Uint8Array(data.buffer.slice(data.byteOffset, data.byteOffset + data.byteLength))
      : new Uint8Array(data.slice(0));
    this.sent.push(bytes);
  }

  close(code = 1000) {
    if (this.readyState === FakeWebSocket.CLOSED) return;
    this.closedWith = code;
    this.readyState = FakeWebSocket.CLOSED;
  }

  /** 서버가 연결을 받았다 */
  open() {
    this.readyState = FakeWebSocket.OPEN;
    this.onopen?.(new Event("open"));
  }

  /** 서버가 프레임 1개를 보냈다 */
  receive(frame: Frame | Uint8Array) {
    const bytes = frame instanceof Uint8Array ? frame : encodeFrame(frame);
    const data = bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength);
    this.onmessage?.(new MessageEvent("message", { data }));
  }

  /** 서버가 닫았다(열리지 않은 연결이면 연결 실패) */
  serverClose(code = 1006) {
    this.readyState = FakeWebSocket.CLOSED;
    this.onclose?.(new CloseEvent("close", { code }));
  }

  frames(): Frame[] {
    return this.sent.map((bytes) => decodeFrame(bytes));
  }

  kinds(): FrameKind[] {
    return this.frames().map((frame) => frame.kind);
  }

  takeFrames(): Frame[] {
    const frames = this.frames();
    this.sent = [];
    return frames;
  }
}
