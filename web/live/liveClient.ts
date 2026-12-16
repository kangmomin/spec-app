import * as Y from "yjs";
import { decodeFrame, type Frame } from "@/features/collab/frame";
import {
  addsToServer,
  decodeSv,
  editableOf,
  EMPTY_SV,
  errorOf,
  goneOf,
  hasUnsentChanges,
  joinedInfo,
  joinFrame,
  leaveFrame,
  MAX_FRAME_BYTES,
  pingFrame,
  RateWindow,
  REMOTE,
  seqOf,
  stateOf,
  updateFrame,
  usersOf,
  type GoneReason,
  type PresenceUser,
  type StateVector,
} from "./protocol";

const RECONNECT_MIN = 2000;
const RECONNECT_MAX = 30_000;
const PING_EVERY = 30_000;
// Why: 서버는 30초마다 ping을 보내고 ping마다 pong을 준다. 그 2배 동안 받은 것이 없으면 끊긴 연결이다.
const DEAD_AFTER = 60_000;
// Why: 잠깐의 끊김은 알리지 않는다. 다시 연결하는 동안 경고가 깜빡이지 않게 한다.
const OFFLINE_AFTER = 3000;
const BATCH_MS = 50;
// Why: 서버 한도(join 5, 메시지 50)보다 낮게 둔다.
const JOINS_PER_SEC = 4;
const MESSAGES_PER_SEC = 40;
// Why: 브라우저 WebSocket은 연결 전 HTTP 상태(401·404·503)를 알려 주지 않는다. 이만큼 실패하면 트리 요청으로 확인한다.
const FAILS_BEFORE_CHECK = 3;
// Why: 서버 상한이 기본값과 달라 큰 update에 연결이 끊기는 경우. 끝없이 다시 연결해 같은 것을 보내지 않게 한다.
const CLOSES_BEFORE_TOO_LARGE = 2;
// Why: 서버는 상한을 넘는 프레임을 받으면 닫기 프레임 없이 연결을 버린다(브라우저에는 1006). 1009는 "메시지가 너무 큼"이다.
const TOO_LARGE_CLOSES = new Set([1006, 1009]);
// Why: 상한 근처의 큰 프레임을 보낸 직후에 닫힌 것만 크기 탓으로 본다. 단순 끊김을 세지 않는다.
const TOO_LARGE_WITHIN = 5000;
const CLOSE_UNAUTHENTICATED = 4401;
const CLOSE_NO_ACCESS = 4404;
const CLOSE_RATE_LIMITED = 4429;

export type LiveConnection = "connecting" | "open" | "signedOut" | "noAccess";

export type LiveSnapshot = {
  connection: LiveConnection;
  /** 연결되지 않은 상태가 3초 넘게 이어진다 */
  offline: boolean;
  /** 프로젝트는 볼 수 있는데 실시간 연결을 계속 열 수 없다 */
  unavailable: boolean;
  docId: string | null;
  /** 이 문서의 joined를 적용한 Y 문서. 그 전에는 null */
  doc: Y.Doc | null;
  source: "open" | "reset" | null;
  path: string | null;
  title: string | null;
  editable: boolean;
  /** 서버 상태로 다시 만드는 중이다(그동안 편집을 막는다) */
  resetting: boolean;
  tooLarge: boolean;
  gone: GoneReason | null;
  joinRetrying: boolean;
  presence: PresenceUser[];
  /** 서버에 저장되었다고 확인하지 못한 내 편집이 있다 */
  unsaved: boolean;
  /** 다시 만들 때 버린 내 편집(본문 Markdown). 사용자가 복사할 수 있게 남긴다 */
  lost: string | null;
};

export type LiveClientOptions = {
  projectId: string;
  url?: string;
  createSocket?: (url: string) => WebSocket;
  /** `GET /api/projects/{id}/tree`의 HTTP 상태. 네트워크 오류는 0 */
  checkTree: () => Promise<number>;
  onTree?: () => void;
  /** 버리기 전에 내 편집을 글로 남긴다 */
  describeLost: (doc: Y.Doc) => string;
  maxFrameBytes?: number;
};

