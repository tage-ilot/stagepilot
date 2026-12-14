import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { ApiError } from "../api";
import type { AgentProposal, AgentToken } from "../agentAccess";
import { AiRequestsSetupPanel } from "./AiRequestsSetupPanel";
import { ConnectAiSetupPanel } from "./ConnectAiSetupPanel";

const now = Math.floor(Date.now() / 1000);
const token: AgentToken = { id: 1, name: "Claude on my laptop", scopes: ["read", "propose"], created_at: now, last_used_at: null, revoked_at: null, expires_at: null };
const queue = { pending: 1, running: 0, paused: false };
const fakeToken = "spa_" + "C".repeat(43);
const proposal: AgentProposal = {
  id: "preview", digest: "shown-digest", agent_name: token.name, title: "Sunday setup", created_at: now, status: "pending", summary: null,
  reason: '<img onerror="test"> [click](javascript:example) ' + fakeToken + " " + "X".repeat(5000),
  sources: [{ label: "javascript:example", kind: "email", excerpt: "<b>Just words</b>" }],
  steps: [
    { idx: 0, tool: "add_songs_to_propresenter_playlist", status: "pending", why: "", result: null, preview: { summary: "Add three songs", warnings: [], changes: ["Add after Worship"], writes_external: true } },
    { idx: 1, tool: "update_planning_center_song_lengths", status: "pending", why: "", result: null, preview: { summary: "Update lengths", warnings: [], changes: [], writes_external: true } },
  ],
};
const inboxApi = (initial = proposal) => ({
  proposals: vi.fn().mockResolvedValue([initial]), proposal: vi.fn().mockResolvedValue(initial),
  approve: vi.fn().mockResolvedValue(undefined), reject: vi.fn().mockResolvedValue(undefined), undo: vi.fn().mockResolvedValue({ message: "Restored two lengths." }),
});
const open = async () => fireEvent.click(await screen.findByRole("button", { name: "Review Sunday setup" }));
afterEach(() => { vi.restoreAllMocks(); vi.useRealTimers(); });

describe("Connect an AI", () => {
  it("shows the new access code once in the copy box and instructions, then releases it on close", async () => {
    const secret = "test-access-code-never-persisted";
    const api = {
      tokens: vi.fn().mockResolvedValue([token]), audit: vi.fn().mockResolvedValue([]),
      create: vi.fn().mockResolvedValue({ ...token, secret }), revoke: vi.fn(), pause: vi.fn(), bridge: vi.fn(),
    };
    const { container, unmount } = render(<ConnectAiSetupPanel api={api} summary={queue} onChange={vi.fn()} />);
    expect(container.textContent).not.toContain(secret);
    fireEvent.change(screen.getByLabelText("Name"), { target: { value: token.name } });
    fireEvent.click(screen.getByRole("button", { name: "Create access" }));
    expect(await screen.findByLabelText("Access code")).toHaveTextContent(secret);
    expect(api.create).toHaveBeenCalledWith(token.name, "propose");
    expect(container.querySelector("pre")).toHaveTextContent(secret);
    expect(container.querySelector("pre")).toHaveTextContent(window.location.origin);
    expect(JSON.stringify({ ...localStorage, ...sessionStorage })).not.toContain(secret);
    fireEvent.click(screen.getByRole("button", { name: "Hide access code" }));
    expect(container.textContent).not.toContain(secret);
    expect(screen.queryByRole("button", { name: /copy Claude Desktop/i })).not.toBeInTheDocument();
    unmount();
    expect(document.body.textContent).not.toContain(secret);
  });

  it("confirms a removal and pauses via the separate control", async () => {
    const api = {
      tokens: vi.fn().mockResolvedValue([token]), audit: vi.fn().mockResolvedValue([]),
      create: vi.fn(), revoke: vi.fn().mockResolvedValue(undefined), pause: vi.fn().mockResolvedValue(undefined), bridge: vi.fn(),
    };
    render(<ConnectAiSetupPanel api={api} summary={queue} onChange={vi.fn()} />);
    fireEvent.click(await screen.findByRole("button", { name: /Remove access for/ }));
    expect(api.revoke).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "Confirm remove access" }));
    expect(await screen.findByText("Access removed.")).toBeInTheDocument();
    expect(api.revoke).toHaveBeenCalledWith(token.id);
    fireEvent.click(screen.getByRole("switch", { name: "Pause AI actions" }));
    await waitFor(() => expect(api.pause).toHaveBeenCalledWith(true));
  });
});

