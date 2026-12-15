import { agentText } from "../agentAccess";
import { ApiError } from "../api";

export function agentError(error: unknown, fallback: string): string {
  if (error instanceof ApiError) {
    if (error.status === 401 || error.status === 403) return "Open the StagePilot app or sign in with the dashboard PIN to manage AI access.";
    if (error.status === 409) return agentText(error.message, 400);
  }
  return fallback;
}
