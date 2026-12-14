import { defineConfig } from "@playwright/test";

// Why: 앱 창 1개를 CDP로 조작하므로 병렬 실행을 하지 않는다
export default defineConfig({
  testDir: "./e2e",
  workers: 1,
  fullyParallel: false,
  timeout: 120_000,
  expect: { timeout: 15_000 },
  reporter: "list",
});
