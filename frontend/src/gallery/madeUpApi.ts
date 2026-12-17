import { galleryServiceList } from "./servicePlanSample";

/**
 * The gallery has no backend. The only requests its blocks can make are the helper setup boxes asking for their one-time command
 * (and ending it) and the Services page asking for its list of services: they are answered here with a made-up command that goes nowhere. Anything else is a plain 404.
 */
export function installMadeUpApi(): void {
  const real = window.fetch.bind(window);
  window.fetch = async (input, init) => {
    const url = typeof input === "string" ? input : input instanceof URL ? input.href : input.url;
    const path = new URL(url, window.location.href).pathname;
    const json = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status, headers: { "Content-Type": "application/json" } });
    if (path.startsWith("/api/") && path.endsWith("/helper-install")) {
      if ((init?.method ?? "GET") === "DELETE") return json({ ended: true });
      return json({
        command: "curl -fsS http://192.0.2.20:8000/helper/made-up/install.sh | sh", url: "http://192.0.2.20:8000/helper/made-up/install.sh",
        expires_at: new Date(Date.now() + 30 * 60_000).toISOString(), lan_ip: "192.0.2.20", port: 8000, bundled_version: "0.0.0",
      });
    }
    if (path === "/api/v1/planning-center/plans/upcoming") return json(galleryServiceList());
    // Reorder Services: a made-up preview, a made-up confirmation and a made-up restore (nothing is asked of Planning Center).
    if (path === "/api/v1/playback-api/planning-center-order/preview") {
      return json({
        token: "made-up", plan: "Plan: Sunday Morning, Weekend Services, 2026-11-22", moved: 2, message: "", expires_in_seconds: 300,
        note: "3 of the plan's items are in Playback's setlist; the other 1 keep their places.",
        items: [{ id: "a", title: "Welcome", item_type: "item", from: 1, to: 1 }, { id: "b", title: "Holy Forever", item_type: "song", from: 3, to: 2 }, { id: "c", title: "Goodness of God", item_type: "song", from: 2, to: 3 }, { id: "d", title: "Give Thanks", item_type: "song", from: 4, to: 4 }],
      });
    }
    if (path === "/api/v1/playback-api/planning-center-order/confirm") return json({ outcome: "done", message: "Moved 2 items in Planning Center. StagePilot read the plan back in the new order.", moved: 2, order_now: ["a", "b", "c", "d"] });
    if (path === "/api/v1/playback-api/planning-center-order/restore") return json({ results: [{ outcome: "done", message: "Put the old order back in Planning Center (2 items).", moved: 2, order_now: ["a", "c", "b", "d"] }] });
    if (path.startsWith("/api/")) return json({ error: "The section gallery has no backend." }, 404);
    return real(input, init);
  };
}
