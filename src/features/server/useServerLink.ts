import { useQuery, useQueryClient } from "@tanstack/react-query";
import { listen } from "@tauri-apps/api/event";
import { useEffect, useMemo, useRef } from "react";
import {
  ACCOUNT_CHANGED_EVENT,
  getServerLink,
  refreshServerLink,
  SERVER_LINK_CHANGED_EVENT,
  type ProjectInfo,
  type ServerLink,
} from "@/lib/ipc";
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

function projectPathOf(queryClient: QueryClientLike): string | undefined {
  return queryClient.getQueryData<ProjectInfo | null>(queryKeys.project)?.path;
}

// Why: 기다리는 동안 프로젝트가 바뀌면 늦게 온 결과가 새 프로젝트의 권한을 덮는다. 바뀌었으면 넣지 않는다.
// 파일 읽기(get_server_link)가 늦게 끝나도 서버 확인 결과를 덮으므로 진행 중인 읽기를 멈추고 넣는다.
async function applyServerLink(queryClient: QueryClientLike, call: () => Promise<ServerLink | null>): Promise<boolean> {
  const project = projectPathOf(queryClient);
  const next = await call();
  if (projectPathOf(queryClient) !== project) return false;
  await queryClient.cancelQueries({ queryKey: queryKeys.serverLink });
  if (projectPathOf(queryClient) !== project) return false;
  const before = queryClient.getQueryData<ServerLink | null>(queryKeys.serverLink);
  queryClient.setQueryData(queryKeys.serverLink, next);
  // Why: 올리기로 링크가 생기거나 없어지면 sync 대상 여부가 바뀐다(get_sync_status가 null ↔ 상태).
  if (((before ?? null) === null) !== (next === null)) void queryClient.invalidateQueries({ queryKey: queryKeys.sync });
  return true;
}

// Why: 확인이 실패해도 앞의 동작(멤버 변경 등)은 성공했다. 링크 파일이 깨졌으면 get_server_link 오류로 이미 읽기 전용이다.
async function refreshLink(queryClient: QueryClientLike): Promise<boolean> {
  try {
    return await applyServerLink(queryClient, refreshServerLink);
  } catch {
    return false;
  }
}

export type ApplyServerLink = {
  apply: (call: () => Promise<ServerLink | null>) => Promise<boolean>;
  refresh: () => Promise<boolean>;
};

// Why: 올리기 결과·권한 재확인·멤버 변경이 같은 프로젝트 확인 규칙을 쓰게 한 곳에 둔다.
export function useApplyServerLink(): ApplyServerLink {
  const queryClient = useQueryClient();
  return useMemo(
    () => ({
      apply: (call) => applyServerLink(queryClient, call),
      refresh: () => refreshLink(queryClient),
    }),
    [queryClient],
  );
}

/** 프로젝트를 열 때 서버 권한을 1번 확인한다. 셸은 프로젝트마다 새로 그려진다 */
export function useRefreshServerLinkOnOpen(projectPath: string) {
  const { refresh } = useApplyServerLink();
  const done = useRef<string | null>(null);

  useEffect(() => {
    if (done.current === projectPath) return;
    done.current = projectPath;
    void refresh();
  }, [refresh, projectPath]);
}

/** Why: 401로 토큰이 지워지거나 로그인·로그아웃하면 Rust가 보낸다. 시작 화면에서도 받도록 App 최상위에 둔다 */
export function useAccountChangedRefresh() {
  const queryClient = useQueryClient();

  useEffect(() => {
    let disposed = false;
    let stop: (() => void) | undefined;
    void listen(ACCOUNT_CHANGED_EVENT, () => {
      // Why: 401로 토큰이 지워지면 받기 대화 상자가 로그인 단계를 보여야 한다. 계정 상태도 다시 읽는다.
      void queryClient.invalidateQueries({ queryKey: queryKeys.account });
      void queryClient.invalidateQueries({ queryKey: queryKeys.serverProjects });
      void queryClient.invalidateQueries({ queryKey: queryKeys.members });
      void (async () => {
        await queryClient.invalidateQueries({ queryKey: queryKeys.serverLink });
        if (queryClient.getQueryData(queryKeys.serverLink)) await refreshLink(queryClient);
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

/** Why: 트리 조작·권한 변경·회수 뒤 Rust가 링크 파일을 바꾸고 보낸다. 셸에서 1번 듣는다 */
export function useServerLinkChanged() {
  const queryClient = useQueryClient();

  useEffect(() => {
    let disposed = false;
    let stop: (() => void) | undefined;
    void listen(SERVER_LINK_CHANGED_EVENT, () => {
      void queryClient.invalidateQueries({ queryKey: queryKeys.serverLink });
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
