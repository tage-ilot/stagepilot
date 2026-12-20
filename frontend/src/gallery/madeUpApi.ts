import { playbackOf } from "./fixtures";
import { galleryServiceList } from "./servicePlanSample";

const READY_STATUS = { song_order: [101, 102, 103, 104], song_lengths: [312, 251, null, 190], song_count: 4, plan_song_count: 4, captured_at: "2026-11-22T07:30:00Z", planning_center_connected: true, planning_center_update_service_type_id: "42" };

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
    // The two buttons of a helper link. The Library Link restarts, the ProPresenter Link refuses, the Lightkey helper never answers (so the button stays at Restarting\u2026),
    // and an update asked for again is not sent while something is going on.
    if (path === "/api/v1/playback-library/helper/restart") {
      return json({ link: "library_link", restarted: true, back: true, back_after_s: 3, version: "0.6.2", uptime_s: 2, open_files: 31, message: "x", tell_the_user: "The Library Link restarted and answers again after about 3 seconds (version 0.6.2)." });
    }
    if (path === "/api/v1/propresenter-link/helper/restart") return json({ detail: "The ProPresenter Link did not accept the restart (500)." }, 409);
    if (path === "/api/v1/lights/lightkey/helper/restart") return new Promise<Response>(() => undefined);
    if (path === "/api/v1/playback-library/helper/update") {
      return json({ link: "library_link", result: "not_updated", reason: "x", message: "x", tell_the_user: "Not now: a song is playing. Wait until it has finished, then ask again." });
    }
    if (path === "/api/v1/planning-center/plans/upcoming") return json(galleryServiceList());
    // Update Services: made-up song times, and the made-up order of the same plan. The order answers follow the plan's id (the sample names it).
    const lengthsBase = "/api/v1/playback-api/planning-center-lengths";
    const lengthsStatus = (message: string, undo: boolean) => playbackOf({ ...READY_STATUS, planning_center_undo_available: undo, planning_center_lengths: { status: "done", message, items: [], reload: "verified" } });
    if (path === `${lengthsBase}/preview`) {
      return json({
        token: "made-up-lengths", category: "Weekend Services", plan_title: "Sunday Morning", plan_date: "2026-11-22", message: "",
        items: [
          { item_id: "b", title: "Holy Forever", old_length: 312, new_length: 338, status: "updated", reason: null },
          { item_id: "c", title: "Goodness of God", old_length: 240, new_length: 251, status: "updated", reason: null },
          { item_id: "d", title: "Give Thanks", old_length: 200, new_length: null, status: "skipped", reason: "No measured Playback length." },
        ],
      });
    }
    if (path === `${lengthsBase}/confirm`) return json(lengthsStatus("Updated 2 songs in Planning Center: Holy Forever 5:12 -> 5:38, Goodness of God 4:00 -> 4:11. StagePilot reloaded the plan and verified the song times.", true));
    if (path === `${lengthsBase}/restore`) return json(lengthsStatus("Restored 2 songs in Planning Center.", false));
    const orderBase = "/api/v1/playback-api/planning-center-order";
    const body = () => { try { return JSON.parse(String(init?.body ?? "{}")) as { plan_id?: string; token?: string }; } catch { return {}; } };
    if (path === `${orderBase}/preview`) {
      const plan = body().plan_id ?? "";
      if (plan === "g-order-fails") return json({ detail: "Playback has no setlist for 2026-11-22. Choose one first, or send item_ids_in_order." }, 409);
      const inOrder = plan === "g-order-none" || plan === "g-names";
      const places = inOrder ? [[1, 1], [2, 2], [3, 3], [4, 4]] : [[1, 1], [3, 2], [2, 3], [4, 4]];
      const titles = ["Welcome", "Holy Forever", "Goodness of God", "Give Thanks"];
      const items = titles.map((title, n) => ({ id: "abcd"[n]!, title, item_type: n === 0 ? "item" : "song", from: places[n]![0]!, to: places[n]![1]! }));
      return json({ token: `made-up-order:${plan}`, plan: "Plan: Sunday Morning, Weekend Services, 2026-11-22", moved: inOrder ? 0 : 2, message: "", expires_in_seconds: 300, note: "", items });
    }
    if (path === `${orderBase}/confirm`) {
      if (body().token === "made-up-order:g-reorder-fails") return json({ detail: "Planning Center did not allow this change. The account or token used by StagePilot can't edit this plan." }, 409);
      return json({ outcome: "done", message: "Reordered 2 items in Planning Center and read the plan back in the new order.", moved: 2, order_now: ["a", "b", "c", "d"] });
    }
    if (path === `${orderBase}/restore`) return json({ results: [{ outcome: "done", message: "Put the old order back in Planning Center (2 items).", moved: 2, order_now: ["a", "c", "b", "d"] }] });
    // The song names (the second switch of the dialog). The plan's id picks the answer: `g-order-none` and `g-order-fails` have no names to change or no answer;
    // `g-names-fails` has a names check that fails while the order check works; `g-names-kept` is a plan where Planning Center keeps the song's own name.
    const titlesBase = "/api/v1/playback-api/planning-center-titles";
    if (path === `${titlesBase}/preview`) {
      const plan = body().plan_id ?? "";
      if (plan === "g-names-fails" || plan === "g-order-fails") return json({ detail: "Playback has no setlist for 2026-11-22. Choose one first, or send item_ids_in_order." }, 409);
      if (plan === "g-order-none") return json({ token: "", plan: "Plan: Sunday Morning, Weekend Services, 2026-11-22", count: 0, message: "No change needed: the song names already match Playback.", expires_in_seconds: 300, items: [] });
      return json({ token: `made-up-titles:${plan}`, plan: "Plan: Sunday Morning, Weekend Services, 2026-11-22", count: 2, message: "", expires_in_seconds: 300, items: [{ item_id: "b", old: "Holy Forever", new: "Holy Forever (Radio Edit)" }, { item_id: "c", old: "Goodness of God", new: "Goodness of God (Acoustic)" }] });
    }
    if (path === `${titlesBase}/confirm`) {
      if (body().token === "made-up-titles:g-names-kept") return json({ outcome: "unchanged", message: "The song names were not changed. Planning Center kept the song's own name; change it in Planning Center's song.", changed: 0, items: [{ item_id: "b", status: "unchanged", message: "Planning Center kept the song's own name; change it in Planning Center's song." }, { item_id: "c", status: "unchanged", message: "Planning Center kept the song's own name; change it in Planning Center's song." }] });
      return json({ outcome: "done", message: "Changed 2 song name(s) in Services to match Playback.", changed: 2, items: [{ item_id: "b", status: "done", message: "Written." }, { item_id: "c", status: "done", message: "Written." }] });
    }
    if (path === `${titlesBase}/restore`) return json({ results: [{ outcome: "done", message: "Put 2 song name(s) back.", changed: 2, items: [] }] });
    if (path.startsWith("/api/")) return json({ error: "The section gallery has no backend." }, 404);
    return real(input, init);
  };
}
