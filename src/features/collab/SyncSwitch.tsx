import { useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { setSync, toAppError, type SyncState } from "@/lib/ipc";
import { queryKeys } from "@/lib/queryKeys";
import { cn } from "@/lib/utils";
import { useSyncStatus } from "./useSync";

const OFFLINE_TEXT = "서버에 연결할 수 없습니다. 내 PC에 저장합니다";

const STATE_TEXT: Partial<Record<SyncState, string>> = {
  connecting: "연결 중입니다",
  signedOut: "서버에 로그인하십시오",
};

// Why: 권한 없음은 문서 머리의 상태 영역이 이미 알린다. 여기서도 알리면 2번 읽힌다.
const REVOKED_TEXT = "이 프로젝트의 권한이 없습니다";

// Why: `disabled`는 서버가 실시간 편집을 끈 상태다. 화면은 offline과 같게 보인다.
function isOffline(state: SyncState | null): boolean {
  return state === "offline" || state === "disabled";
}

/** 사이드바의 sync 스위치와 연결 상태. 연결된 프로젝트가 아니면 그리지 않는다 */
export function SyncSwitch() {
  const queryClient = useQueryClient();
  const sync = useSyncStatus();
  const status = sync.isSuccess ? sync.data : null;
  const state = status?.state ?? null;
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [seenState, setSeenState] = useState(state);
  const [offlineAlert, setOfflineAlert] = useState(false);

  // Why: 연결되어 있다가 끊긴 순간에만 1번 경고한다. 처음부터 끊긴 상태는 바뀐 것이 아니다.
  if (state !== seenState) {
    setSeenState(state);
    if (seenState === "on" && isOffline(state)) setOfflineAlert(true);
    else if (!isOffline(state)) setOfflineAlert(false);
  }

  if (!status) return null;

  async function toggle() {
    if (busy || !status) return;
    setBusy(true);
    setError(null);
    try {
      await setSync(!status.enabled);
    } catch (e) {
      setError(toAppError(e).message);
    } finally {
      setBusy(false);
      void queryClient.invalidateQueries({ queryKey: queryKeys.sync });
    }
  }

  const on = status.enabled;
  const stateText = STATE_TEXT[status.state] ?? (isOffline(status.state) && !offlineAlert ? OFFLINE_TEXT : "");

  return (
    <div className="grid gap-1 border-b px-4 py-2 text-sm">
      <div className="flex items-center justify-between gap-2">
        <span className={on ? "font-medium" : "text-muted-foreground"}>{on ? "● sync 켜짐" : "○ sync 꺼짐"}</span>
        <button
          type="button"
          role="switch"
          aria-checked={on}
          aria-label="sync"
          // Why: disabled는 누른 스위치의 포커스를 없앤다. 바꾸는 중에는 누름만 무시한다.
          aria-disabled={busy || undefined}
          onClick={() => void toggle()}
          className={cn(
            "relative inline-flex h-5 w-9 shrink-0 items-center rounded-full border-2 border-transparent transition-colors outline-none focus-visible:ring-2 focus-visible:ring-ring aria-disabled:opacity-50",
            on ? "bg-primary" : "bg-input",
          )}
        >
          <span
            aria-hidden="true"
            className={cn(
              "block size-4 rounded-full bg-background shadow transition-transform",
              on ? "translate-x-4" : "translate-x-0",
            )}
          />
        </button>
      </div>
      {status.state === "revoked" && <p className="text-xs text-muted-foreground">{REVOKED_TEXT}</p>}
      <p role="status" className="text-xs text-muted-foreground">
        {stateText}
      </p>
      <div role="alert" className="text-xs text-destructive">
        {offlineAlert && <p>{OFFLINE_TEXT}</p>}
        {error && <p>{error}</p>}
      </div>
    </div>
  );
}
