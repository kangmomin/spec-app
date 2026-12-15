import { open } from "@tauri-apps/plugin-dialog";
import { useId } from "react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";

type FolderPathFieldProps = {
  value: string;
  onChange: (value: string) => void;
  error?: string | null;
  /** Why: 작업 중에는 값을 바꾸지 못하게 한다. disabled 대신 써서 키보드 포커스를 잃지 않는다 */
  busy?: boolean;
};

export function FolderPathField({ value, onChange, error, busy = false }: FolderPathFieldProps) {
  const id = useId();
  const errorId = `${id}-error`;

  async function browse() {
    if (busy) return;
    try {
      const selected = await open({ directory: true, multiple: false });
      if (typeof selected === "string") onChange(selected);
    } catch {
      // Why: 폴더 선택 창을 열지 못해도 입력란에 경로를 직접 쓸 수 있다.
    }
  }

  return (
    <div className="grid gap-2">
      <Label htmlFor={id}>폴더 경로</Label>
      <div className="flex gap-2">
        <Input
          id={id}
          value={value}
          onChange={(e) => onChange(e.target.value)}
          readOnly={busy}
          autoComplete="off"
          spellCheck={false}
          aria-invalid={error ? true : undefined}
          aria-describedby={error ? errorId : undefined}
        />
        <Button type="button" variant="outline" aria-disabled={busy || undefined} onClick={() => void browse()}>
          찾아보기
        </Button>
      </div>
      {error && (
        <p id={errorId} role="alert" className="text-sm text-destructive">
          {error}
        </p>
      )}
    </div>
  );
}
