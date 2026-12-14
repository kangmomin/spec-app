import { useId } from "react";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";

type AuthorFieldsProps = {
  name: string;
  email: string;
  onNameChange: (value: string) => void;
  onEmailChange: (value: string) => void;
  errorId?: string;
};

export function AuthorFields({ name, email, onNameChange, onEmailChange, errorId }: AuthorFieldsProps) {
  const id = useId();
  const invalid = errorId ? true : undefined;

  return (
    <>
      <div className="grid gap-2">
        <Label htmlFor={`${id}-name`}>작성자 이름</Label>
        <Input
          id={`${id}-name`}
          value={name}
          onChange={(e) => onNameChange(e.target.value)}
          autoComplete="name"
          aria-invalid={invalid}
          aria-describedby={errorId}
        />
      </div>
      <div className="grid gap-2">
        <Label htmlFor={`${id}-email`}>작성자 이메일</Label>
        <Input
          id={`${id}-email`}
          value={email}
          onChange={(e) => onEmailChange(e.target.value)}
          inputMode="email"
          autoComplete="email"
          spellCheck={false}
          aria-invalid={invalid}
          aria-describedby={errorId}
        />
      </div>
    </>
  );
}
