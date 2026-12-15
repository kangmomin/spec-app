import { act, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { emit } from "@tauri-apps/api/event";
import { describe, expect, it } from "vitest";
import { ACCOUNT_CHANGED_EVENT, type AccountStatus, type ErrorCode } from "@/lib/ipc";
import {
  TEST_SERVER_URL,
  accountHandlers,
  accountStatus,
  appError,
  callsOf,
  mockCommands,
  type IpcHandler,
} from "@/test/ipcMock";
import { renderWithClient } from "@/test/render";
import { AccountSection } from "./AccountSection";

const EMAIL = "user@example.com";
const CHECKING = "서버 계정을 확인하는 중입니다";
const PENDING = "브라우저에서 로그인하는 중입니다";
const UNREACHABLE = "서버에 연결할 수 없습니다";
const TIMEOUT_MESSAGE = "브라우저가 앱으로 돌아오지 못했습니다";
const URL_INVALID_MESSAGE = "서버 주소는 https://로 시작하는 주소만 쓸 수 있습니다";

const signedIn = (patch: Partial<AccountStatus> = {}) =>
  accountStatus({ signedIn: true, email: EMAIL, name: "Example User", ...patch });

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

type State = { current: AccountStatus };

// Why: Rust AccountState처럼 get_account_status가 지금 상태를 돌려준다. 테스트마다 바꿀 명령만 덮어쓴다.
function renderSection(initial: AccountStatus, overrides: (state: State) => Record<string, IpcHandler> = () => ({})) {
  const state: State = { current: initial };
  const ipc = mockCommands(
    { ...accountHandlers(initial), get_account_status: () => state.current, ...overrides(state) },
    { events: true },
  );
  const user = userEvent.setup();
  const rendered = renderWithClient(<AccountSection />);
  return { ...ipc, ...rendered, state, user };
}

async function emitAccountChanged() {
  await act(async () => {
    await emit(ACCOUNT_CHANGED_EVENT);
  });
}

const status = () => screen.getByRole("status");

describe("AccountSection", () => {
  it("상태를 읽는 동안 role=status로 확인 중 문구를 표시한다", async () => {
    renderSection(accountStatus(), () => ({ get_account_status: () => new Promise<AccountStatus>(() => {}) }));

    await waitFor(() => expect(status()).toHaveTextContent(CHECKING));
  });

  it("로그아웃 상태이면 서버 주소와 Google로 로그인 버튼을 표시한다", async () => {
    renderSection(accountStatus());

    expect(await screen.findByRole("button", { name: "Google로 로그인" })).toBeInTheDocument();
    expect(screen.getByRole("textbox", { name: "서버 주소" })).toHaveValue(TEST_SERVER_URL);
    expect(screen.queryByRole("button", { name: "로그아웃" })).not.toBeInTheDocument();
    expect(status().textContent).toBe("");
  });

  it("로그인이 진행 중이면 진행 중 문구와 취소 버튼을 표시하고 취소를 누르면 cancel_login을 호출한다", async () => {
    const { user, calls } = renderSection(accountStatus({ loginPending: true }));

    const cancel = await screen.findByRole("button", { name: "취소" });
    expect(status()).toHaveTextContent(PENDING);
    expect(screen.queryByRole("button", { name: "Google로 로그인" })).not.toBeInTheDocument();

    await user.click(cancel);

    await waitFor(() => expect(callsOf(calls, "cancel_login")).toHaveLength(1));
  });

  it("CT-10 로그인 상태이면 이메일과 로그아웃 버튼을 표시하고 로그아웃하면 로그인 버튼으로 바뀐다", async () => {
    const { user, calls } = renderSection(signedIn());

    expect(await screen.findByText(EMAIL)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Google로 로그인" })).not.toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "로그아웃" }));

    expect(await screen.findByRole("button", { name: "Google로 로그인" })).toBeInTheDocument();
    expect(screen.queryByText(EMAIL)).not.toBeInTheDocument();
    expect(callsOf(calls, "logout")).toHaveLength(1);
  });

  it("CT-10 서버에 연결할 수 없으면 캐시한 이메일과 연결 불가 문구를 표시한다", async () => {
    renderSection(signedIn({ reachable: false }));

    expect(await screen.findByText(EMAIL)).toBeInTheDocument();
    expect(status()).toHaveTextContent(UNREACHABLE);
  });

  it("서버 주소를 저장하면 set_server_url을 입력한 주소로 호출한다", async () => {
    const { user, calls } = renderSection(accountStatus());
    const field = await screen.findByRole("textbox", { name: "서버 주소" });

    await user.clear(field);
    await user.type(field, "https://other.example.com");
    await user.click(screen.getByRole("button", { name: "주소 저장" }));

    await waitFor(() => expect(callsOf(calls, "set_server_url").map((c) => c.args)).toEqual([{ url: "https://other.example.com" }]));
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("주소가 SERVER_URL_INVALID로 거부되면 오류 문구를 alert로 표시하고 입력란을 잘못된 값으로 표시한다", async () => {
    const { user } = renderSection(accountStatus(), () => ({
      set_server_url: () => {
        throw appError("SERVER_URL_INVALID", URL_INVALID_MESSAGE);
      },
    }));
    const field = await screen.findByRole("textbox", { name: "서버 주소" });

    await user.clear(field);
    await user.type(field, "http://spec.example.com");
    await user.click(screen.getByRole("button", { name: "주소 저장" }));

    expect(await screen.findByRole("alert")).toHaveTextContent(URL_INVALID_MESSAGE);
    expect(field).toHaveAttribute("aria-invalid", "true");
  });

  it.each<[ErrorCode, string]>([
    ["LOGIN_TIMEOUT", TIMEOUT_MESSAGE],
    ["EMAIL_NOT_VERIFIED", "이메일이 확인된 Google 계정만 쓸 수 있습니다"],
  ])("login이 %s로 거부되면 오류 문구를 alert로 표시하고 로그인 버튼으로 돌아간다", async (code, message) => {
    const { user } = renderSection(accountStatus(), () => ({
      login: () => {
        throw appError(code, message);
      },
    }));

    await user.click(await screen.findByRole("button", { name: "Google로 로그인" }));

    expect(await screen.findByRole("alert")).toHaveTextContent(message);
    expect(screen.getByRole("button", { name: "Google로 로그인" })).toBeInTheDocument();
  });

  it("login이 LOGIN_CANCELLED로 끝나면 alert를 표시하지 않는다", async () => {
    const gate = deferred<AccountStatus>();
    const { user } = renderSection(accountStatus(), () => ({ login: () => gate.promise }));

    await user.click(await screen.findByRole("button", { name: "Google로 로그인" }));
    await screen.findByRole("button", { name: "취소" });
    gate.reject(appError("LOGIN_CANCELLED", "로그인을 취소했습니다"));

    expect(await screen.findByRole("button", { name: "Google로 로그인" })).toBeInTheDocument();
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("account-changed 이벤트 1번에 get_account_status를 1번만 다시 호출한다", async () => {
    const { calls } = renderSection(accountStatus());
    await screen.findByRole("button", { name: "Google로 로그인" });
    expect(callsOf(calls, "get_account_status")).toHaveLength(1);

    await emitAccountChanged();

    await waitFor(() => expect(callsOf(calls, "get_account_status")).toHaveLength(2));
    await act(() => new Promise((resolve) => setTimeout(resolve, 50)));
    expect(callsOf(calls, "get_account_status")).toHaveLength(2);
  });

  it("CT-13 account-changed 이벤트로 진행 중 화면이 로그인 완료 화면으로 바뀐다", async () => {
    const { state } = renderSection(accountStatus({ loginPending: true }));
    await screen.findByRole("button", { name: "취소" });

    state.current = signedIn();
    await emitAccountChanged();

    expect(await screen.findByText(EMAIL)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "로그아웃" })).toBeInTheDocument();
    expect(status()).not.toHaveTextContent(PENDING);
  });

  it("이벤트로 상태를 다시 읽어도 방금 login 거부로 띄운 오류 문구를 지우지 않는다", async () => {
    const { user, calls } = renderSection(accountStatus(), () => ({
      login: () => {
        throw appError("LOGIN_TIMEOUT", TIMEOUT_MESSAGE);
      },
    }));
    await user.click(await screen.findByRole("button", { name: "Google로 로그인" }));
    expect(await screen.findByRole("alert")).toHaveTextContent(TIMEOUT_MESSAGE);

    await emitAccountChanged();

    await waitFor(() => expect(callsOf(calls, "get_account_status")).toHaveLength(2));
    expect(screen.getByRole("alert")).toHaveTextContent(TIMEOUT_MESSAGE);
  });

  it("로그인·취소·로그아웃 버튼이 바뀔 때 새 버튼으로 포커스를 유지한다", async () => {
    const gate = deferred<AccountStatus>();
    const { user } = renderSection(accountStatus(), () => ({ login: () => gate.promise }));

    await user.click(await screen.findByRole("button", { name: "Google로 로그인" }));
    const cancel = await screen.findByRole("button", { name: "취소" });
    expect(status()).toHaveTextContent(PENDING);
    await waitFor(() => expect(cancel).toHaveFocus());

    gate.resolve(signedIn());
    const logoutButton = await screen.findByRole("button", { name: "로그아웃" });
    await waitFor(() => expect(logoutButton).toHaveFocus());

    await user.click(logoutButton);
    const loginButton = await screen.findByRole("button", { name: "Google로 로그인" });
    await waitFor(() => expect(loginButton).toHaveFocus());
  });
});
