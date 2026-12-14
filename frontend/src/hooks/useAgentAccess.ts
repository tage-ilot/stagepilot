import { useCallback, useEffect, useState } from "react";
import { activeAgentTokens, agentText, type AgentSummary } from "../agentAccess";
import { agentAdmin, ApiError } from "../api";

export function agentError(error: unknown, fallback: string): string {
  if (error instanceof ApiError) {
    if (error.status === 401 || error.status === 403) return "Open the StagePilot app or sign in with the dashboard PIN to manage AI access.";
    if (error.status === 409) return agentText(error.message, 400);
  }
  return fallback;
}

// Never overlap reads, poll in the background, or apply a late result from an old view.
export function useVisiblePoll(work: (signal: AbortSignal) => Promise<void>, interval: number | null, revision = 0) {
  useEffect(() => {
    if (interval === null) return;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let controller: AbortController | undefined;
    const stop = () => { clearTimeout(timer); controller?.abort(); };
    const poll = async () => {
      if (document.hidden) return;
      const current = new AbortController();
      controller = current;
      try { await work(current.signal); }
      finally { if (!current.signal.aborted) timer = setTimeout(() => void poll(), interval); }
    };
    const visibility = () => { stop(); if (!document.hidden) void poll(); };
    document.addEventListener("visibilitychange", visibility);
    void poll();
    return () => { stop(); document.removeEventListener("visibilitychange", visibility); };
  }, [work, interval, revision]);
}

export function useAgentOverview(enabled: boolean) {
  const [summary, setSummary] = useState<AgentSummary | null>(null);
  const [active, setActive] = useState(0);
  const [revision, setRevision] = useState(0);
  const refresh = useCallback(() => setRevision((value) => value + 1), []);
  const poll = useCallback(async (signal: AbortSignal) => {
    try {
      const [queue, tokens] = await Promise.all([agentAdmin.summary(signal), agentAdmin.tokens(signal)]);
      if (!signal.aborted) { setSummary(queue); setActive(activeAgentTokens(tokens).length); }
    } catch {
      // Best effort in the header. The opened panel explains when it can't load.
    }
  }, []);
  useVisiblePoll(poll, enabled ? 15000 : null, revision);
  return { summary: enabled ? summary : null, active: enabled ? active : 0, refresh };
}
