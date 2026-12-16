import { QueryClient } from "@tanstack/react-query";
import React from "react";
import ReactDOM from "react-dom/client";
import { App } from "./App";
import { WebProviders } from "./WebProviders";
import "./index.css";

// Why: 실패를 자동으로 다시 보내지 않는다. 화면이 오류와 다시 시도 버튼을 보인다.
const queryClient = new QueryClient({
  defaultOptions: { queries: { retry: false, refetchOnWindowFocus: false }, mutations: { retry: false } },
});

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    <WebProviders client={queryClient}>
      <App />
    </WebProviders>
  </React.StrictMode>,
);
