import { emit } from "@tauri-apps/api/event";
import { act, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";
import type { DocsChangedPayload } from "@/lib/ipc";
import { mockCommands, serverHandlers } from "@/test/ipcMock";
import { renderWithClient } from "@/test/render";
import { CurrentDocProvider, useCurrentDoc } from "./CurrentDocContext";
import { movedPath } from "./movedPath";
import { DOCS_CHANGED_EVENT, useDocsChanged } from "./useDocsChanged";

describe("movedPath", () => {
  it("교환 이동은 옮기기 전 경로로 1번만 대어 본다", () => {
    const swap = [
      { from: "f1/a.md", to: "f2/a.md" },
      { from: "f2/a.md", to: "f1/a.md" },
    ];
    expect(movedPath("f1/a.md", swap)).toBe("f2/a.md");
    expect(movedPath("f2/a.md", swap)).toBe("f1/a.md");
  });

  it("연쇄 이동(a→b, b→c)에서 a는 b로만 간다", () => {
    const chain = [
      { from: "b.md", to: "c.md" },
      { from: "a.md", to: "b.md" },
    ];
    expect(movedPath("a.md", chain)).toBe("b.md");
  });

  it("폴더 이동은 아래 경로를 따라 바꾸고, 관계없는 경로는 그대로 둔다", () => {
    expect(movedPath("old/sub/x.md", [{ from: "old", to: "new" }])).toBe("new/sub/x.md");
    expect(movedPath("other.md", [{ from: "old", to: "new" }])).toBe("other.md");
  });
});

function Shell() {
  useDocsChanged();
  const { path, openDoc } = useCurrentDoc();
  return (
    <>
      <button type="button" onClick={() => void openDoc("f1/a.md", "SP-1")}>
        열기
      </button>
      <p>열린 경로: {path ?? "없음"}</p>
    </>
  );
}

describe("docs-changed 이동 반영", () => {
  it("다른 사람이 두 문서를 맞바꾸면 열린 문서는 자기 새 경로로 간다", async () => {
    mockCommands(
      { ...serverHandlers(), get_tree: () => [], get_status: () => ({ changedDocs: [], hasChanges: false }) },
      { events: true },
    );
    const user = userEvent.setup();
    renderWithClient(
      <CurrentDocProvider>
        <Shell />
      </CurrentDocProvider>,
    );
    await user.click(screen.getByRole("button", { name: "열기" }));
    await screen.findByText("열린 경로: f1/a.md");
    await act(() => new Promise((resolve) => setTimeout(resolve, 20)));

    const payload: DocsChangedPayload = {
      paths: ["f1/a.md", "f2/a.md"],
      moves: [
        { from: "f1/a.md", to: "f2/a.md" },
        { from: "f2/a.md", to: "f1/a.md" },
      ],
    };
    await act(async () => {
      await emit(DOCS_CHANGED_EVENT, payload);
    });

    await waitFor(() => expect(screen.getByText("열린 경로: f2/a.md")).toBeInTheDocument());
  });
});
