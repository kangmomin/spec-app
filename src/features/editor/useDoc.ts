import { useQuery } from "@tanstack/react-query";
import { readDoc } from "@/lib/ipc";
import { queryKeys } from "@/lib/queryKeys";

export function useDoc(path: string) {
  return useQuery({
    queryKey: queryKeys.doc(path),
    queryFn: () => readDoc(path),
    // Why: staleTime이 Infinity라서 캐시가 남으면 다시 열 때 옛 내용과 옛 해시로 시작한다. 닫으면 버리고 다시 읽는다.
    gcTime: 0,
  });
}
