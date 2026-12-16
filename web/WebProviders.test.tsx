import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { createQueryClient } from "@/lib/queryClient";
import { WebProviders } from "./WebProviders";

describe("WebProviders", () => {
  it("목록 상자를 열어도 <style>을 넣지 않는다(서버 CSP가 막음)", async () => {
    const user = userEvent.setup();
    render(
      <WebProviders client={createQueryClient()}>
        <Select defaultValue="draft">
          <SelectTrigger aria-label="상태">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value="draft">초안</SelectItem>
            <SelectItem value="review">검토</SelectItem>
          </SelectContent>
        </Select>
      </WebProviders>,
    );
    await user.click(screen.getByRole("combobox", { name: "상태" }));
    expect(await screen.findByRole("option", { name: "검토" })).toBeInTheDocument();
    expect(document.querySelectorAll("style")).toHaveLength(0);
  });
});
