import { act, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { useState } from "react";
import { describe, expect, it, vi } from "vitest";
import type { DocMeta, DocStatus, ProjectInfo, TreeNode } from "@/lib/ipc";
import { callsOf, mockCommands, serverHandlers } from "@/test/ipcMock";
import { renderWithClient } from "@/test/render";
import { PropertiesPanel } from "./PropertiesPanel";

const project: ProjectInfo = { path: "C:\\specs\\naesin", name: "내신인강", prefix: "NSI", docsRoot: "docs" };

const meta: DocMeta = {
  id: "ENR-001",
  title: "수강권 관리 정책",
  status: "review",
  version: "v1.1.0",
  features: ["결제", "강의", "알림"],
  related: ["PAY-001", "LEC-002"],
  qa: ["TC-021", "TC-022"],
};

function docNode(path: string, id: string, title: string): TreeNode {
  const name = path.split("/").pop() ?? path;
  return { kind: "doc", name, path, prefix: null, id, title, metaError: false, children: null };
}

function folderNode(path: string, prefix: string, children: TreeNode[]): TreeNode {
  return { kind: "folder", name: path, path, prefix, id: null, title: null, metaError: false, children };
}

const tree: TreeNode[] = [
  folderNode("결제", "PAY", [docNode("결제/환불.md", "PAY-001", "환불")]),
  folderNode("강의", "LEC", [docNode("강의/강의 목록.md", "LEC-002", "강의 목록")]),
  folderNode("수강", "ENR", [docNode("수강/수강권 관리 정책.md", "ENR-001", "수강권 관리 정책")]),
];

// 부모(편집기)처럼 onChange로 받은 값을 다시 props로 넘긴다.
function Harness({ initial, onChange }: { initial: DocMeta; onChange: (meta: DocMeta) => void }) {
  const [value, setValue] = useState(initial);
  return (
    <PropertiesPanel
      meta={value}
      onChange={(next) => {
        onChange(next);
        setValue(next);
      }}
    />
  );
}

function renderPanel(initial: DocMeta = meta) {
  const ipc = mockCommands({
    ...serverHandlers(),
    get_project: () => project,
    get_tree: () => tree,
    get_status: () => ({ changedDocs: [], hasChanges: false }),
  });
  const onChange = vi.fn<(meta: DocMeta) => void>();
  const user = userEvent.setup();
  renderWithClient(<Harness initial={initial} onChange={onChange} />);
  return { ...ipc, onChange, user };
}

describe("PropertiesPanel", () => {
  it("AC-06 문서 ID(표시만)와 상태, 적용 버전, 관련 기능, 관련 문서, 관련 QA 6개를 표시한다", async () => {
    renderPanel();

    expect(await screen.findByText("문서 ID")).toBeInTheDocument();
    expect(screen.getByText("ENR-001")).toBeInTheDocument();
    expect(screen.getByRole("combobox", { name: "상태" })).toHaveTextContent("검토 중");
    expect(screen.getByRole("textbox", { name: "적용 버전" })).toHaveValue("v1.1.0");
    expect(screen.getByRole("textbox", { name: "관련 기능" })).toHaveValue("결제, 강의, 알림");
    expect(screen.getByRole("textbox", { name: "관련 문서" })).toHaveValue("PAY-001, LEC-002");
    expect(screen.getByRole("textbox", { name: "관련 QA" })).toHaveValue("TC-021, TC-022");
  });

  it("AC-06 적용 버전과 목록 값을 바꾸면 바뀐 meta를 onChange로 알린다", async () => {
    const { user, onChange } = renderPanel();

    const version = await screen.findByRole("textbox", { name: "적용 버전" });
    await user.clear(version);
    await user.type(version, "v1.2.0");
    await user.tab();
    const features = screen.getByRole("textbox", { name: "관련 기능" });
    await user.clear(features);
    await user.type(features, "결제, 강의");
    await user.tab();
    const qa = screen.getByRole("textbox", { name: "관련 QA" });
    await user.clear(qa);
    await user.type(qa, "TC-030");
    await user.tab();

    expect(onChange.mock.lastCall?.[0]).toEqual({
      ...meta,
      version: "v1.2.0",
      features: ["결제", "강의"],
      qa: ["TC-030"],
    });
  });

  it.each<{ from: DocStatus; label: string; to: DocStatus }>([
    { from: "approved", label: "초안", to: "draft" },
    { from: "draft", label: "확정", to: "approved" },
    { from: "approved", label: "미확정", to: "undecided" },
    { from: "undecided", label: "검토 중", to: "review" },
  ])("AC-06 상태를 $from 에서 $label(으)로 바꿀 수 있다", async ({ from, label, to }) => {
    const { user, onChange } = renderPanel({ ...meta, status: from });

    await user.click(await screen.findByRole("combobox", { name: "상태" }));
    const options = await screen.findAllByRole("option");
    expect(options.map((o) => o.textContent?.trim())).toEqual(["초안", "검토 중", "확정", "미확정"]);
    await user.click(screen.getByRole("option", { name: label }));

    expect(onChange.mock.lastCall?.[0]).toEqual({ ...meta, status: to });
    await waitFor(() => expect(screen.getByRole("combobox", { name: "상태" })).toHaveTextContent(label));
  });

  it("EC-18 관련 문서에 없는 ID를 넣으면 경고를 표시하고 값은 저장한다", async () => {
    const { user, onChange } = renderPanel({ ...meta, related: ["PAY-001"] });

    const related = await screen.findByRole("textbox", { name: "관련 문서" });
    await user.clear(related);
    await user.type(related, "PAY-001, PAY-999");
    await user.tab();

    expect(await screen.findByText("없는 문서 ID입니다")).toBeInTheDocument();
    expect(onChange.mock.lastCall?.[0]).toEqual({ ...meta, related: ["PAY-001", "PAY-999"] });

    await user.clear(related);
    await user.type(related, "PAY-001");
    await user.tab();
    await waitFor(() => expect(screen.queryByText("없는 문서 ID입니다")).not.toBeInTheDocument());
  });

  it("EC-20 패널을 처음 표시할 때 값을 바꾸어 알리지 않는다(write_doc 0회)", async () => {
    const { onChange, calls } = renderPanel();

    expect(await screen.findByRole("textbox", { name: "적용 버전" })).toHaveValue("v1.1.0");
    // 트리 조회 등 비동기 초기화가 끝날 시간을 준다.
    await act(() => new Promise((resolve) => setTimeout(resolve, 100)));

    for (const [reported] of onChange.mock.calls) expect(reported).toEqual(meta);
    expect(callsOf(calls, "write_doc")).toHaveLength(0);
  });
});