type Outgoing = { bytes: Uint8Array; join: boolean };
type JoinState = "none" | "pending" | "joined";

function liveUrl(projectId: string): string {
  const scheme = window.location.protocol === "https:" ? "wss" : "ws";
  return `${scheme}://${window.location.host}/api/projects/${encodeURIComponent(projectId)}/live`;
}

export const INITIAL_SNAPSHOT: LiveSnapshot = {
  connection: "connecting",
  offline: false,
  unavailable: false,
  docId: null,
  doc: null,
  source: null,
  path: null,
  title: null,
  editable: false,
  resetting: false,
  tooLarge: false,
  gone: null,
  joinRetrying: false,
  presence: [],
  unsaved: false,
  lost: null,
};

/**
 * 프로젝트 1개의 실시간 연결과 열린 문서 1개. 앱 Rust 클라이언트(sync/session.rs)와 같은 규칙을 따른다.
 * 끊긴 동안의 편집은 탭 메모리의 Y 문서에만 있고, 다시 join할 때 서버가 모르는 차이만 보낸다.
 */
export class LiveClient {
  private readonly options: LiveClientOptions;
  private readonly url: string;
  private readonly maxFrameBytes: number;
  private readonly listeners = new Set<() => void>();
  private snapshot: LiveSnapshot = INITIAL_SNAPSHOT;
  private disposed = false;

  // 연결
  private socket: WebSocket | null = null;
  private opened = false;
  private received = false;
  private stopped = false;
  private connection: LiveConnection = "connecting";
  private offline = false;
  private unavailable = false;
  private backoff = RECONNECT_MIN;
  private failStreak = 0;
  private updateCloseStreak = 0;
  /** 아직 ack가 오지 않은 큰 update 프레임과 보낸 시각 */
  private bigSend: { seq: number; at: number } | null = null;
  /** 문서별로 보냈지만 답(joined·gone·seq 없는 error)을 받지 못한 join 수 */
  private readonly joinsInFlight = new Map<string, number>();
  private reconnectTimer: ReturnType<typeof setTimeout> | null = null;
  private offlineTimer: ReturnType<typeof setTimeout> | null = null;
  private deadTimer: ReturnType<typeof setTimeout> | null = null;
  private pingTimer: ReturnType<typeof setInterval> | null = null;
  private pumpTimer: ReturnType<typeof setTimeout> | null = null;
  private queue: Outgoing[] = [];
  private readonly messages = new RateWindow(MESSAGES_PER_SEC);
  private readonly joins = new RateWindow(JOINS_PER_SEC);

  // 열린 문서
  private requested: string | null = null;
  private doc: Y.Doc | null = null;
  private detach: (() => void) | null = null;
  private source: "open" | "reset" | null = null;
  private gen: string | null = null;
  private joinState: JoinState = "none";
  private resetting = false;
  private serverEditable = false;
  private tooLarge = false;
  private gone: GoneReason | null = null;
  private path: string | null = null;
  private title: string | null = null;
  private presence: PresenceUser[] = [];
  private lost: string | null = null;
  private joinRetrying = false;
  private joinBackoff = RECONNECT_MIN;
  private joinRetryTimer: ReturnType<typeof setTimeout> | null = null;
  private mine = new Set<number>();
  private savedSv: StateVector = new Map();
  private unconfirmed = false;
  private pending: Uint8Array[] = [];
  private batchTimer: ReturnType<typeof setTimeout> | null = null;
  private batchReady = false;
  /** Why: 탭 안에서 계속 늘린다. 다시 연결해도 앞 연결의 seq와 겹치지 않는다 */
  private seq = 0;
  private sent = new Set<number>();
  private lastSent: number | null = null;
  private ackedLatest = true;

  constructor(options: LiveClientOptions) {
    this.options = options;
    this.url = options.url ?? liveUrl(options.projectId);
    this.maxFrameBytes = options.maxFrameBytes ?? MAX_FRAME_BYTES;
  }

