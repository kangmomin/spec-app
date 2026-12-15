import { useEditorState, type Editor } from "@tiptap/react";
import {
  Heading1Icon,
  Heading2Icon,
  LinkIcon,
  ListIcon,
  ListOrderedIcon,
  ListTodoIcon,
  SquareCodeIcon,
  TableIcon,
  TextQuoteIcon,
  type LucideIcon,
} from "lucide-react";
import { useId, useState, type FormEvent } from "react";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogClose,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";

type Tool = {
  label: string;
  icon: LucideIcon;
  pressed?: boolean;
  disabled?: boolean;
  describedBy?: string;
  opensDialog?: boolean;
  run: () => void;
};

type EditorToolbarProps = {
  editor: Editor;
  disabled: boolean;
  describedBy?: string;
};

export function EditorToolbar({ editor, disabled, describedBy: groupDescribedBy }: EditorToolbarProps) {
  const [linkOpen, setLinkOpen] = useState(false);
  const tableReasonId = useId();
  const active = useEditorState({
    editor,
    selector: ({ editor: e }) => ({
      h1: e.isActive("heading", { level: 1 }),
      h2: e.isActive("heading", { level: 2 }),
      bulletList: e.isActive("bulletList"),
      orderedList: e.isActive("orderedList"),
      taskList: e.isActive("taskList"),
      table: e.isActive("table"),
      codeBlock: e.isActive("codeBlock"),
      blockquote: e.isActive("blockquote"),
    }),
  });

  const tools: Tool[] = [
    {
      label: "제목 1",
      icon: Heading1Icon,
      pressed: active.h1,
      run: () => editor.chain().focus().toggleHeading({ level: 1 }).run(),
    },
    {
      label: "제목 2",
      icon: Heading2Icon,
      pressed: active.h2,
      run: () => editor.chain().focus().toggleHeading({ level: 2 }).run(),
    },
    {
      label: "글머리 목록",
      icon: ListIcon,
      pressed: active.bulletList,
      run: () => editor.chain().focus().toggleBulletList().run(),
    },
    {
      label: "번호 목록",
      icon: ListOrderedIcon,
      pressed: active.orderedList,
      run: () => editor.chain().focus().toggleOrderedList().run(),
    },
    {
      label: "체크 목록",
      icon: ListTodoIcon,
      pressed: active.taskList,
      run: () => editor.chain().focus().toggleTaskList().run(),
    },
    {
      label: "표 넣기",
      icon: TableIcon,
      // Why: 표 안에는 표를 넣을 수 없다(Markdown 표는 중첩이 없다).
      disabled: active.table,
      describedBy: active.table ? tableReasonId : undefined,
      run: () => editor.chain().focus().insertTable({ rows: 3, cols: 2, withHeaderRow: true }).run(),
    },
    {
      label: "코드 블록",
      icon: SquareCodeIcon,
      pressed: active.codeBlock,
      run: () => editor.chain().focus().toggleCodeBlock().run(),
    },
    {
      label: "인용",
      icon: TextQuoteIcon,
      pressed: active.blockquote,
      run: () => editor.chain().focus().toggleBlockquote().run(),
    },
    { label: "링크", icon: LinkIcon, opensDialog: true, run: () => setLinkOpen(true) },
  ];

  return (
    <div role="group" aria-label="편집 도구" aria-describedby={groupDescribedBy} className="flex flex-wrap items-center gap-0.5 border-y px-5 py-1">
      {tools.map(({ label, icon: Icon, pressed, disabled: toolDisabled, describedBy, opensDialog, run }) => (
        <Button
          key={label}
          type="button"
          variant="ghost"
          size="icon-sm"
          aria-label={label}
          title={label}
          aria-pressed={pressed}
          aria-haspopup={opensDialog ? "dialog" : undefined}
          aria-describedby={describedBy}
          disabled={disabled || toolDisabled}
          className="aria-pressed:bg-primary aria-pressed:text-primary-foreground"
          onClick={run}
        >
          <Icon aria-hidden />
        </Button>
      ))}
      {active.table && (
        <span id={tableReasonId} className="ml-2 text-xs text-muted-foreground">
          표 안에는 표를 넣을 수 없습니다
        </span>
      )}
      <LinkDialog editor={editor} open={linkOpen} onOpenChange={setLinkOpen} />
    </div>
  );
}

type LinkDialogProps = { editor: Editor; open: boolean; onOpenChange: (open: boolean) => void };

function LinkDialog({ editor, open, onOpenChange }: LinkDialogProps) {
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      {/* Why: 닫은 뒤 포커스가 도구 버튼으로 가면 이어서 입력할 수 없다. */}
      <DialogContent showCloseButton={false} finalFocus={() => editor.view.dom}>
        <DialogHeader>
          <DialogTitle>링크</DialogTitle>
          <DialogDescription>링크 주소를 입력하십시오. 비우고 적용하면 링크를 지웁니다.</DialogDescription>
        </DialogHeader>
        <LinkForm editor={editor} onDone={() => onOpenChange(false)} />
      </DialogContent>
    </Dialog>
  );
}

function LinkForm({ editor, onDone }: { editor: Editor; onDone: () => void }) {
  const id = useId();
  const errorId = `${id}-error`;
  const [href, setHref] = useState(() => (editor.getAttributes("link").href as string | undefined) ?? "");
  const [error, setError] = useState<string | null>(null);

  function submit(event: FormEvent) {
    event.preventDefault();
    const value = href.trim();
    if (!value) {
      editor.chain().focus().extendMarkRange("link").unsetLink().run();
      onDone();
      return;
    }
    // Why: 링크 확장이 허용하지 않는 주소(javascript: 등)는 setLink가 거부한다.
    if (!editor.can().setLink({ href: value })) {
      setError("쓸 수 없는 링크 주소입니다");
      return;
    }
    if (editor.state.selection.empty && !editor.isActive("link")) {
      editor
        .chain()
        .focus()
        .insertContent({ type: "text", text: value, marks: [{ type: "link", attrs: { href: value } }] })
        .run();
    } else {
      editor.chain().focus().extendMarkRange("link").setLink({ href: value }).run();
    }
    onDone();
  }

  return (
    <form className="grid gap-4" onSubmit={submit}>
      <div className="grid gap-2">
        <Label htmlFor={id}>링크 주소</Label>
        <Input
          id={id}
          value={href}
          onChange={(e) => {
            setHref(e.target.value);
            setError(null);
          }}
          placeholder="https://"
          autoComplete="off"
          spellCheck={false}
          aria-invalid={error ? true : undefined}
          aria-describedby={error ? errorId : undefined}
        />
        {error && (
          <p id={errorId} role="alert" className="text-sm text-destructive">
            {error}
          </p>
        )}
      </div>
      <DialogFooter>
        <DialogClose render={<Button type="button" variant="outline" />}>취소</DialogClose>
        <Button type="submit">적용</Button>
      </DialogFooter>
    </form>
  );
}
