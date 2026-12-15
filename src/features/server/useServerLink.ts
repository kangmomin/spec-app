import { useQuery, useQueryClient } from "@tanstack/react-query";
import { listen } from "@tauri-apps/api/event";
import { useEffect, useRef } from "react";
import { ACCOUNT_CHANGED_EVENT, getServerLink, refreshServerLink, type ServerLink } from "@/lib/ipc";
import { queryKeys } from "@/lib/queryKeys";
import { canEdit } from "./canEdit";

/** Why: `.spec/server.json`만 읽는다(네트워크 없음). 서버 확인 결과는 refresh가 setQueryData로 넣는다 */
export function useServerLink() {
  return useQuery({ queryKey: queryKeys.serverLink, queryFn: getServerLink });
}

/** 링크 없음 → null / 읽는 중·읽지 못함 → undefined */
export function useServerLinkValue(): ServerLink | null | undefined {
  const link = useServerLink();
  return link.isSuccess ? link.data : undefined;
}

export function useCanEdit(path: string): boolean {
  return canEdit(useServerLinkValue(), path);
}

/** 읽기 전용이면 그 이유를 함께 돌려준다 */
export function useEditPermission(path: string): { writable: boolean; reason: string } {
  const link = useServerLink();
  const writable = canEdit(link.isSuccess ? link.data : undefined, path);
  let reason = "읽기 전용입니다. 이 문서를 바꿀 권한이 없습니다";
  if (link.isPending) reason = "읽기 전용입니다. 서버 권한을 확인하는 중입니다";
  else if (link.isError) reason = "읽기 전용입니다. 서버 연결 정보를 읽지 못했습니다";
  return { writable, reason };
}

type QueryClientLike = ReturnType<typeof useQueryClient>;

// Why: 파일 읽기(get_server_link)가 refresh보다 늦게 끝나면 서버 확인 결과를 덮는다. 진행 중인 읽기를 멈추고 넣는다.
async function applyRefresh(queryClient: QueryClientLike): Promise<void> {
  let next: ServerLink | null;
  try {
    next = await refreshServerLink();
  } catch {
    // Why: 링크 파일이 깨졌으면 get_server_link 오류로 이미 읽기 전용이다.
    return;
  }
  await queryClient.cancelQueries({ queryKey: queryKeys.serverLink });
  queryClient.setQueryData(queryKeys.serverLink, next);
}

/** 프로젝트를 열 때 서버 권한을 1번 확인한다. 셸은 프로젝트마다 새로 그려진다 */
export function useRefreshServerLinkOnOpen(projectPath: string) {
  const queryClient = useQueryClient();
  const done = useRef<string | null>(null);

  useEffect(() => {
    if (done.current === projectPath) return;
    done.current = projectPath;
    void applyRefresh(queryClient);
  }, [queryClient, projectPath]);
}

/** Why: 401로 토큰이 지워지거나 로그인·로그아웃하면 Rust가 보낸다. 시작 화면에서도 받도록 App 최상위에 둔다 */
export function useAccountChangedRefresh() {
  const queryClient = useQueryClient();

  useEffect(() => {
    let disposed = false;
    let stop: (() => void) | undefined;
    void listen(ACCOUNT_CHANGED_EVENT, () => {
      void queryClient.invalidateQueries({ queryKey: queryKeys.serverProjects });
      void queryClient.invalidateQueries({ queryKey: queryKeys.members });
      void (async () => {
        await queryClient.invalidateQueries({ queryKey: queryKeys.serverLink });
        if (queryClient.getQueryData(queryKeys.serverLink)) await applyRefresh(queryClient);
      })();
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
  }, [queryClient]);
}