  subscribe(listener: () => void): () => void {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }

  getSnapshot(): LiveSnapshot {
    return this.snapshot;
  }

  start() {
    if (this.disposed || this.socket || this.reconnectTimer) return;
    this.connect();
  }

  /** 열 문서를 바꾼다. 한 번에 1개만 연다 */
  open(docId: string | null) {
    if (this.disposed || docId === this.requested) return;
    if (this.requested !== null && this.joinState !== "none" && this.isOpen()) this.enqueue(leaveFrame(this.requested), false);
    this.clearDoc();
    this.requested = docId;
    if (docId !== null && this.isOpen()) this.sendJoin();
    this.emit();
  }

  /** 사용자가 복사했거나 닫은 보내지 못한 변경 안내를 지운다 */
  dismissLost() {
    this.lost = null;
    this.emit();
  }

  dispose() {
    if (this.disposed) return;
    this.disposed = true;
    this.clearDoc();
    this.clearConnectionTimers();
    this.clearTimer("reconnectTimer");
    this.clearTimer("offlineTimer");
    const socket = this.socket;
    this.socket = null;
    if (socket) {
      this.unbind(socket);
      try {
        socket.close(1000);
      } catch {
        // Why: 이미 닫힌 연결이다.
      }
    }
    this.listeners.clear();
  }

  // ---- 연결 ----

  private isOpen(): boolean {
    return this.socket !== null && this.opened;
  }

  private connect() {
    if (this.disposed || this.stopped) return;
    let socket: WebSocket;
    try {
      socket = (this.options.createSocket ?? ((url: string) => new WebSocket(url)))(this.url);
    } catch {
      this.onClose(null, 1006);
      return;
    }
    socket.binaryType = "arraybuffer";
    this.socket = socket;
    this.opened = false;
    this.received = false;
    socket.onopen = () => this.onOpen(socket);
    socket.onmessage = (event) => this.onMessage(socket, event);
    socket.onclose = (event) => this.onClose(socket, event.code);
    socket.onerror = () => {};
    this.armOffline();
  }

  private unbind(socket: WebSocket) {
    socket.onopen = null;
    socket.onmessage = null;
    socket.onclose = null;
    socket.onerror = null;
  }

  private onOpen(socket: WebSocket) {
    if (socket !== this.socket || this.disposed) return;
    this.opened = true;
    this.failStreak = 0;
    this.connection = "open";
    this.offline = false;
    this.unavailable = false;
    this.clearTimer("offlineTimer");
    this.armDead();
    this.pingTimer = setInterval(() => this.enqueue(pingFrame(), false), PING_EVERY);
    if (this.requested !== null && this.gone === null) this.sendJoin();
    this.emit();
  }

  private onMessage(socket: WebSocket, event: MessageEvent) {
    if (socket !== this.socket || this.disposed) return;
    this.received = true;
    this.armDead();
    if (!(event.data instanceof ArrayBuffer)) return;
    let frame: Frame;
    try {
      frame = decodeFrame(event.data);
    } catch {
      return;
    }
    this.onFrame(frame);
    this.emit();
  }

  /** 끊긴 것으로 보고 연결을 버린다(닫기 응답을 기다리지 않는다) */
  private abandon(socket: WebSocket) {
    if (socket !== this.socket) return;
    this.unbind(socket);
    try {
      socket.close(4000);
    } catch {
      // Why: 이미 닫힌 연결이다.
    }
    this.onClose(socket, 1006, true);
  }

