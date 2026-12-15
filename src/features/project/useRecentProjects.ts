import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useCallback, useState } from "react";
import { getRecentProjects, openProject, removeRecentProject, type RecentProject } from "@/lib/ipc";
import { queryKeys } from "@/lib/queryKeys";
import { openErrorText, useSwitchProject } from "./useProject";

const NONE: RecentProject[] = [];

// Why: 목록을 읽지 못해도 화면의 다른 기능은 그대로 쓴다. 빈 목록으로 본다.
export function useRecentProjects(): RecentProject[] {
  const { data } = useQuery({ queryKey: queryKeys.recent, queryFn: getRecentProjects, retry: false });
  return data ?? NONE;
}

export function useOpenRecent() {
  const switchProject = useSwitchProject();
  const [error, setError] = useState<string | null>(null);
  const [pendingPath, setPendingPath] = useState<string | null>(null);

  const open = useCallback(
    async (recent: RecentProject) => {
      setError(null);
      setPendingPath(recent.path);
      const result = await switchProject(() => openProject(recent.path));
      // Why: 성공하면 화면 전체가 새 프로젝트로 다시 그려진다. 이 상태를 바꿀 필요가 없다.
      if (result.status === "done") return;
      setPendingPath(null);
      if (result.status === "failed") setError(`"${recent.name}" 프로젝트를 열 수 없습니다: ${openErrorText(result.error)}`);
    },
    [switchProject],
  );

  const clearError = useCallback(() => setError(null), []);

  return { open, error, clearError, pendingPath };
}

export function useRemoveRecent() {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: removeRecentProject,
    onSuccess: (left) => queryClient.setQueryData(queryKeys.recent, left),
  });
}
