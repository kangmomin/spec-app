import path from "node:path";
import tailwindcss from "@tailwindcss/vite";
import react from "@vitejs/plugin-react";
import { defineConfig, type ProxyOptions } from "vite";

// Why: 개발 때 로컬에서 실행한 서버이다. 서버의 PUBLIC_URL과 같아야 한다.
const DEV_SERVER = "http://localhost:8080";

// Why: 서버는 쿠키로 인증하는 POST·WebSocket의 Origin이 PUBLIC_URL과 같아야 받는다. 개발 서버 주소로 온 요청의 Origin을 바꾼다.
const proxy: ProxyOptions = {
  target: DEV_SERVER,
  ws: true,
  configure: (server) => {
    server.on("proxyReq", (request) => {
      if (request.getHeader("origin")) request.setHeader("origin", DEV_SERVER);
    });
    server.on("proxyReqWs", (request) => {
      if (request.getHeader("origin")) request.setHeader("origin", DEV_SERVER);
    });
  },
};

export default defineConfig({
  root: path.resolve(import.meta.dirname, "web"),
  plugins: [react(), tailwindcss()],
  resolve: {
    alias: { "@": path.resolve(import.meta.dirname, "./src") },
  },
  build: {
    outDir: path.resolve(import.meta.dirname, "dist-web"),
    emptyOutDir: true,
  },
  server: {
    proxy: { "/auth": proxy, "/api": proxy },
  },
});
