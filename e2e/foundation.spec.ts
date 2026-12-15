/// <reference types="node" />
import { execFileSync } from "node:child_process";
import { existsSync } from "node:fs";
import { readFile } from "node:fs/promises";
import path from "node:path";
import { expect, test, type Locator } from "@playwright/test";
import { launchApp, type RunningApp } from "./app";

// Why: 실제 사람의 이름·이메일을 쓰지 않는다.
const AUTHOR = { name: "테스터", email: "tester@example.com" };
const PROJECT_NAME = "E2E 기획";
const FOLDER = "수강";
const DOC_TITLE = "수강권 관리 정책";
const HEADING = "유예 기간";
const SENTENCE = "수강 종료 후 14일간 유예 기간을 제공한다.";
const REASON = "수강권 관리 정책 추가";

function git(dir: string, ...args: string[]): string {
  return execFileSync("git", ["-C", dir, ...args], { encoding: "utf8" }).trim();
}

function commitCount(dir: string): number {
  return Number(git(dir, "rev-list", "--count", "HEAD"));
}

async function fillAuthor(scope: Locator) {
  await scope.getByRole("textbox", { name: "작성자 이름" }).fill(AUTHOR.name);
  await scope.getByRole("textbox", { name: "작성자 이메일" }).fill(AUTHOR.email);
}

let app: RunningApp | undefined;

test.beforeEach(async () => {
  app = await launchApp();
});

test.afterEach(async () => {
  const testInfo = test.info();
  if (app && testInfo.status !== testInfo.expectedStatus) {
    await testInfo.attach("app-log", { body: app.log(), contentType: "text/plain" });
  }
  await app?.close();
  app = undefined;
});

