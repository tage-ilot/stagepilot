import { apiOrigin } from "./api";

/** Where StagePilot is on this computer or this network (never the Remote Access address). */
export const LOCAL_ORIGIN = new URL(apiOrigin, window.location.href).origin;
/** The address the recipes and the prompt use while Remote Access is off. */
export const LOCAL_MCP_ADDRESS = LOCAL_ORIGIN + "/mcp";
