import { render, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { installMadeUpApi } from "../../gallery/madeUpApi";
import { backendPages, lightingPages, playbackPages, presentationPages, servicesPages } from "../../gallery/PageStates";
import { connectAiPages, consentPages } from "../../gallery/AgentStates";
import { remotePages } from "../../gallery/RemoteStates";
import { BODY_SLOTS, PANEL_ORDER, bodyOrder, type BodySlot } from "./panelOrder";

/**
 * ONE test per configuration page: it draws the REAL page (made-up data) and reads what `PanelLayout` put in the body, top to bottom,
 * by the section template each part is (a template carries its own `data-section`). Two things must hold, so an accidental reorder fails:
 *   1. the parts come in the order `PanelLayout` writes (`PANEL_ORDER`, with `summaryAt` for the page that opens with its summary);
 *   2. the page is exactly the list pinned here (a section added, dropped or moved needs this list changed on purpose).
 * `other` is what only that page has (the song list, its own connection row); it is not a template, so it is pinned but not ranked.
 */
type Part = BodySlot | "other";

const partOf = (node: Element): Part => {
  if (node.matches("[data-section=connection]")) return "connection";
  if (node.matches("[data-section=settings]")) return "settings";
  if (node.matches("[data-section=actions]")) return "actions";
  if (node.matches("[data-section=summary]")) return "summary";
  if (node.matches("[data-section=band], [data-variant=advanced], [data-variant=activity], [data-variant=feature]")) return "optional";
  if (node.matches("[data-save-bar]")) return "saveBar";
  if (node.matches("[data-testid=presenter-link-section], [data-testid=auto-presenter], [data-section=section-button]")) return "content";
  if (node.matches("[data-part=notice]")) return "notices";
  return "other";
};

const before = (first: Element, second: Element) => Boolean(first.compareDocumentPosition(second) & Node.DOCUMENT_POSITION_FOLLOWING);

/** The page's panel: the header first, the alert lines (when there are any) next, then the body. Returns the body's parts. */
function partsOf(panel: HTMLElement): Part[] {
  const header = panel.querySelector("[data-setup-panel-header]");
  const body = panel.querySelector("[data-panel-body]");
  expect(header, "the page has its header").not.toBeNull();
  expect(body, "the page is built from PanelLayout").not.toBeNull();
  expect(before(header!, body!), "the header is above the body").toBe(true);
  const alerts = panel.querySelector("[data-slot=alerts]");
  if (alerts) expect(before(header!, alerts) && before(alerts, body!), "the alert lines sit between the header and the body").toBe(true);
  return Array.from(body!.children).map(partOf);
}

/** Every ranked part must come at or after the one before it, by PanelLayout's own order. */
function expectPanelOrder(parts: Part[], summaryAt: "top" | "bottom" = "bottom") {
  const order = bodyOrder(summaryAt);
  const ranks = parts.filter((part): part is BodySlot => part !== "other").map((part) => order.indexOf(part));
  expect(ranks, `parts ${parts.join(", ")} against ${order.join(", ")}`).toEqual([...ranks].sort((a, b) => a - b));
}

const real = window.fetch;
beforeEach(() => { installMadeUpApi(); window.localStorage.clear(); });
afterEach(() => { window.fetch = real; });
const draw = (states: { id: string; render: () => React.ReactNode }[], id: string) => render(<>{states.find((state) => state.id === id)!.render()}</>);

describe("every configuration page follows PanelLayout's order", () => {
  it("knows the order: header, alert lines, connection, settings, actions, optional, content, notices, Save bar, summary", () => {
    expect([...PANEL_ORDER]).toEqual(["header", "alerts", "connection", "settings", "actions", "optional", "content", "notices", "saveBar", "summary"]);
    expect([...BODY_SLOTS]).toEqual(PANEL_ORDER.slice(2));
    expect([...bodyOrder("top")]).toEqual(["summary", "connection", "settings", "actions", "optional", "content", "notices", "saveBar"]);
  });

  it("Presentation", async () => {
    draw(presentationPages, "clean");
    const panel = document.getElementById("propresenter-configuration")!;
    await waitFor(() => expect(panel.querySelector("[data-section=connection]")).not.toBeNull());
    const parts = partsOf(panel);
    expectPanelOrder(parts);
    // Refresh sits inside the Timer field, so the page has no actions slot of its own (and draws no empty band for it). The Presenter Link
    // section, the VerseVision card and the Auto-Presenter card under them (the page's own content, in that order) come after the settings and
    // before the Save bar, with the Link ready.
    expect(parts).toEqual(["connection", "settings", "content", "content", "content", "saveBar", "summary"]);
    const at = (selector: string) => panel.querySelector(selector)!;
    expect(at("[data-testid=presenter-link-section]"), "the Presenter Link section is first").not.toBeNull();
    expect(before(at("[data-testid=presenter-link-section]"), at("[data-testid=versevision-button]")), "VerseVision sits under the Presenter Link").toBe(true);
    expect(before(at("[data-testid=versevision-button]"), at("[data-testid=auto-presenter]")), "the Auto-Presenter card sits under VerseVision").toBe(true);
    expect(before(at("[data-testid=auto-presenter]"), at("[data-save-bar]")), "the Auto-Presenter card sits above the Save bar").toBe(true);
  });

  it("Services (Planning Center)", () => {
    draw(servicesPages, "signed-out");
    const parts = partsOf(document.getElementById("planning-center-configuration")!);
    expectPanelOrder(parts);
    // The sign-in notice and the optional Manual API Connection share the connection slot (one wrapper, "other").
    expect(parts).toEqual(["other", "settings", "actions", "saveBar", "summary"]);
  });

  it("StagePilot (the Status cards first)", () => {
    draw(backendPages, "clean");
    const parts = partsOf(document.getElementById("backend-configuration")!);
    expectPanelOrder(parts, "top");
    expect(parts).toEqual(["summary", "optional", "other", "saveBar"]);
  });

  it("Model context protocol access: the websites section, then the agent apps section, then the MCP Preferences fold with the two switches, then Revoke MCP Access last", async () => {
    const access = draw(connectAiPages, "mcp-preferences");
    const entry = access.container.querySelector("[data-testid=connect-ai-entry]")!;
    const line = entry.querySelector("[data-testid=connect-ai-line]")!;
    const fold = entry.querySelector("[data-testid=mcp-preferences-fold]")!;
    expect([...line.querySelectorAll("[data-testid=connect-chat-apps], [data-testid=connect-harness]")].map((node) => node.getAttribute("data-testid"))).toEqual(["connect-chat-apps", "connect-harness"]);
    expect(before(line, fold)).toBe(true);
    await waitFor(() => expect(entry.querySelector("[data-testid=mcp-preferences]")).not.toBeNull());
    expect([...fold.querySelectorAll("[data-section=settings]")].map((node) => node.getAttribute("data-testid"))).toEqual(["mcp-controls"]);
    expect([...fold.querySelectorAll("button, [role=switch]")].filter((node) => !node.matches("[aria-expanded]")).map((node) => node.getAttribute("role") ?? node.textContent))
      .toEqual(["switch", "switch", "Revoke MCP Access"]);
  });

  it("the Allow screen: facts, then what it can do, then the two buttons with the safe one first", async () => {
    const view = draw(consentPages, "known");
    await waitFor(() => expect(view.container.querySelector("[data-testid=consent-host]")).not.toBeNull());
    const screen = view.container.querySelector("[data-testid=connect-consent]")!;
    const order = ["h1", "[data-section=summary]", "[data-section=settings]", "[data-section=actions]"].map((selector) => screen.querySelector(selector)!);
    order.forEach((node, i) => { if (i > 0) expect(before(order[i - 1]!, node)).toBe(true); });
    const buttons = [...order[3]!.querySelectorAll("button")].map((button) => button.textContent);
    expect(buttons).toEqual(["Don't allow", "Allow"]);
    view.unmount();
  });

  it("Playback / MIDI (both views)", async () => {
    const api = draw(playbackPages, "api-open");
    const playback = document.getElementById("midi-configuration")!;
    const apiParts = partsOf(playback);
    // Live mode is the first thing on the page: right under the header, above everything else.
    const live = playback.querySelector("[data-testid=live-mode]")!;
    expect(playback.querySelector("[data-slot=alerts]")!.firstElementChild).toBe(live);
    expectPanelOrder(apiParts);
    api.unmount();
    draw(playbackPages, "midi");
    const midiParts = partsOf(document.getElementById("midi-configuration")!);
    expectPanelOrder(midiParts);
    // The Save bar of this page sits under the body (`below`), shared by both views.
    expect({ apiParts, midiParts }).toEqual({ apiParts: ["connection", "optional"], midiParts: ["other", "optional", "other"] });
  });

  it("Lighting (OSC and MIDI views)", async () => {
    const osc = draw(lightingPages, "osc");
    await waitFor(() => expect(document.querySelector("#lighting-configuration [data-section=connection]")).not.toBeNull());
    const oscParts = partsOf(document.getElementById("lighting-configuration")!);
    expectPanelOrder(oscParts);
    osc.unmount();
    draw(lightingPages, "midi");
    await waitFor(() => expect(document.querySelector("#lighting-configuration [data-section=settings]")).not.toBeNull());
    const midiParts = partsOf(document.getElementById("lighting-configuration")!);
    expectPanelOrder(midiParts);
    expect({ oscParts, midiParts }).toEqual({ oscParts: ["connection", "optional", "other", "saveBar"], midiParts: ["settings", "actions", "optional", "optional", "other", "saveBar"] });
  });

  it("Remote access (inside StagePilot): the link group, then the people group", () => {
    draw(remotePages, "connected");
    const groups = Array.from(document.querySelectorAll("[data-remote-group]")).map((node) => node.getAttribute("data-remote-group"));
    expect(groups).toEqual(["link", "people"]);
  });
});
