/**
 * The agent-admin requests a signed-in remote Operator may make from the phone. ONE list, mirrored by the
 * server's `remote_admin_allowed` (crates/stagepilot-server/src/agent_routes.rs): keep the two in step.
 * `request()` in api.ts refuses anything else in remote mode before it leaves the browser, and a test
 * mounts every remote-mode component and checks that nothing outside this list is asked for.
 */
export const AGENT_ADMIN_PREFIX = "/api/v1/agent-admin/";

const HEX32 = /^[0-9a-f]{32}$/;
const DIGITS = /^[0-9]{1,18}$/;

type Rule = readonly [method: string, shape: readonly (string | RegExp)[]];

export const REMOTE_ADMIN_ALLOWED: readonly Rule[] = [
  ["GET", ["proposals"]],
  ["GET", ["proposals", "summary"]],
  ["GET", ["tokens"]],
  ["GET", ["proposals", HEX32]],
  ["POST", ["proposals", HEX32, /^(approve|reject|undo)$/]],
  ["POST", ["pause"]],
  ["DELETE", ["tokens", DIGITS]],
  ["GET", ["oauth", "requests", HEX32]],
  ["POST", ["oauth", "requests", HEX32, "decision"]],
];

/** May a remote Operator make this request? `path` is the request path, with or without a query. */
export function remoteAdminAllowed(method: string, path: string): boolean {
  if (!path.startsWith(AGENT_ADMIN_PREFIX)) return false;
  const bare = path.slice(AGENT_ADMIN_PREFIX.length).split("?")[0] ?? "";
  const parts = bare.split("/");
  const wanted = method.toUpperCase();
  return REMOTE_ADMIN_ALLOWED.some(([verb, shape]) =>
    verb === wanted && shape.length === parts.length
    && shape.every((want, i) => typeof want === "string" ? want === parts[i] : want.test(parts[i] ?? "")));
}

/** The one plain line shown where the phone cannot do what the computer can. */
export const OPEN_ON_COMPUTER = "Open StagePilot on your computer to change this.";
