import { open } from "@tauri-apps/plugin-dialog";
import { useId } from "react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";

type FolderPathFieldProps = {
  value: string;
  onChange: (value: string) => void;
  error?: string | null;
};

export function FolderPathField({ value, onChange, error }: FolderPathFieldProps) {
  const id = useId();
  const errorId = `${id}-error`;

  async function browse() {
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
          autoComplete="off"
          spellCheck={false}
          aria-invalid={error ? true : undefined}
          aria-describedby={error ? errorId : undefined}
        />
        <Button type="button" variant="outline" onClick={() => void browse()}>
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
