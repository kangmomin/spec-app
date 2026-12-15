import { useCallback, useEffect, useRef, useState } from "react";
import { SYNC_NOTICE_EVENT, type SyncNotice } from "@/lib/ipc";
import { onAnnounce } from "./notices";
import { useTauriEvent } from "./useSync";

const NOTICE_MS = 8000;
const MAX_NOTICES = 3;

export function noticeText(notice: SyncNotice): string {
  switch (notice.kind) {
    case "merged":
      return "다른 사람의 변경이 합쳐졌습니다";
    case "backedUp":
      return `내 PC에서 고친 내용을 ${notice.dir ?? ".spec/sync/backup"}에 남겼습니다`;
    case "removed":
      // [Assumption] 볼 권한이 없어진 문서(hidden)도 회수와 같은 문구를 쓴다.
      return notice.reason === "deleted"
        ? `다른 사람이 문서 ${notice.count}개를 지웠습니다`
        : `권한이 없어져 문서 ${notice.count}개를 내 PC에서 지웠습니다`;
  }
}

type Item = { id: number; text: string };

/** 셸의 sync 알림 영역 */
export function SyncNotices() {
  const [items, setItems] = useState<Item[]>([]);
  const nextId = useRef(0);
  const timers = useRef(new Set<ReturnType<typeof setTimeout>>());

  const show = useCallback((text: string) => {
    const id = ++nextId.current;
    setItems((prev) => [...prev, { id, text }].slice(-MAX_NOTICES));
    const timer = setTimeout(() => {
      timers.current.delete(timer);
      setItems((prev) => prev.filter((item) => item.id !== id));
    }, NOTICE_MS);
    timers.current.add(timer);
  }, []);

  useTauriEvent<SyncNotice>(SYNC_NOTICE_EVENT, (notice) => show(noticeText(notice)));

  useEffect(() => {
    const stop = onAnnounce(show);
    const pending = timers.current;
    return () => {
      stop();
      pending.forEach(clearTimeout);
    };
  }, [show]);

  // Why: 화면 읽기 프로그램이 새 알림을 읽도록 항상 그린 상태 영역의 내용만 바꾼다.
  return (
    <div role="status" className="pointer-events-none fixed bottom-4 left-1/2 z-50 grid -translate-x-1/2 gap-2">
      {items.map((item) => (
        <p key={item.id} className="rounded-lg bg-foreground px-4 py-2 text-sm text-background shadow-md">
          {item.text}
        </p>
      ))}
    </div>
  );
}
