import { useEffect, useId, useRef, useState } from "react";
import { Button } from "@/components/ui/button";
import { Label } from "@/components/ui/label";
import { Textarea } from "@/components/ui/textarea";

// Why: 값 칸이 여러 개면 첫 칸만 포커스를 받아야 화면 읽기 프로그램이 위에서부터 읽는다.
type SecretFieldProps = { label: string; text: string; autoFocus?: boolean };

/** Why: 지금 1번만 보이는 값(연결 문자열, 링크 주소)을 보이고 복사한다. 앱과 웹이 같이 쓴다 */
export function SecretField({ label, text, autoFocus = true }: SecretFieldProps) {
  const id = useId();
  const fieldRef = useRef<HTMLTextAreaElement>(null);
  const [copied, setCopied] = useState<"done" | "failed" | null>(null);

  // Why: 만들기 버튼이 사라져 포커스를 잃는다. 값 칸으로 옮겨서 화면 읽기 프로그램이 바로 읽게 한다.
  useEffect(() => {
    if (autoFocus) fieldRef.current?.focus();
  }, [autoFocus]);

  async function copy() {
    setCopied(null);
    try {
      await navigator.clipboard.writeText(text);
      setCopied("done");
    } catch {
      setCopied("failed");
    }
  }

  return (
    <div role="group" aria-labelledby={`${id}-label`} className="grid gap-1.5">
      <Label id={`${id}-label`} htmlFor={id}>
        {label}
      </Label>
      <div className="flex items-start gap-2">
        <Textarea
          ref={fieldRef}
          id={id}
          value={text}
          readOnly
          rows={3}
          spellCheck={false}
          autoComplete="off"
          onFocus={(e) => e.currentTarget.select()}
          className="min-w-0 flex-1 resize-none font-mono break-all"
        />
        {/* Why: 칸마다 같은 `복사` 이름이다. 어느 칸을 복사하는지 칸 이름으로 설명한다. */}
        <Button type="button" variant="outline" aria-describedby={`${id}-label`} onClick={() => void copy()}>
          복사
        </Button>
      </div>
      <p role="status" className="min-h-5 text-sm text-muted-foreground">
        {copied === "done" ? "복사했습니다" : copied === "failed" ? "복사하지 못했습니다" : ""}
      </p>
    </div>
  );
}
