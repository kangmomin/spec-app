import { useQuery, useQueryClient } from "@tanstack/react-query";
import { listen } from "@tauri-apps/api/event";
import { useEffect, useEffectEvent } from "react";
import { canEdit, canRecord } from "@/features/server/canEdit";
import { useEditPermission, useServerLinkValue } from "@/features/server/useServerLink";
import { getSyncStatus, RECORDS_CHANGED_EVENT, SYNC_STATUS_EVENT, type SyncStatus } from "@/lib/ipc";
import { queryKeys } from "@/lib/queryKeys";

export const SYNC_OFF_REASON = "sync를 켜야 합니다";
export const SYNC_OFFLINE_REASON = "서버에 연결되면 할 수 있습니다";

/** Tauri 이벤트를 듣는다. 처리기는 마지막으로 그린 값을 쓴다 */
export function useTauriEvent<T>(event: string, onEvent: (payload: T) => void) {
  const handle = useEffectEvent(onEvent);

  useEffect(() => {
    let disposed = false;
    let stop: (() => void) | undefined;
    void listen<T>(event, (e) => {
      if (!disposed) handle(e.payload);
    }).then(
      (unlisten) => {
        if (disposed) unlisten();
        else stop = unlisten;
      },
      () => {},
    );
    return () => {
      disposed = true;
      stop?.();
    };
  }, [event]);
}

/** 연결된 프로젝트가 아니면 data가 null이다. 상태가 바뀌면 Rust가 `sync-status`로 새 값을 보낸다 */
export function useSyncStatus() {
  const queryClient = useQueryClient();
  useTauriEvent<SyncStatus>(SYNC_STATUS_EVENT, (status) => queryClient.setQueryData(queryKeys.sync, status));
  return useQuery({ queryKey: queryKeys.sync, queryFn: getSyncStatus });
}

/**
 * 연결된 프로젝트의 sync 상태. 연결되지 않았거나 상태를 읽지 못했으면 null이다.
 * Why: 상태를 읽지 못하면 지금과 같은 로컬 동작으로 둔다(연결된 프로젝트는 Rust가 로컬 쓰기를 거부한다).
 */
export function useLinkedSync(): SyncStatus | null {
  const sync = useSyncStatus();
  return sync.isSuccess ? sync.data : null;
}

/** 서버가 필요한 작업(트리 조작·기록)을 지금 할 수 없는 이유. 할 수 있으면 null */
export function syncBlockReason(status: SyncStatus | null): string | null {
  if (status === null) return null;
  if (!status.enabled || status.state === "off") return SYNC_OFF_REASON;
  // [Assumption] 로그인 안 함·연결 중·서버가 끈 상태도 연결되지 않은 것으로 보고 같은 문구를 쓴다.
  return status.state === "on" ? null : SYNC_OFFLINE_REASON;
}

/** 트리 조작 1개를 지금 할 수 없는 이유. 연결되지 않은 프로젝트는 항상 null(지금과 같음) */
export function useServerActionGate(): (path: string) => string | null {
  const status = useLinkedSync();
  const link = useServerLinkValue();
  const { reason } = useEditPermission("");
  return (path) => {
    if (status === null) return null;
    if (!canEdit(link, path)) return reason;
    return syncBlockReason(status);
  };
}

/** `변경 기록`을 지금 할 수 없는 이유 */
export function useRecordGate(): string | null {
  const status = useLinkedSync();
  const link = useServerLinkValue();
  const { reason } = useEditPermission("");
  if (status === null) return null;
  if (!canRecord(link)) return reason;
  return syncBlockReason(status);
}

/** 다른 사람의 입력·트리 변경으로 기록할 변경이 생기면 기록 버튼 상태를 다시 읽는다 */
export function useRecordsChanged() {
  const queryClient = useQueryClient();
  useTauriEvent(RECORDS_CHANGED_EVENT, () => {
    void queryClient.invalidateQueries({ queryKey: queryKeys.status });
  });
}