  /** abandoned = 받은 것이 없어 이 탭이 버린 연결이다(서버가 닫은 것이 아니다) */
  private onClose(socket: WebSocket | null, code: number, abandoned = false) {
    if (this.disposed || socket !== this.socket) return;
    if (socket) this.unbind(socket);
    const wasOpened = this.opened;
    const healthy = this.opened && this.received;
    const big = this.bigSend;
    const sizeSuspect =
      !abandoned &&
      TOO_LARGE_CLOSES.has(code) &&
      big !== null &&
      this.sent.has(big.seq) &&
      Date.now() - big.at <= TOO_LARGE_WITHIN;
    this.socket = null;
    this.opened = false;
    this.clearConnectionTimers();
    this.queue = [];
    this.onDisconnect();
    this.connection = "connecting";

    if (sizeSuspect) {
      this.updateCloseStreak += 1;
      if (this.updateCloseStreak >= CLOSES_BEFORE_TOO_LARGE) {
        this.updateCloseStreak = 0;
        this.rebuild(true);
      }
    } else {
      this.updateCloseStreak = 0;
    }

    if (code === CLOSE_UNAUTHENTICATED) return this.stop("signedOut");
    if (code === CLOSE_NO_ACCESS) return this.stop("noAccess");

    if (wasOpened) this.failStreak = 0;
    else this.failStreak += 1;
    if (healthy && code !== CLOSE_RATE_LIMITED) this.backoff = RECONNECT_MIN;
    if (this.unavailable) this.backoff = RECONNECT_MAX;
    this.armOffline();
    this.scheduleReconnect(this.backoff);
    this.backoff = Math.min(this.backoff * 2, RECONNECT_MAX);
    if (!wasOpened && this.failStreak % FAILS_BEFORE_CHECK === 0) void this.checkAccess();
    this.emit();
  }

  private async checkAccess() {
    let status: number;
    try {
      status = await this.options.checkTree();
    } catch {
      status = 0;
    }
    if (this.disposed || this.stopped || this.isOpen()) return;
    if (status === 401) this.stop("signedOut");
    else if (status === 404) this.stop("noAccess");
    else if (status === 200) {
      this.unavailable = true;
      this.backoff = RECONNECT_MAX;
      if (this.reconnectTimer) this.scheduleReconnect(RECONNECT_MAX);
      this.emit();
    }
  }

  private stop(connection: "signedOut" | "noAccess") {
    this.stopped = true;
    this.connection = connection;
    this.clearTimer("reconnectTimer");
    this.clearTimer("offlineTimer");
    this.offline = false;
    const socket = this.socket;
    this.socket = null;
    if (socket) {
      this.unbind(socket);
      try {
        socket.close(1000);
      } catch {
        // Why: 이미 닫힌 연결이다.
      }
    }
    this.emit();
  }

  private scheduleReconnect(delay: number) {
    this.clearTimer("reconnectTimer");
    this.reconnectTimer = setTimeout(() => {
      this.reconnectTimer = null;
      this.connect();
    }, delay);
  }

  private armOffline() {
    if (this.offline || this.offlineTimer) return;
    this.offlineTimer = setTimeout(() => {
      this.offlineTimer = null;
      this.offline = true;
      this.emit();
    }, OFFLINE_AFTER);
  }

  private armDead() {
    this.clearTimer("deadTimer");
    const socket = this.socket;
    this.deadTimer = setTimeout(() => {
      this.deadTimer = null;
      if (socket) this.abandon(socket);
    }, DEAD_AFTER);
  }

  private clearTimer(name: "reconnectTimer" | "offlineTimer" | "deadTimer" | "pumpTimer" | "batchTimer" | "joinRetryTimer") {
    const timer = this[name];
    if (timer !== null) clearTimeout(timer);
    this[name] = null;
  }

  private clearConnectionTimers() {
    this.clearTimer("deadTimer");
    this.clearTimer("pumpTimer");
    if (this.pingTimer !== null) clearInterval(this.pingTimer);
    this.pingTimer = null;
  }

  // ---- 보내기 ----

  private enqueue(bytes: Uint8Array, join: boolean) {
    if (!this.isOpen()) return;
    this.queue.push({ bytes, join });
    this.pump();
  }

