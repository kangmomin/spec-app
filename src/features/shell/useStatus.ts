import { useQuery } from "@tanstack/react-query";
import { getStatus } from "@/lib/ipc";
import { queryKeys } from "@/lib/queryKeys";

export function useStatus() {
  return useQuery({ queryKey: queryKeys.status, queryFn: getStatus });
}
