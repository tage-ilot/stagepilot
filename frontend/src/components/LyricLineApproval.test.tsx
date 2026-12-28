import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { expect, it, vi } from "vitest";

import type { AgentProposal, AgentProposalRow } from "../agentAccess";
import { LyricLineApproval } from "./LyricLineApproval";

it("shows the exact lyric choice and approves only the reviewed digest, never a different or mixed step", async () => {
  const view: AgentProposal = {
    id: "lyric", agent_name: "Test agent", title: "Untrusted title", status: "pending", created_at: 1,
    digest: "reviewed-digest", summary: null, reason: "test", sources: [],
    steps: [{ idx: 0, tool: "set_auto_presenter", args: { lyric_lines_per_slide: 1 }, status: "pending", why: "test", preview: { summary: "test", changes: [], warnings: [], writes_external: false }, result: null }],
  };
  const names = ["lyric", "mixed", "unrelated"];
  const api = {
    proposals: vi.fn(async () => names.map((id): AgentProposalRow => ({ id, agent_name: view.agent_name, title: view.title, status: "pending", created_at: 1, steps: 1, summary: null }))),
    proposal: vi.fn(async (id: string): Promise<AgentProposal> => ({ ...view, id, steps: id === "lyric" ? view.steps : [{ ...view.steps[0]!, args: id === "mixed" ? { lyric_lines_per_slide: 1, enabled: true } : { enabled: false } }] })),
    approve: vi.fn().mockResolvedValue(undefined), reject: vi.fn().mockResolvedValue(undefined),
  };
  render(<LyricLineApproval api={api} />);
  const user = userEvent.setup();
  expect(api.proposals).not.toHaveBeenCalled();
  await user.click(screen.getByRole("button", { name: "Review lyric line changes" }));
  expect(await screen.findByText("Test agent suggests: 1 line per slide")).toBeInTheDocument();
  expect(screen.queryByText("Untrusted title")).toBeNull();
  expect(api.approve).not.toHaveBeenCalled();
  await user.click(screen.getByRole("button", { name: "Approve this change" }));
  expect(api.approve).toHaveBeenCalledExactlyOnceWith("lyric", "reviewed-digest", []);
  expect(screen.queryByRole("button", { name: "Approve this change" })).toBeNull();
});
