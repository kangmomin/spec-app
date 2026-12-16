import { CSPProvider } from "@base-ui/react/csp-provider";
import { QueryClientProvider, type QueryClient } from "@tanstack/react-query";
import type { ReactNode } from "react";

/** 웹 화면 전체를 감싸는 공급자 */
export function WebProviders({ client, children }: { client: QueryClient; children: ReactNode }) {
  return (
    // Why: 서버 CSP는 인라인 <style>을 막는다. Base UI가 <style>을 넣지 않게 하고, 필요한 규칙은 web/index.css에 둔다.
    <CSPProvider disableStyleElements>
      <QueryClientProvider client={client}>{children}</QueryClientProvider>
    </CSPProvider>
  );
}
