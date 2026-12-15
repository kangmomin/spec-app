import { emit } from "@tauri-apps/api/event";
import { act, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";
import { SYNC_NOTICE_EVENT, SYNC_STATUS_EVENT, type SyncNotice, type SyncState, type SyncStatus } from "@/lib/ipc";
import { callsOf, mockCommands } from "@/test/ipcMock";
import { renderWithClient } from "@/test/render";
import { Presence } from "./Presence";
import { SyncNotices } from "./SyncNotices";
import { SyncSwitch } from "./SyncSwitch";

const OFFLINE_ALERT = "서버에 연결할 수 없습니다. 내 PC에 저장합니다";

function status(state: SyncState, pendingPaths: string[] = []): SyncStatus {
  return { enabled: state !== "off", state, pendingPaths };
}

function renderSwitch(initial: SyncStatus | null) {
  const world = { status: initial };
  const ipc = mockCommands(
    {
      get_sync_status: () => world.status,
      set_sync: ({ enabled }) => {
        world.status = status(enabled ? "connecting" : "off");
        return null;
      },
    },
    { events: true },
  );
  const user = userEvent.setup();
  renderWithClient(<SyncSwitch />);
  return { ...ipc, user, world };
}

async function emitStatus(world: { status: SyncStatus | null }, next: SyncStatus) {
  world.status = next;
  await act(async () => {
    await emit(SYNC_STATUS_EVENT, next);
  });
}

function alertsWith(text: string): HTMLElement[] {
  return screen.queryAllByRole("alert").filter((el) => el.textContent?.includes(text));
}

describe("SyncSwitch", () => {
  it("ct10 켜짐이면 role=switch, 이름 sync, aria-checked=true와 '● sync 켜짐'을 보인다", async () => {
    renderSwitch(status("on"));

    const toggle = await screen.findByRole("switch", { name: "sync" });
    expect(toggle).toHaveAttribute("aria-checked", "true");
    expect(screen.getByText("● sync 켜짐")).toBeInTheDocument();
  });

  it("ct10 꺼짐이면 aria-checked=false와 '○ sync 꺼짐'을 보인다", async () => {
    renderSwitch(status("off"));

    const toggle = await screen.findByRole("switch", { name: "sync" });
    expect(toggle).toHaveAttribute("aria-checked", "false");
    expect(screen.getByText("○ sync 꺼짐")).toBeInTheDocument();
  });

  it("ct10 스위치를 누르면 set_sync로 끄고 켠다", async () => {
    const { user, calls } = renderSwitch(status("on"));

    await user.click(await screen.findByRole("switch", { name: "sync" }));

    await waitFor(() => expect(callsOf(calls, "set_sync")).toEqual([{ cmd: "set_sync", args: { enabled: false } }]));
    await waitFor(() => expect(screen.getByRole("switch", { name: "sync" })).toHaveAttribute("aria-checked", "false"));
  });

  it.each([
    ["connecting", "연결 중입니다"],
    ["signedOut", "서버에 로그인하십시오"],
    ["revoked", "이 프로젝트의 권한이 없습니다"],
  ] as const)("ct10 상태 %s 이면 '%s'를 보인다", async (state, text) => {
    renderSwitch(status(state));

    await screen.findByRole("switch", { name: "sync" });
    expect(screen.getByText(text)).toBeInTheDocument();
  });

  it("ct10 연결 중 문구는 role=status 안에 있다", async () => {
    renderSwitch(status("connecting"));

    await screen.findByRole("switch", { name: "sync" });
    expect(screen.queryAllByRole("status").some((el) => el.textContent?.includes("연결 중입니다"))).toBe(true);
  });

  it("ct10 연결된 프로젝트가 아니면(null) 스위치를 그리지 않는다", async () => {
    renderSwitch(null);

    await act(() => new Promise((resolve) => setTimeout(resolve, 50)));
    expect(screen.queryByRole("switch")).not.toBeInTheDocument();
  });

  it.each(["offline", "disabled"] as const)("ct10 on → %s 로 바뀔 때만 1번 경고한다", async (next) => {
    const { world } = renderSwitch(status("on"));
    await screen.findByRole("switch", { name: "sync" });
    expect(alertsWith(OFFLINE_ALERT)).toHaveLength(0);

    await emitStatus(world, status(next));
    await waitFor(() => expect(alertsWith(OFFLINE_ALERT)).toHaveLength(1));

    await emitStatus(world, status(next, ["결제/환불.md"]));
    await act(() => new Promise((resolve) => setTimeout(resolve, 50)));
    expect(alertsWith(OFFLINE_ALERT)).toHaveLength(1);
  });

  it("ct10 처음부터 offline이면 바뀐 것이 아니므로 경고하지 않는다", async () => {
    renderSwitch(status("offline"));

    await screen.findByRole("switch", { name: "sync" });
    await act(() => new Promise((resolve) => setTimeout(resolve, 50)));
    expect(alertsWith(OFFLINE_ALERT)).toHaveLength(0);
  });
});

describe("Presence", () => {
  it("ct10 '함께 보는 사람: 이름…'을 live region이 아닌 곳에 보인다", () => {
    renderWithClient(
      <Presence
        users={[
          { id: "u_1", name: "김기획" },
          { id: "u_2", name: "이개발" },
        ]}
      />,
    );

    const names = screen.getByText(/^함께 보는 사람: /);
    expect(names).toHaveTextContent("김기획");
    expect(names).toHaveTextContent("이개발");
    expect(names.closest('[role="status"], [role="alert"], [aria-live]')).toBeNull();
  });

  it("ct10 다른 사람이 없으면 아무것도 보이지 않는다", () => {
    renderWithClient(<Presence users={[]} />);

    expect(screen.queryByText(/함께 보는 사람/)).not.toBeInTheDocument();
  });
});

describe("SyncNotices", () => {
  function renderNotices() {
    mockCommands({}, { events: true });
    renderWithClient(<SyncNotices />);
  }

  async function notice(payload: SyncNotice) {
    await act(async () => {
      await emit(SYNC_NOTICE_EVENT, payload);
    });
  }

  function statusText(text: string) {
    return waitFor(() => expect(screen.queryAllByRole("status").some((el) => el.textContent?.includes(text))).toBe(true));
  }

  it.each([
    [{ kind: "merged", count: 1 }, "다른 사람의 변경이 합쳐졌습니다"],
    [{ kind: "removed", reason: "revoked", count: 3 }, "권한이 없어져 문서 3개를 내 PC에서 지웠습니다"],
    [{ kind: "removed", reason: "deleted", count: 2 }, "다른 사람이 문서 2개를 지웠습니다"],
    [
      { kind: "backedUp", count: 1, dir: ".spec/sync/backup/20261216T101500" },
      "내 PC에서 고친 내용을 .spec/sync/backup/20261216T101500에 남겼습니다",
    ],
  ] as [SyncNotice, string][])("ct10 sync-notice %j → role=status '%s'", async (payload, text) => {
    renderNotices();
    await act(() => new Promise((resolve) => setTimeout(resolve, 10)));

    await notice(payload);

    await statusText(text);
  });
});