  /** 속도 한도 안에서 대기열을 보낸다. update는 보낼 차례가 왔을 때 모아 둔 것을 합친다 */
  private pump() {
    if (!this.isOpen() || this.pumpTimer || this.disposed) return;
    for (;;) {
      const now = Date.now();
      const head = this.queue[0];
      const updatesReady = this.batchReady && this.pending.length > 0;
      if (!head && !updatesReady) return;
      let wait = this.messages.wait(now);
      if (head?.join) wait = Math.max(wait, this.joins.wait(now));
      if (wait > 0) {
        this.pumpTimer = setTimeout(() => {
          this.pumpTimer = null;
          this.pump();
        }, wait);
        return;
      }
      let bytes: Uint8Array | null;
      if (head) {
        this.queue.shift();
        bytes = head.bytes;
        if (head.join) this.joins.hit(now);
      } else {
        bytes = this.takeUpdates();
      }
      if (!bytes || !this.socket) continue;
      this.messages.hit(now);
      try {
        this.socket.send(bytes as Uint8Array<ArrayBuffer>);
      } catch {
        return;
      }
    }
  }

  private canSend(): boolean {
    return this.joinState === "joined" && !this.resetting && this.serverEditable && !this.tooLarge && this.gone === null;
  }

  private takeUpdates(): Uint8Array | null {
    const batch = this.pending.splice(0);
    this.batchReady = false;
    if (batch.length === 0 || !this.canSend() || this.requested === null) return null;
    const update = batch.length === 1 ? batch[0] : Y.mergeUpdates(batch);
    this.seq += 1;
    const bytes = updateFrame(this.requested, this.seq, update);
    if (bytes.length > this.maxFrameBytes) {
      // Why: 서버가 받지 않을 크기다. 보내지 않고 서버 상태로 다시 만든다.
      this.rebuild(true);
      return null;
    }
    this.sent.add(this.seq);
    this.lastSent = this.seq;
    this.ackedLatest = false;
    if (bytes.length * 2 >= this.maxFrameBytes) this.bigSend = { seq: this.seq, at: Date.now() };
    return bytes;
  }

  private queueUpdate(update: Uint8Array, now: boolean) {
    this.pending.push(update);
    if (now) {
      this.clearTimer("batchTimer");
      this.batchReady = true;
      this.pump();
      return;
    }
    if (this.batchTimer) return;
    this.batchTimer = setTimeout(() => {
      this.batchTimer = null;
      this.batchReady = true;
      this.pump();
    }, BATCH_MS);
  }

  private sendJoin() {
    if (this.requested === null) return;
    const sv = this.doc && !this.resetting ? Y.encodeStateVector(this.doc) : EMPTY_SV;
    this.joinState = "pending";
    if (this.isOpen()) this.joinsInFlight.set(this.requested, (this.joinsInFlight.get(this.requested) ?? 0) + 1);
    this.enqueue(joinFrame(this.requested, sv), true);
  }

  /**
   * join에 대한 답 1개를 센다. 반환: 이 문서에 보낸 마지막 join의 답인지.
   * Why: A → B → A로 빨리 바꾸면 첫 A join의 답이 먼저 온다. 서버는 그 뒤 leave를 처리하므로 그 답을 받으면 안 된다.
   */
  private answerJoin(docId: string): boolean {
    const left = Math.max((this.joinsInFlight.get(docId) ?? 0) - 1, 0);
    if (left === 0) this.joinsInFlight.delete(docId);
    else this.joinsInFlight.set(docId, left);
    return left === 0;
  }

  /** 문서를 열지 못했다. 백오프 뒤 다시 join한다 */
  private retryJoin() {
    this.joinState = "none";
    this.joinRetrying = true;
    const delay = this.joinBackoff;
    this.joinBackoff = Math.min(this.joinBackoff * 2, RECONNECT_MAX);
    this.clearTimer("joinRetryTimer");
    this.joinRetryTimer = setTimeout(() => {
      this.joinRetryTimer = null;
      if (this.isOpen() && this.gone === null) this.sendJoin();
    }, delay);
  }

  // ---- 문서 ----

  private unsavedNow(): boolean {
    if (!this.doc || this.resetting) return false;
    return hasUnsentChanges({ local: stateOf(this.doc), saved: this.savedSv, mine: this.mine, unconfirmed: this.unconfirmed });
  }

