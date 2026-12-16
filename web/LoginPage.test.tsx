import { render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { LoginPage } from "./LoginPage";
import { mockFetch } from "./test/fetchMock";

afterEach(() => {
  vi.unstubAllGlobals();
  window.history.replaceState(null, "", "/");
});

function renderAt(url: string) {
  window.history.replaceState(null, "", url);
  const fetchMock = mockFetch({});
  render(<LoginPage />);
  return { fetchMock };
}

describe("LoginPage", () => {
  it.each([
    ["cancelled", "로그인을 취소했습니다"],
    ["email", "이메일이 확인된 Google 계정만 쓸 수 있습니다"],
    ["rate", "잠시 뒤 다시 시도하십시오"],
    ["google", "로그인하지 못했습니다"],
    ["something_new", "로그인하지 못했습니다"],
  ])("CT-12 ?error=%s이면 알맞은 문구를 alert로 표시한다", async (value, message) => {
    renderAt(`/login?error=${value}`);

    await waitFor(() => expect(screen.getByRole("alert")).toHaveTextContent(message));
  });

  it("CT-12 ?error=state이면 요청 만료 문구와 쿠키 허용 안내를 표시한다", async () => {
    renderAt("/login?error=state");

    await waitFor(() => expect(screen.getByRole("alert")).toHaveTextContent("로그인 요청이 만료되었습니다"));
    expect(screen.getByRole("alert").textContent).toMatch(/쿠키.*허용|허용.*쿠키/);
  });

  it("CT-12 문구를 표시한 뒤 URL에서 error를 지우고 /api/me를 부르지 않는다", async () => {
    const { fetchMock } = renderAt("/login?error=cancelled");

    await waitFor(() => expect(screen.getByRole("alert")).toHaveTextContent("로그인을 취소했습니다"));
    await waitFor(() => expect(window.location.search).toBe(""));
    expect(window.location.pathname).toBe("/login");
    expect(fetchMock).not.toHaveBeenCalled();
  });

  it("error가 없으면 비어 있는 alert 영역과 Google 로그인 링크를 표시한다", () => {
    const { fetchMock } = renderAt("/login");

    expect(screen.getByRole("heading", { level: 1, name: "로그인" })).toBeInTheDocument();
    expect(screen.getByRole("alert")).toBeEmptyDOMElement();
    expect(screen.getByRole("link", { name: "Google로 로그인" })).toHaveAttribute("href", "/auth/google/start?client=web");
    expect(fetchMock).not.toHaveBeenCalled();
  });

  it("?next가 받는 주소면 로그인 시작 주소에 넣는다", () => {
    const next = "/p/Ab3dEf6hIj9kLm2nOp5qRs?doc=PAY-001";
    renderAt(`/login?next=${encodeURIComponent(next)}`);

    expect(screen.getByRole("link", { name: "Google로 로그인" })).toHaveAttribute(
      "href",
      `/auth/google/start?client=web&next=${encodeURIComponent(next)}`,
    );
  });

  it.each(["//evil.example", "https://evil.example", "/s/abc"])("?next=%s처럼 받지 않는 주소는 넣지 않는다", (next) => {
    renderAt(`/login?next=${encodeURIComponent(next)}`);

    expect(screen.getByRole("link", { name: "Google로 로그인" })).toHaveAttribute("href", "/auth/google/start?client=web");
  });

  it("오류 문구를 지울 때 ?next는 남긴다", async () => {
    renderAt(`/login?error=cancelled&next=${encodeURIComponent("/projects")}`);

    await waitFor(() => expect(window.location.search).toBe(`?next=${encodeURIComponent("/projects")}`));
  });
});
