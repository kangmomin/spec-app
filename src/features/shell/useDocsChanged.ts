import { useQueryClient } from "@tanstack/react-query";
import { listen } from "@tauri-apps/api/event";
import { useEffect, useEffectEvent } from "react";
import { covers, invalidateTreeAndStatus } from "@/features/tree/useTree";
import { queryKeys } from "@/lib/queryKeys";

export const DOCS_CHANGED_EVENT = "docs-changed";

/** Why: Rust는 이름 변경·이동이면 [이전 경로, 새 경로]를, 무엇이 바뀌었는지 모르면 빈 배열을 보낸다 */
type DocsChangedPayload = { paths: string[] };
type OpenDocListener = (paths: string[]) => void;

const openDocListeners = new Set<OpenDocListener>();

/** Why: AI 도구(MCP)가 바꾼 문서를 앱 화면이 바로 다시 읽게 한다. Tauri 이벤트는 셸에서 1번만 듣는다 */
export function useDocsChanged() {
  const queryClient = useQueryClient();

  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | undefined;

    void listen<DocsChangedPayload>(DOCS_CHANGED_EVENT, (event) => {
      if (disposed) return;
      void invalidateTreeAndStatus(queryClient);
      // Why: 화면에 보이는 문서의 캐시를 무효화하면 다시 읽기 실패나 속성 오류로 편집기가 내려가 입력이 사라진다. 그 문서는 화면이 직접 다시 읽는다.
      void queryClient.invalidateQueries({
        queryKey: queryKeys.docs,
        predicate: (query) => query.getObserversCount() === 0,
      });
      openDocListeners.forEach((listener) => listener(event.payload.paths));
    }).then((stop) => {
      if (disposed) stop();
      else unlisten = stop;
    });

    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [queryClient]);
}

/** Why: 빈 배열은 무엇이 바뀌었는지 모른다는 뜻이므로 열린 문서도 바뀐 것으로 본다 */
export function useOpenDocChanged(path: string, onChange: () => void) {
  const handle = useEffectEvent(onChange);

  useEffect(() => {
    const listener: OpenDocListener = (paths) => {
      if (paths.length === 0 || paths.some((changed) => covers(changed, path))) handle();
    };
    openDocListeners.add(listener);
    return () => {
      openDocListeners.delete(listener);
    };
  }, [path]);
}
