import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useCallback } from "react";
import { useFlushBeforeAction } from "@/features/shell/SaveFailedDialog";
import { getProject, toAppError, type AppError, type ProjectInfo } from "@/lib/ipc";
import { queryKeys } from "@/lib/queryKeys";

export function useProject() {
  return useQuery({ queryKey: queryKeys.project, queryFn: getProject });
}

export type SwitchResult = { status: "done" } | { status: "cancelled" } | { status: "failed"; error: AppError };

export function useSwitchProject() {
  const queryClient = useQueryClient();
  const flushBeforeAction = useFlushBeforeAction();

  return useCallback(
    async (run: () => Promise<ProjectInfo>): Promise<SwitchResult> => {
      if (!(await flushBeforeAction())) return { status: "cancelled" };
      let info: ProjectInfo;
      try {
        info = await run();
      } catch (e) {
        return { status: "failed", error: toAppError(e) };
      }
      // Why: clear()는 App이 구독 중인 ['project']까지 떼어 내서 화면이 바뀌지 않는다. 새 값을 먼저 넣고 나머지를 지운다.
      queryClient.setQueryData(queryKeys.project, info);
      queryClient.removeQueries({ predicate: (query) => query.queryKey[0] !== queryKeys.project[0] });
      return { status: "done" };
    },
    [queryClient, flushBeforeAction],
  );
}
