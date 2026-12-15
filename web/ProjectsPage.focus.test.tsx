import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";
import meOk from "../contract/http/me_ok.json";
import projectsList from "../contract/http/projects_list.json";
import { ProjectsPage } from "./ProjectsPage";
import { emptyResponse, jsonResponse, mockFetch } from "./test/fetchMock";

// CT-13 다시 시도 뒤의 포커스와 진행 문구.

afterEach(() => {
  vi.unstubAllGlobals();
});

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((res) => {
    resolve = res;
  });
  return { promise, resolve };
}

function renderPage() {
  const navigate = vi.fn();
  const user = userEvent.setup();
  render(<ProjectsPage navigate={navigate} />);
  return { navigate, user };
}

describe("ProjectsPage 다시 시도", () => {
  it("CT-13 목록 다시 시도 중에는 status로 알리고 성공하면 제목 h1에 포커스한다", async () => {
    let next: Promise<Response> | null = null;
    mockFetch({
      "GET /api/me": () => jsonResponse(200, meOk),
      "GET /api/projects": () => next ?? emptyResponse(500),
    });
    const { user } = renderPage();
    await screen.findByRole("alert");
    const pending = deferred<Response>();
    next = pending.promise;

    await user.click(screen.getByRole("button", { name: "다시 시도" }));

    await waitFor(() => expect(screen.getByRole("status")).toHaveTextContent("프로젝트 목록을 다시 읽는 중입니다"));
    pending.resolve(jsonResponse(200, projectsList));
    expect(await screen.findByText(projectsList[0].name)).toBeInTheDocument();
    await waitFor(() => expect(screen.getByRole("heading", { level: 1, name: "프로젝트" })).toHaveFocus());
    expect(screen.getByRole("status")).toHaveTextContent("");
  });

  it("CT-09 계정 다시 시도가 성공하면 제목 h1에 포커스한다", async () => {
    let fail = true;
    mockFetch({
      "GET /api/me": () => (fail ? emptyResponse(500) : jsonResponse(200, meOk)),
      "GET /api/projects": () => jsonResponse(200, []),
    });
    const { user } = renderPage();
    await screen.findByRole("alert");
    fail = false;

    await user.click(screen.getByRole("button", { name: "다시 시도" }));

    expect(await screen.findByText(meOk.email)).toBeInTheDocument();
    await waitFor(() => expect(screen.getByRole("heading", { level: 1, name: "프로젝트" })).toHaveFocus());
  });
});
