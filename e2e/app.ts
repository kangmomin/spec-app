/// <reference types="node" />
import { execFile, spawn, type ChildProcess } from "node:child_process";
import { mkdir, mkdtemp, rm } from "node:fs/promises";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import path from "node:path";
import { chromium, type Browser, type Page } from "@playwright/test";

const APP_EXE = path.resolve(import.meta.dirname, "../src-tauri/target/debug/spec-app.exe");
const START_TIMEOUT_MS = 60_000;

export type RunningApp = {
  page: Page;
  // Why: 같은 설정으로 앱을 다시 실행하는 테스트가 이 폴더를 다시 넘긴다.
  root: string;
  projectDir: string;
  // Why: 화면이 갑자기 닫히면 앱 출력과 종료 시각이 원인을 가리는 유일한 단서이다.
  log: () => string;
  close: (options?: { keepFiles?: boolean }) => Promise<void>;
};

function freePort(): Promise<number> {
  return new Promise((resolve, reject) => {
    const server = createServer();
    server.once("error", reject);
    server.listen(0, "127.0.0.1", () => {
      const address = server.address();
      server.close(() => {
        if (address && typeof address === "object") resolve(address.port);
        else reject(new Error("빈 포트를 얻지 못했습니다"));
      });
    });
  });
}

function sleep(ms: number) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

async function waitForDebugger(port: number, child: ChildProcess, log: () => string): Promise<string> {
  const endpoint = `http://127.0.0.1:${port}`;
  const deadline = Date.now() + START_TIMEOUT_MS;
  while (Date.now() < deadline) {
    if (child.exitCode !== null) throw new Error(`앱이 시작 중에 끝났습니다(코드 ${child.exitCode}).\n${log()}`);
    try {
      const res = await fetch(`${endpoint}/json/version`);
      if (res.ok) return endpoint;
    } catch {
      // Why: WebView2가 디버깅 포트를 열기 전에는 연결이 거부된다.
    }
    await sleep(250);
  }
  throw new Error(`WebView2 디버깅 포트(${port})에 연결하지 못했습니다.\n${log()}`);
}

async function appPage(browser: Browser): Promise<Page> {
  const deadline = Date.now() + START_TIMEOUT_MS;
  while (Date.now() < deadline) {
    const page = browser.contexts().flatMap((context) => context.pages())[0];
    if (page) return page;
    await sleep(250);
  }
  throw new Error("앱 화면(page)을 찾지 못했습니다");
}

// Why: 앱만 끝내면 WebView2 하위 프로세스가 사용자 데이터 폴더를 잡고 있어서 임시 폴더를 지울 수 없다.
function killTree(child: ChildProcess): Promise<void> {
  if (child.exitCode !== null || child.pid === undefined) return Promise.resolve();
  const exited = new Promise<void>((resolve) => child.once("exit", () => resolve()));
  return new Promise((resolve) => {
    execFile("taskkill", ["/PID", String(child.pid), "/T", "/F"], () => {
      void Promise.race([exited, sleep(5_000)]).then(() => resolve());
    });
  });
}

// Why: 테스트가 PC의 WebView2 데이터와 작성자 설정을 읽거나 바꾸지 않도록 환경 변수는 앱 child process에만 주고
// 프로젝트·WebView2 데이터·작성자 설정을 모두 임시 폴더에 둔다.
export async function launchApp(reuseRoot?: string): Promise<RunningApp> {
  const root = reuseRoot ?? (await mkdtemp(path.join(tmpdir(), "spec-app-e2e-")));
  const projectDir = path.join(root, "project");
  const webviewDir = path.join(root, "webview2");
  const configDir = path.join(root, "config");
  await Promise.all([projectDir, webviewDir, configDir].map((dir) => mkdir(dir, { recursive: true })));

  const port = await freePort();
  const child = spawn(APP_EXE, [], {
    env: {
      ...process.env,
      WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${port}`,
      WEBVIEW2_USER_DATA_FOLDER: webviewDir,
      SPEC_APP_CONFIG_DIR: configDir,
    },
    stdio: ["ignore", "pipe", "pipe"],
  });
  let output = "";
  const note = (text: string) => (output += `[e2e ${new Date().toISOString()}] ${text}\n`);
  child.stdout?.on("data", (chunk: Buffer) => (output += chunk.toString()));
  child.stderr?.on("data", (chunk: Buffer) => (output += chunk.toString()));
  child.once("exit", (code, signal) => note(`앱 종료: code=${code} signal=${signal}`));
  const spawnError = new Promise<never>((_, reject) => child.once("error", reject));
  // Why: 시작 뒤의 오류는 race 밖에서 생기므로 처리되지 않은 거부로 테스트 러너를 끝내지 않게 한다.
  spawnError.catch(() => {});

  let browser: Browser | null = null;
  const close = async (options: { keepFiles?: boolean } = {}) => {
    await browser?.close().catch(() => {});
    await killTree(child);
    if (!options.keepFiles) await rm(root, { recursive: true, force: true, maxRetries: 20, retryDelay: 250 });
  };

  try {
    const endpoint = await Promise.race([waitForDebugger(port, child, () => output), spawnError]);
    browser = await chromium.connectOverCDP(endpoint);
    browser.on("disconnected", () => note("CDP 연결 끊김"));
    const page = await appPage(browser);
    page.on("crash", () => note("화면 프로세스 중단"));
    page.on("close", () => note("화면 닫힘"));
    await page.waitForLoadState("domcontentloaded");
    return { page, root, projectDir, log: () => output, close };
  } catch (e) {
    await close();
    throw e;
  }
}