test("AC-01~05, AC-08 빈 폴더에 프로젝트를 만들고 문서를 저장한 다음 변경을 기록한다", async () => {
  if (!app) throw new Error("앱이 실행되지 않았습니다");
  const { page, projectDir } = app;
  const docPath = path.join(projectDir, "docs", FOLDER, `${DOC_TITLE}.md`);
  const recordButton = page.getByRole("button", { name: "변경 기록", exact: true });

  await test.step("AC-01 빈 폴더에 프로젝트를 만든다", async () => {
    await page.getByRole("button", { name: "새 프로젝트", exact: true }).click();
    const dialog = page.getByRole("dialog", { name: "새 프로젝트" });
    await dialog.getByRole("textbox", { name: "폴더 경로" }).fill(projectDir);
    await dialog.getByRole("textbox", { name: "프로젝트 이름" }).fill(PROJECT_NAME);
    await dialog.getByRole("textbox", { name: "프로젝트 접두어" }).fill("NSI");
    const authorName = dialog.getByRole("textbox", { name: "작성자 이름" });
    if (await authorName.isVisible()) await fillAuthor(dialog);
    await dialog.getByRole("button", { name: "만들기", exact: true }).click();

    // Why: 작성자 조회가 끝나기 전에 만들기를 누르면 생성 명령이 작성자를 요구한다. 그때만 값을 넣고 다시 만든다.
    await expect(recordButton.or(dialog.getByRole("alert")).first()).toBeVisible();
    if (!(await recordButton.isVisible())) {
      await fillAuthor(dialog);
      await dialog.getByRole("button", { name: "만들기", exact: true }).click();
    }

    await expect(recordButton).toBeVisible();
    await expect(page.getByText("기록 안 한 변경 0건", { exact: true })).toBeVisible();
    for (const entry of [".git", ".gitignore", path.join(".spec", "config.json"), "docs"]) {
      expect(existsSync(path.join(projectDir, entry)), entry).toBe(true);
    }
    expect(commitCount(projectDir)).toBe(1);
  });

  await test.step("AC-03 접두어 ENR로 폴더를 만든다", async () => {
    await page.getByRole("button", { name: "새 폴더", exact: true }).click();
    const dialog = page.getByRole("dialog", { name: "새 폴더" });
    await dialog.getByRole("textbox", { name: "폴더 이름" }).fill(FOLDER);
    await dialog.getByRole("textbox", { name: "접두어", exact: true }).fill("ENR");
    await dialog.getByRole("button", { name: "만들기", exact: true }).click();
    await expect(dialog).toBeHidden();

    await expect(page.getByRole("treeitem", { name: FOLDER, exact: true })).toBeVisible();
    const config = JSON.parse(await readFile(path.join(projectDir, ".spec", "config.json"), "utf8"));
    expect(config.folderPrefixes).toEqual({ [FOLDER]: "ENR" });
  });

  await test.step("AC-04 ENR 폴더에 문서를 만든다", async () => {
    await page.getByRole("button", { name: `${FOLDER} 메뉴`, exact: true }).click();
    await page.getByRole("menuitem", { name: "새 문서", exact: true }).click();
    const dialog = page.getByRole("dialog", { name: "새 문서" });
    await dialog.getByRole("textbox", { name: "제목", exact: true }).fill(DOC_TITLE);
    await dialog.getByRole("button", { name: "만들기", exact: true }).click();
    await expect(dialog).toBeHidden();

    const properties = page.getByRole("region", { name: "문서 속성" });
    await expect(properties.getByText("ENR-001", { exact: true })).toBeVisible();
    expect(await readFile(docPath, "utf8")).toMatch(/^id: ENR-001$/m);
  });

  await test.step("AC-05 본문을 입력하고 멈추면 Markdown으로 저장한다", async () => {
    await page.getByRole("textbox", { name: "문서 본문" }).click();
    await page.keyboard.type(`## ${HEADING}`);
    await page.keyboard.press("Enter");
    await page.keyboard.type(SENTENCE);

    await expect(page.getByText("저장됨", { exact: true })).toBeVisible();
    // Why: 파일 형식 = front matter 닫는 줄 + 빈 줄 + Markdown 본문 + 줄바꿈.
    const tail = `---\n\n## ${HEADING}\n\n${SENTENCE}\n`;
    await expect.poll(async () => (await readFile(docPath, "utf8")).slice(-tail.length)).toBe(tail);
    const file = await readFile(docPath, "utf8");
    expect(file.startsWith("---\n")).toBe(true);
    expect(file).toMatch(/^id: ENR-001$/m);
    expect(commitCount(projectDir)).toBe(1);
  });

  await test.step("AC-08 변경 사유를 입력해 변경을 기록한다", async () => {
    await expect(page.getByText("기록 안 한 변경 1건", { exact: true })).toBeVisible();
    await recordButton.click();
    const dialog = page.getByRole("dialog", { name: "변경 기록" });
    await dialog.getByRole("textbox", { name: "변경 사유" }).fill(REASON);
    await dialog.getByRole("button", { name: "기록", exact: true }).click();

    // Why: 작성자 정보가 없으면 기록 명령이 작성자를 요구한다. 그때만 테스트용 값을 넣는다.
    const authorName = dialog.getByRole("textbox", { name: "작성자 이름" });
    await expect(page.getByText("기록 안 한 변경 0건", { exact: true }).or(authorName).first()).toBeVisible();
    if (await authorName.isVisible()) {
      await fillAuthor(dialog);
      await dialog.getByRole("button", { name: "저장", exact: true }).click();
    }

    await expect(dialog).toBeHidden();
    await expect(page.getByText("기록 안 한 변경 0건", { exact: true })).toBeVisible();
    expect(commitCount(projectDir)).toBe(2);
    expect(git(projectDir, "log", "-1", "--format=%s")).toBe(REASON);
  });

  await test.step("AC-02 같은 폴더를 프로젝트 열기로 열면 문서 트리가 보인다", async () => {
    await page.getByRole("button", { name: PROJECT_NAME, exact: true }).click();
    await page.getByRole("menuitem", { name: "프로젝트 열기", exact: true }).click();
    const dialog = page.getByRole("dialog", { name: "프로젝트 열기" });
    await dialog.getByRole("textbox", { name: "폴더 경로" }).fill(projectDir);
    await dialog.getByRole("button", { name: "열기", exact: true }).click();
    await expect(dialog).toBeHidden();

    const tree = page.getByRole("tree", { name: "문서" });
    await expect(tree.getByRole("treeitem", { name: FOLDER, exact: true })).toBeVisible();
  });
});

test("앱을 다시 실행하면 마지막에 연 프로젝트가 시작 화면 없이 열린다", async () => {
  if (!app) throw new Error("앱이 실행되지 않았습니다");
  const first = app;
  const recordButton = () => app!.page.getByRole("button", { name: "변경 기록", exact: true });

  await first.page.getByRole("button", { name: "새 프로젝트", exact: true }).click();
  const dialog = first.page.getByRole("dialog", { name: "새 프로젝트" });
  await dialog.getByRole("textbox", { name: "폴더 경로" }).fill(first.projectDir);
  await dialog.getByRole("textbox", { name: "프로젝트 이름" }).fill(PROJECT_NAME);
  await dialog.getByRole("textbox", { name: "프로젝트 접두어" }).fill("NSI");
  if (await dialog.getByRole("textbox", { name: "작성자 이름" }).isVisible()) await fillAuthor(dialog);
  await dialog.getByRole("button", { name: "만들기", exact: true }).click();
  await expect(recordButton().or(dialog.getByRole("alert")).first()).toBeVisible();
  if (!(await recordButton().isVisible())) {
    await fillAuthor(dialog);
    await dialog.getByRole("button", { name: "만들기", exact: true }).click();
  }
  await expect(recordButton()).toBeVisible();

  await first.close({ keepFiles: true });
  app = await launchApp(first.root);

  await expect(recordButton()).toBeVisible();
  await expect(app.page.getByRole("button", { name: PROJECT_NAME, exact: true })).toBeVisible();
  await expect(app.page.getByRole("button", { name: "새 프로젝트", exact: true })).toHaveCount(0);
});