  private clearOutbox() {
    this.pending = [];
    this.batchReady = false;
    this.clearTimer("batchTimer");
    this.sent.clear();
    this.lastSent = null;
    this.ackedLatest = true;
    this.bigSend = null;
  }

  private onDisconnect() {
    this.joinState = "none";
    this.joinsInFlight.clear();
    this.clearOutbox();
    this.clearTimer("joinRetryTimer");
    this.presence = [];
  }

  private clearDoc() {
    this.detach?.();
    this.detach = null;
    this.doc = null;
    this.source = null;
    this.gen = null;
    this.joinState = "none";
    this.resetting = false;
    this.serverEditable = false;
    this.tooLarge = false;
    this.gone = null;
    this.path = null;
    this.title = null;
    this.presence = [];
    this.lost = null;
    this.joinRetrying = false;
    this.joinBackoff = RECONNECT_MIN;
    this.clearTimer("joinRetryTimer");
    this.mine = new Set();
    this.savedSv = new Map();
    this.unconfirmed = false;
    this.clearOutbox();
  }

  private attach(doc: Y.Doc) {
    this.detach?.();
    const onUpdate = (update: Uint8Array, origin: unknown) => {
      if (origin === REMOTE || this.disposed || doc !== this.doc) return;
      this.mine.add(doc.clientID);
      this.unconfirmed = true;
      if (this.canSend()) this.queueUpdate(update, false);
      this.emit();
    };
    doc.on("update", onUpdate);
    this.detach = () => doc.off("update", onUpdate);
  }

  /** 보내지 않은 변경을 남기고 빈 sv로 다시 join해 서버 상태로 새로 만든다 */
  private rebuild(tooLarge: boolean) {
    if (tooLarge) this.tooLarge = true;
    if (!this.doc || this.resetting) {
      this.emit();
      return;
    }
    if (this.unsavedNow()) this.lost = this.options.describeLost(this.doc);
    this.resetting = true;
    this.clearOutbox();
    if (this.isOpen() && this.requested !== null && this.gone === null) this.sendJoin();
    else this.joinState = "none";
    this.emit();
  }

  private onFrame(frame: Frame) {
    if (frame.kind === "tree") {
      this.options.onTree?.();
      return;
    }
    if (frame.kind === "ping" || frame.kind === "pong") return;
    if (frame.docId === "") return;
    const joinAnswer = frame.kind === "joined" || frame.kind === "gone" || (frame.kind === "error" && errorOf(frame.json)?.seq === null);
    // Why: 지금 연 문서가 아니어도 센다. 나중에 그 문서를 다시 열 때 수가 맞아야 한다.
    const latest = joinAnswer ? this.answerJoin(frame.docId) : true;
    if (frame.docId !== this.requested || !latest) return;
    switch (frame.kind) {
      case "joined":
        this.onJoined(frame);
        break;
      case "update":
        if (this.doc && !this.resetting && this.joinState === "joined") {
          try {
            Y.applyUpdate(this.doc, frame.bin, REMOTE);
          } catch {
            // Why: 읽을 수 없는 update는 버린다. 다음 join의 차이로 맞춘다.
          }
        }
        break;
      case "ack": {
        const seq = seqOf(frame.json);
        if (seq === null) break;
        this.sent.delete(seq);
        if (seq === this.lastSent) this.ackedLatest = true;
        if (seq === this.bigSend?.seq) this.bigSend = null;
        this.updateCloseStreak = 0;
        break;
      }
      case "saved":
        if (!this.doc || this.resetting) break;
        this.savedSv = decodeSv(frame.sv);
        if (this.ackedLatest && this.pending.length === 0) this.unconfirmed = false;
        break;
      case "error":
        this.onError(frame);
        break;
      case "access": {
        this.serverEditable = editableOf(frame.json);
        // Why: 편집 권한을 잃으면 보내지 않은 변경은 서버가 받지 않는다. 남기고 서버 상태로 다시 만든다.
        if (!this.serverEditable && this.unsavedNow()) this.rebuild(false);
        break;
      }
      case "gone":
        this.gone = goneOf(frame.json);
        // Why: 서버가 더는 받지 않는다. 보내지 않은 내 편집을 사용자가 복사할 수 있게 남긴다.
        if (this.gone !== "unsupported" && this.doc && this.unsavedNow()) this.lost = this.options.describeLost(this.doc);
        this.joinState = "none";
        this.clearOutbox();
        this.presence = [];
        break;
      case "presence":
        this.presence = usersOf(frame.json);
        break;
      default:
        break;
    }
  }

