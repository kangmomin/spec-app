// Markdown 변환 사례 표 `contract/collab/cases.json`을 TS 변환기(@tiptap/markdown)로 다시 만든다.
//
// 실행: node scripts/gen-collab-cases.mjs
//   - 사례 정의: src/lib/collabCases.ts (고정 사례 + 고정 시드 무작위 문서)
//   - 만든 뒤 Rust 쪽 Y 상태 표도 다시 만든다:
//     cargo test --manifest-path src-tauri/core/Cargo.toml --lib collab::tests::write_y_updates -- --ignored
//   - 확인: npx vitest run src/lib/collabCases.test.ts, cargo test --manifest-path src-tauri/core/Cargo.toml collab
import { writeFileSync } from "node:fs";
import path from "node:path";
import { stdout } from "node:process";
import { fileURLToPath } from "node:url";
import { JSDOM } from "jsdom";
import { createServer } from "vite";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");

// Why: 편집기는 WebView(DOM)에서 돈다. HTML 조각 해석이 DOM 유무로 달라지므로 같은 조건(jsdom)에서 만든다.
const dom = new JSDOM("<!doctype html><html><body></body></html>");
for (const key of ["window", "document", "DOMParser", "Node", "HTMLElement", "navigator"]) {
  Object.defineProperty(globalThis, key, { value: dom.window[key], configurable: true, writable: true });
}

const server = await createServer({
  root,
  configFile: false,
  logLevel: "error",
  resolve: { alias: { "@": path.join(root, "src") } },
  server: { middlewareMode: true, hmr: false, watch: null },
  appType: "custom",
  optimizeDeps: { noDiscovery: true },
});

try {
  const { buildCollabCases } = await server.ssrLoadModule("/src/lib/collabCases.ts");
  const cases = buildCollabCases();
  const out = path.join(root, "contract", "collab", "cases.json");
  writeFileSync(out, `${JSON.stringify(cases, null, 2)}\n`);
  stdout.write(`${cases.length}개 사례를 썼습니다: ${path.relative(root, out)}\n`);
} finally {
  await server.close();
}
