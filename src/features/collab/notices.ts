// Why: 편집기 안의 알림(권한·삭제)도 셸의 알림 영역 1곳에서 읽히게 한다. 알림 영역이 없으면 버린다.
type Listener = (text: string) => void;

const listeners = new Set<Listener>();

export function announce(text: string) {
  listeners.forEach((listener) => listener(text));
}

export function onAnnounce(listener: Listener): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}
