import { act, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import shareLink from "../contract/http/share_link.json";
import shareLinkDoc from "../contract/http/share_link_doc.json";
import { renderWithClient } from "@/test/render";
import { App } from "./App";
import { linkToken, pathOf, titleOf } from "./routes";
import { jsonResponse, mockFetch, requestsTo } from "./test/fetchMock";

const TOKEN = "AbCdEfGhIjKlMnOpQrStUvWxYz0123456789-_AbCdE";
const LINK_PATH = `/s/${TOKEN}`;

afterEach(() => {
  vi.unstubAllGlobals();
  window.history.replaceState(null, "", "/");
  document.title = "";
});

// Why: 본문(Markdown)에도 같은 이름의 h1이 있을 수 있다. 화면 제목은 본문 밖의 h1이다.
async function findTitle(name: string): Promise<HTMLElement> {
  return waitFor(() => {
    const found = screen
      .getAllByRole("heading", { level: 1, name })
      .find((heading) => !heading.closest("[role='document']"));
    if (!found) throw new Error(`화면 제목을 찾지 못했습니다: ${name}`);
    return found;
  });
}

function linkRoutes() {
  return {
    [`GET /api/s/${TOKEN}`]: () => jsonResponse(200, shareLink),
    [`GET /api/s/${TOKEN}/docs/PAY-001`]: () => jsonResponse(200, shareLinkDoc),
    [`GET /api/s/${TOKEN}/docs/PAY-002`]: () =>
      jsonResponse(200, { ...shareLinkDoc, docId: "PAY-002", title: "환불 규칙", path: "환불/환불 규칙.md" }),
  };
}

function renderAt(path: string) {
  window.history.replaceState(null, "", path);
  renderWithClient(<App />);
}

describe("web /s/{token} 라우트", () => {
  it("43자 base64url 토큰만 링크 경로로 본다", () => {
    expect(TOKEN).toHaveLength(43);
    expect(pathOf(LINK_PATH)).toBe(LINK_PATH);
    expect(linkToken(LINK_PATH)).toBe(TOKEN);
    for (const bad of [`/s/${TOKEN.slice(1)}`, `/s/${TOKEN}x`, `/s/${TOKEN.slice(1)}!`, `/s/${TOKEN}/extra`, "/s/"]) {
      expect(pathOf(bad)).toBe("/projects");
      expect(linkToken(bad)).toBeNull();
    }
    expect(titleOf(LINK_PATH)).toBe("공유 문서 — spec-app");
  });

  it("링크 화면은 로그인 확인(/api/me)을 하지 않고 제목을 바꾸고 넓은 레이아웃을 쓴다", async () => {
    const fetchMock = mockFetch(linkRoutes());

    renderAt(LINK_PATH);

    expect(await findTitle("결제 흐름")).toBeInTheDocument();
    await waitFor(() => expect(document.title).toBe("결제 흐름 — 공유 문서 — spec-app"));
    expect(window.location.pathname).toBe(LINK_PATH);
    expect(screen.getByRole("main")).toHaveClass("max-w-5xl");
    expect(requestsTo(fetchMock, "GET /api/me")).toBe(0);
    expect(fetchMock.mock.calls.every(([input]) => !String(input).startsWith("/api/projects"))).toBe(true);
  });

  it("주소의 ?doc을 지우지 않는다", async () => {
    mockFetch(linkRoutes());

    renderAt(`${LINK_PATH}?doc=PAY-002`);

    expect(await findTitle("환불 규칙")).toBeInTheDocument();
    await act(() => new Promise((resolve) => setTimeout(resolve, 50)));
    expect(window.location.search).toBe("?doc=PAY-002");
    expect(window.location.pathname).toBe(LINK_PATH);
  });

  it("잘못된 토큰 경로는 /projects로 바꾼다", async () => {
    mockFetch({ "GET /api/me": () => jsonResponse(401, { code: "UNAUTHENTICATED", message: "x" }) });

    renderAt(`/s/${TOKEN.slice(1)}`);

    await waitFor(() => expect(window.location.pathname).not.toMatch(/^\/s\//));
  });
});
