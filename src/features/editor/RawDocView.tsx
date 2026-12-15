import { useQueryClient } from "@tanstack/react-query";
import { useId } from "react";
import { useOpenDocChanged } from "@/features/shell/useDocsChanged";
import { readDoc, type DocFile } from "@/lib/ipc";
import { queryKeys } from "@/lib/queryKeys";

export type RawDocViewProps = { path: string; file: DocFile; notice: string; cause?: string | null };

// Why: 앱은 이 파일을 수정하지 않는다. 저장 제어를 등록하지 않으면 flush가 파일에 쓰지 않는다.
export function RawDocView({ path, file, notice, cause }: RawDocViewProps) {
  const noticeId = useId();
  const queryClient = useQueryClient();

  useOpenDocChanged(path, () => {
    const reset = () => queryClient.resetQueries({ queryKey: queryKeys.doc(path), exact: true });
    // Why: 입력이 없는 화면이라 새로 그려도 잃을 것이 없다. 처음부터 다시 그려야 표시 가능 여부를 새 내용으로 다시 판정한다.
    void readDoc(path).then((next) => (next.hash === file.hash ? undefined : reset()), reset);
  });

  return (
    <div className="grid gap-3 px-6 py-4">
      <div id={noticeId} className="grid gap-1 rounded-lg border border-destructive/30 bg-destructive/5 p-3 text-sm">
        <p className="font-medium">{notice}</p>
        {cause && <p className="text-muted-foreground">원인: {cause}</p>}
      </div>
      <pre
        role="textbox"
        aria-label="문서 본문"
        aria-readonly="true"
        aria-multiline="true"
        aria-describedby={noticeId}
        tabIndex={0}
        className="rounded-lg bg-muted p-4 font-mono text-sm whitespace-pre-wrap break-words outline-none focus-visible:ring-2 focus-visible:ring-ring"
      >
        {file.body}
      </pre>
    </div>
  );
}
