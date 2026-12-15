import { useQuery, useQueryClient } from "@tanstack/react-query";
import { listen } from "@tauri-apps/api/event";
import { useEffect, useEffectEvent } from "react";
import { canEdit, canRecord } from "@/features/server/canEdit";
import { useEditPermission, useServerLinkValue } from "@/features/server/useServerLink";
import { getSyncStatus, RECORDS_CHANGED_EVENT, SYNC_STATUS_EVENT, type ServerLink, type SyncStatus } from "@/lib/ipc";
import { queryKeys } from "@/lib/queryKeys";

export const SYNC_OFF_REASON = "sync를 켜야 합니다";
export const SYNC_OFFLINE_REASON = "서버에 연결되면 할 수 있습니다";
export const SYNC_SIGNED_OUT_REASON = "서버에 로그인하십시오";
export const SYNC_LOADING_REASON = "sync 상태를 읽는 중입니다";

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
 * 상태를 읽는 중·읽지 못함을 구분해야 하는 곳(편집기·트리 메뉴·기록)은 `useSyncStatus`·`useServerActionGate`를 쓴다.
 */
export function useLinkedSync(): SyncStatus | null {
  const sync = useSyncStatus();
  return sync.isSuccess ? sync.data : null;
}

/** 서버가 필요한 작업(트리 조작·기록)을 지금 할 수 없는 이유. 할 수 있으면 null */
export function syncBlockReason(status: SyncStatus | null): string | null {
  if (status === null) return null;
  if (!status.enabled || status.state === "off") return SYNC_OFF_REASON;
  if (status.state === "signedOut") return SYNC_SIGNED_OUT_REASON;
  // [Assumption] 연결 중·서버가 끈 상태·회수도 연결되지 않은 것으로 보고 같은 문구를 쓴다.
  return status.state === "on" ? null : SYNC_OFFLINE_REASON;
}

type SyncQuery = ReturnType<typeof useSyncStatus>;

/** 연결된 프로젝트인데 sync 상태를 아직 읽는 중이면 그 이유. 연결되지 않았거나 링크를 모르면 null */
function syncUnknownReason(sync: SyncQuery, link: ServerLink | null | undefined): string | null {
  // Why: 링크가 있는 프로젝트만 막는다. 읽지 못한 경우는 지금과 같게 둔다(권한 규칙만 적용).
  return link && sync.isPending ? SYNC_LOADING_REASON : null;
}

/** 트리 조작 1개를 지금 할 수 없는 이유. 연결되지 않은 프로젝트는 항상 null(지금과 같음) */
export function useServerActionGate(): (path: string) => string | null {
  const sync = useSyncStatus();
  const link = useServerLinkValue();
  const { reason } = useEditPermission("");
  return (path) => {
    const unknown = syncUnknownReason(sync, link);
    if (unknown !== null) return unknown;
    const status = sync.isSuccess ? sync.data : null;
    if (status === null) return null;
    if (!canEdit(link, path)) return reason;
    return syncBlockReason(status);
  };
}

/** `변경 기록`을 지금 할 수 없는 이유 */
export function useRecordGate(): string | null {
  const sync = useSyncStatus();
  const link = useServerLinkValue();
  const { reason } = useEditPermission("");
  const unknown = syncUnknownReason(sync, link);
  if (unknown !== null) return unknown;
  const status = sync.isSuccess ? sync.data : null;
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