  private onJoined(frame: Frame) {
    const info = joinedInfo(frame.json);
    if (!info || this.joinState !== "pending") return;
    this.joinState = "joined";
    this.joinRetrying = false;
    this.joinBackoff = RECONNECT_MIN;
    this.path = info.path;
    this.title = info.title;
    this.serverEditable = info.editable;

    if (this.doc && !this.resetting && info.gen !== this.gen) {
      // Why: 계보(gen)가 다르면 이 탭의 update를 서버 상태에 합칠 수 없다.
      this.rebuild(false);
      return;
    }
    if (!this.doc || this.resetting) {
      const doc = new Y.Doc();
      try {
        Y.applyUpdate(doc, frame.bin, REMOTE);
      } catch {
        this.retryJoin();
        return;
      }
      this.source = this.doc ? "reset" : "open";
      this.doc = doc;
      this.attach(doc);
      this.gen = info.gen;
      this.resetting = false;
      this.mine = new Set();
      this.savedSv = new Map();
      this.unconfirmed = false;
      this.clearOutbox();
      return;
    }
    try {
      Y.applyUpdate(this.doc, frame.bin, REMOTE);
    } catch {
      this.retryJoin();
      return;
    }
    if (!info.editable && this.unsavedNow()) {
      this.rebuild(false);
      return;
    }
    if (!this.canSend()) return;
    const serverSv = frame.sv.length > 0 ? frame.sv : EMPTY_SV;
    const diff = Y.encodeStateAsUpdate(this.doc, serverSv);
    if (addsToServer(stateOf(this.doc), decodeSv(frame.sv), diff, frame.bin)) this.queueUpdate(diff, true);
  }

  private onError(frame: Frame) {
    const error = errorOf(frame.json);
    if (!error) return;
    if (error.seq !== null) {
      if (!this.sent.delete(error.seq)) return;
      if (error.code === "FORBIDDEN" || error.code === "TOO_LARGE") this.rebuild(error.code === "TOO_LARGE");
      // Why: 그 밖의 거부는 변경이 Y 문서에 남아 있다. 다음 join의 차이로 다시 보낸다.
      return;
    }
    if (this.joinState !== "pending") return;
    // Why: 서버가 바쁘거나 한도에 걸려 문서를 열지 못했다.
    this.retryJoin();
  }

  // ---- 알리기 ----

  private emit() {
    if (this.disposed) return;
    const blocked = this.connection === "signedOut" || this.connection === "noAccess" || this.unavailable;
    const next: LiveSnapshot = {
      connection: this.connection,
      offline: this.offline,
      unavailable: this.unavailable,
      docId: this.requested,
      doc: this.doc,
      source: this.source,
      path: this.path,
      title: this.title,
      editable: this.doc !== null && this.serverEditable && !this.tooLarge && !this.resetting && this.gone === null && !blocked,
      resetting: this.resetting,
      tooLarge: this.tooLarge,
      gone: this.gone,
      joinRetrying: this.joinRetrying,
      presence: this.presence,
      unsaved: this.unsavedNow(),
      lost: this.lost,
    };
    if (sameSnapshot(this.snapshot, next)) return;
    this.snapshot = next;
    for (const listener of [...this.listeners]) listener();
  }
}

function sameSnapshot(a: LiveSnapshot, b: LiveSnapshot): boolean {
  return (Object.keys(a) as (keyof LiveSnapshot)[]).every((key) => Object.is(a[key], b[key]));
}
