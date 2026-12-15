import { render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import unauthenticated from "../contract/http/error_unauthenticated.json";
import meOk from "../contract/http/me_ok.json";
import { App } from "./App";
import { jsonResponse, mockFetch } from "./test/fetchMock";

afterEach(() => {
  vi.unstubAllGlobals();
  window.history.replaceState(null, "", "/");
  document.title = "";
});

function renderAt(path: string) {
  window.history.replaceState(null, "", path);
  render(<App />);
}

describe("web App 라우팅", () => {
  it("/login이면 로그인 화면을 보이고 제목을 바꾼다", async () => {
    const fetchMock = mockFetch({});

    renderAt("/login");

    expect(await screen.findByRole("heading", { level: 1, name: "로그인" })).toBeInTheDocument();
    await waitFor(() => expect(document.title).toContain("로그인"));
    expect(fetchMock).not.toHaveBeenCalled();
  });

  it("/projects이면 프로젝트 화면을 보이고 제목을 바꾼다", async () => {
    mockFetch({ "GET /api/me": () => jsonResponse(200, meOk), "GET /api/projects": () => jsonResponse(200, []) });

    renderAt("/projects");

    expect(await screen.findByRole("heading", { level: 1, name: "프로젝트" })).toBeInTheDocument();
    await waitFor(() => expect(document.title).toContain("프로젝트"));
  });

  it.each(["/", "/unknown/path"])("그 밖의 경로(%s)는 /projects로 바꾼다", async (path) => {
    mockFetch({ "GET /api/me": () => jsonResponse(200, meOk), "GET /api/projects": () => jsonResponse(200, []) });

    renderAt(path);

    expect(await screen.findByRole("heading", { level: 1, name: "프로젝트" })).toBeInTheDocument();
    expect(window.location.pathname).toBe("/projects");
  });

  it("CT-09 /projects에서 401이면 /login으로 바뀌고 제목을 바꾸고 제목 heading으로 포커스를 옮긴다", async () => {
    mockFetch({ "GET /api/me": () => jsonResponse(401, unauthenticated) });

    renderAt("/projects");

    const heading = await screen.findByRole("heading", { level: 1, name: "로그인" });
    expect(window.location.pathname).toBe("/login");
    await waitFor(() => expect(document.title).toContain("로그인"));
    await waitFor(() => expect(heading).toHaveFocus());
  });
});