describe("AI requests", () => {
  it("renders HTML, Markdown and javascript text inertly, bounds it, and hides access codes", async () => {
    const { container } = render(<AiRequestsSetupPanel api={inboxApi()} summary={queue} onClose={vi.fn()} onChange={vi.fn()} />);
    await open();
    const reason = await screen.findByTestId("ai-reason");
    expect(reason).toHaveTextContent('<img onerror="test"> [click](javascript:example)');
    expect(reason).toHaveTextContent("[access code hidden]");
    expect(reason.textContent?.length).toBeLessThanOrEqual(1001);
    expect(container.querySelector("img, a, script, [onerror]")).toBeNull();
    expect(container.textContent).not.toContain(fakeToken);
    expect(screen.getByText("Changes Planning Center.")).toBeInTheDocument();
    expect(screen.getByText(/Keep the ProPresenter screen clear/)).toBeInTheDocument();
  });

  it("keeps one step, approves only the shown digest, and refreshes a changed request after 409", async () => {
    const api = inboxApi();
    api.approve.mockRejectedValue(new ApiError("This request changed. Review it again.", 409));
    render(<AiRequestsSetupPanel api={api} summary={queue} onClose={vi.fn()} onChange={vi.fn()} />);
    await open();
    await screen.findByText("What StagePilot will do");
    fireEvent.click(screen.getByRole("switch", { name: /Leave this one out: Update lengths/ }));
    expect(screen.getByRole("switch", { name: /Leave this one out: Add three songs/ })).toBeDisabled();
    api.proposal.mockResolvedValue({ ...proposal, digest: "different-digest" });
    fireEvent.click(screen.getByRole("button", { name: "Approve" }));
    expect(api.approve).toHaveBeenCalledWith(proposal.id, "shown-digest", [1]);
    expect(await screen.findByRole("alert")).toHaveTextContent("This request changed. Review it again.");
    await waitFor(() => expect(api.proposal).toHaveBeenCalledTimes(2));
    expect(await screen.findByRole("switch", { name: /Leave this one out: Update lengths/ })).not.toBeChecked();
  });

  it("rejects a pending request and shows the result of an undo on a finished request", async () => {
    const first = inboxApi();
    const { unmount } = render(<AiRequestsSetupPanel api={first} summary={queue} onClose={vi.fn()} onChange={vi.fn()} />);
    await open(); fireEvent.click(await screen.findByRole("button", { name: "Not now" }));
    expect(first.reject).toHaveBeenCalledWith(proposal.id);
    unmount();
    const done = { ...proposal, status: "done", steps: [{ ...proposal.steps[1]!, status: "done", result: { undo_available: true } }] };
    const api = inboxApi(done);
    render(<AiRequestsSetupPanel api={api} summary={queue} onClose={vi.fn()} onChange={vi.fn()} />);
    await open(); fireEvent.click(await screen.findByRole("button", { name: "Undo" }));
    expect(await screen.findByText("Restored two lengths.")).toBeInTheDocument();
    expect(api.undo).toHaveBeenCalledWith(proposal.id);
    expect(screen.queryByRole("button", { name: "Undo" })).not.toBeInTheDocument();
  });

  it("polls a running request every two seconds and stops while hidden", async () => {
    const hidden = vi.spyOn(document, "hidden", "get").mockReturnValue(false);
    const running = { ...proposal, status: "running", steps: [{ ...proposal.steps[0]!, status: "running", result: { message: "Adding song 2 of 3" } }] };
    const api = inboxApi(running);
    vi.useFakeTimers();
    await act(async () => { render(<AiRequestsSetupPanel api={api} summary={queue} onClose={vi.fn()} onChange={vi.fn()} />); });
    await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Review Sunday setup" })); });
    await act(async () => {});
    expect(screen.getByText("Adding song 2 of 3")).toBeInTheDocument();
    const calls = api.proposal.mock.calls.length;
    await act(async () => { await vi.advanceTimersByTimeAsync(1999); });
    expect(api.proposal).toHaveBeenCalledTimes(calls);
    await act(async () => { await vi.advanceTimersByTimeAsync(1); });
    expect(api.proposal).toHaveBeenCalledTimes(calls + 1);
    hidden.mockReturnValue(true);
    act(() => document.dispatchEvent(new Event("visibilitychange")));
    await act(async () => { await vi.advanceTimersByTimeAsync(16000); });
    expect(api.proposal).toHaveBeenCalledTimes(calls + 1);
    hidden.mockReturnValue(false);
    await act(async () => document.dispatchEvent(new Event("visibilitychange")));
    expect(api.proposal).toHaveBeenCalledTimes(calls + 2);
  });
});
