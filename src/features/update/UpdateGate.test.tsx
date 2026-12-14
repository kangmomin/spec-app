import { check, type DownloadEvent, type Update } from "@tauri-apps/plugin-updater";
import { act, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { StrictMode } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { mockCommands } from "@/test/ipcMock";
import { UpdateGate } from "./UpdateGate";

vi.mock("@tauri-apps/plugin-updater", () => ({ check: vi.fn() }));

const checkMock = vi.mocked(check);
const FAILED_NOTICE = "업데이트하지 못했습니다. 다음에 앱을 시작할 때 다시 시도합니다";

type Install = (onEvent?: (event: DownloadEvent) => void) => Promise<void>;

function fakeUpdate(version: string, downloadAndInstall: Install) {
  const install = vi.fn(downloadAndInstall);
  return { update: { version, downloadAndInstall: install } as unknown as Update, install };
}

// Why: main.tsx와 같이 StrictMode 안에서 그려야 effect 이중 실행에서도 확인·설치가 1번인지 알 수 있다.
function renderGate() {
  return render(
    <StrictMode>
      <UpdateGate>
        <p>주 화면</p>
      </UpdateGate>
    </StrictMode>,
  );
}

afterEach(() => {
  vi.useRealTimers();
  checkMock.mockReset();
});

describe("UpdateGate", () => {
  it("업데이트가 꺼져 있으면 새 버전을 확인하지 않고 주 화면을 표시한다", async () => {
    const { calls } = mockCommands({ update_enabled: () => false });
    renderGate();

    expect(await screen.findByText("주 화면")).toBeInTheDocument();
    expect(calls.filter((c) => c.cmd === "update_enabled")).toHaveLength(1);
    expect(checkMock).not.toHaveBeenCalled();
  });

  it("새 버전이 없으면 주 화면을 표시한다", async () => {
    mockCommands({ update_enabled: () => true });
    let resolveCheck: (value: Update | null) => void = () => {};
    checkMock.mockReturnValue(new Promise((resolve) => (resolveCheck = resolve)));
    renderGate();

    expect(await screen.findByRole("status")).toHaveTextContent("업데이트를 확인하는 중입니다");
    expect(screen.queryByText("주 화면")).not.toBeInTheDocument();

    resolveCheck(null);

    expect(await screen.findByText("주 화면")).toBeInTheDocument();
    expect(screen.queryByText("업데이트를 확인하는 중입니다")).not.toBeInTheDocument();
    expect(checkMock).toHaveBeenCalledTimes(1);
  });

  it("새 버전이 있으면 묻지 않고 1번만 내려받아 설치하고 주 화면은 표시하지 않는다", async () => {
    mockCommands({ update_enabled: () => true });
    let report: (event: DownloadEvent) => void = () => {};
    const { update, install } = fakeUpdate("0.2.0", (onEvent) => {
      report = onEvent ?? report;
      return new Promise<void>(() => {});
    });
    checkMock.mockResolvedValue(update);
    renderGate();

    expect(await screen.findByRole("status")).toHaveTextContent("새 버전 0.2.0을 설치하는 중입니다");
    act(() => {
      report({ event: "Started", data: { contentLength: 1000 } });
      report({ event: "Progress", data: { chunkLength: 250 } });
    });

    const progress = screen.getByRole("progressbar", { name: "내려받기 진행률" }) as HTMLProgressElement;
    expect(progress.value).toBe(250);
    expect(progress.max).toBe(1000);
    expect(install).toHaveBeenCalledTimes(1);
    expect(checkMock).toHaveBeenCalledTimes(1);
    expect(screen.queryByText("주 화면")).not.toBeInTheDocument();
    expect(screen.queryByRole("button")).not.toBeInTheDocument();
  });

  it("새 버전 확인이 실패하면 오류 없이 주 화면을 표시한다", async () => {
    mockCommands({ update_enabled: () => true });
    checkMock.mockRejectedValue(new Error("Could not fetch a valid release JSON from the remote"));
    renderGate();

    expect(await screen.findByText("주 화면")).toBeInTheDocument();
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
    expect(screen.queryByText(FAILED_NOTICE)).not.toBeInTheDocument();
  });

  it("새 버전 확인이 5초 안에 끝나지 않으면 확인을 포기하고 주 화면을 표시한다", async () => {
    vi.useFakeTimers();
    mockCommands({ update_enabled: () => true });
    checkMock.mockReturnValue(new Promise<Update | null>(() => {}));
    renderGate();

    await act(() => vi.advanceTimersByTimeAsync(0));
    expect(checkMock).toHaveBeenCalledTimes(1);

    await act(() => vi.advanceTimersByTimeAsync(4_999));
    expect(screen.queryByText("주 화면")).not.toBeInTheDocument();

    await act(() => vi.advanceTimersByTimeAsync(1));
    expect(screen.getByText("주 화면")).toBeInTheDocument();
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("5초 제한 뒤에 새 버전 확인 결과가 늦게 와도 설치하지 않고 주 화면을 유지한다", async () => {
    vi.useFakeTimers();
    mockCommands({ update_enabled: () => true });
    let resolveCheck: (value: Update | null) => void = () => {};
    checkMock.mockReturnValue(new Promise((resolve) => (resolveCheck = resolve)));
    const { update, install } = fakeUpdate("0.2.0", () => new Promise<void>(() => {}));
    renderGate();

    await act(() => vi.advanceTimersByTimeAsync(5_000));
    expect(screen.getByText("주 화면")).toBeInTheDocument();

    resolveCheck(update);
    await act(() => vi.advanceTimersByTimeAsync(0));

    expect(install).not.toHaveBeenCalled();
    expect(screen.getByText("주 화면")).toBeInTheDocument();
    expect(screen.queryByRole("status")).not.toBeInTheDocument();
  });

  it("내려받기 또는 설치가 실패하면 주 화면과 알림 1개를 표시하고 알림을 닫을 수 있다", async () => {
    mockCommands({ update_enabled: () => true });
    const { update, install } = fakeUpdate("0.2.0", () => Promise.reject(new Error("signature verification failed")));
    checkMock.mockResolvedValue(update);
    renderGate();

    expect(await screen.findByText("주 화면")).toBeInTheDocument();
    expect(screen.getByRole("alert")).toHaveTextContent(FAILED_NOTICE);
    expect(install).toHaveBeenCalledTimes(1);

    await userEvent.setup().click(screen.getByRole("button", { name: "닫기" }));
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
    expect(screen.getByText("주 화면")).toBeInTheDocument();
  });
});
