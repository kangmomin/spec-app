import { QueryClient } from "@tanstack/react-query";

// Why: 데이터는 로컬 파일이다. 명령이 성공할 때만 캐시를 바꾸고, 자동 재조회는 하지 않는다.
export function createQueryClient(): QueryClient {
  return new QueryClient({
    defaultOptions: {
      queries: { staleTime: Infinity, refetchOnWindowFocus: false, retry: false },
      mutations: { retry: false },
    },
  });
}

export const queryClient = createQueryClient();
