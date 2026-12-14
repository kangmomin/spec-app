import { QueryClientProvider, type QueryClient } from "@tanstack/react-query";
import { render, type RenderOptions, type RenderResult } from "@testing-library/react";
import type { ReactElement, ReactNode } from "react";
import { createQueryClient } from "@/lib/queryClient";

type Options = Omit<RenderOptions, "wrapper"> & {
  queryClient?: QueryClient;
  wrapper?: (props: { children: ReactNode }) => ReactElement;
};

/** Why: 테스트끼리 캐시를 나누지 않도록 테스트마다 새 QueryClient를 쓴다 */
export function renderWithClient(
  ui: ReactElement,
  options: Options = {},
): RenderResult & { queryClient: QueryClient } {
  const { queryClient = createQueryClient(), wrapper: Inner, ...rest } = options;
  const result = render(ui, {
    ...rest,
    wrapper: ({ children }) => (
      <QueryClientProvider client={queryClient}>
        {Inner ? <Inner>{children}</Inner> : children}
      </QueryClientProvider>
    ),
  });
  return { ...result, queryClient };
}
