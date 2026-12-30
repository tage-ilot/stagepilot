import { Fragment, useState } from "react";

import { auditStates } from "./AuditStates";
import { addressTemplates } from "./AddressStates";
import { factTemplates } from "./FactStates";
import { seedRecentAddresses } from "./seedRecent";

import { builtFromLine } from "./build";
import { layoutTemplates } from "./LayoutStates";

import { helperLinkStates } from "./HelperLinkStates";
import { lightingStates } from "./LightingStates";
import { backendPages, lightingPages, playbackPages, presentationPages, servicesPages } from "./PageStates";
import { pairStates } from "./PairStates";
import { liveModeStates } from "./LiveModeStates";
import { playbackStates } from "./PlaybackStates";
import { presentationStates } from "./PresentationStates";
import { autoPresenterStates } from "./AutoPresenterStates";
import { presenterLinkStates } from "./PresenterLinkStates";
import { remotePages } from "./RemoteStates";
import { connectAiPages, consentPages } from "./AgentStates";
import { scanTemplates } from "./ScanStates";
import { updateServicesStates } from "./UpdateServicesStates";
import { songScanStates } from "./SongScanStates";
import { songTimelineStates } from "./SongTimelineStates";
import { startupStates } from "./StartupStates";
import { ConnectionGroup, type SampleState } from "./StateCard";
import { actionTemplates, noticeTemplates, optionalTemplates, settingsTemplates, summaryTemplates } from "./TemplateStates";

/** The widths the switch offers: the narrowest phone the app supports and a laptop. The framed page sees them as its own screen width, so every breakpoint answers. */
export const WIDTHS = [{ value: 360, label: "360 px" }, { value: 1280, label: "1280 px" }] as const;

const PAGES_NOTE = "Every configuration page below is the REAL page with made-up data. A held change or an error is reached by doing what a person does (typing, pressing Save), not painted on. Each page is built in the same order: header, alert lines, connection, settings, actions, optional sections, the page's own content, notices, Save bar, summary.";
const TEMPLATES_NOTE = "The templates by themselves, in a connection's colour, so a change to one is judged apart from any page.";

/** Every group of the gallery, in the order of the page. `lead` is a paragraph that opens a run of groups. */
const GROUPS: { id: string; title: string; intro: string; states: SampleState[]; lead?: string }[] = [
  { id: "presentation", title: "Connection section: Presentation", intro: "ProPresenter Live Link (Configuration > Presentation): the ProPresenter API and the optional Presenter Link.", states: presentationStates },
  { id: "live-mode", title: "Live mode switch", intro: "The first thing on Configuration > Playback: the switch and the one line that says what StagePilot is doing.", states: liveModeStates },
  { id: "playback", title: "Connection section: Playback", intro: "Playback Live Link (Configuration > Playback): the Playback API and the optional Library Link.", states: playbackStates },
  { id: "lighting", title: "Connection section: Lighting", intro: "sACN DMX Live Link (Configuration > Lighting): the Lightkey link and its Lighting Link on the Lighting computer.", states: lightingStates },
  { id: "page-presentation", title: "Page: Presentation", intro: "Settings, actions, summary and notices of the Presentation page: clean, held, error, busy, disabled, failed, loading.", states: presentationPages, lead: PAGES_NOTE },
  { id: "presenter-link", title: "Section: Presenter Link", intro: "The Presenter Link in the Presentation panel: playlist and section (the section names; End of Playlist only for a playlist with none), ONE list of plain song cards like the Lighting tab's (Planning Center names until Playback has given them), ONE button, Import songs to ProPresenter, and its short statuses: one chip and one short phrase per song. Every state is reached by pressing the real buttons; the answers are made up.", states: presenterLinkStates },
  { id: "helper-link-actions", title: "Section: Helper link actions", intro: "Restart and Try the update again, in the setup box of the Library Link, the ProPresenter Link and the Lightkey helper: shown, held while something is playing, running, done, refused. An AI has the same two as checked steps.", states: helperLinkStates },
  { id: "auto-presenter", title: "Section: Auto-Presenter", intro: "Its own card in the Presentation panel, beside the Presenter Link and in the same card: the switch on the header row (off by default), ONE summary line (always with a mark, never colour alone), foldable and remembered, one row per song with whether it is followed (the words of docs/propresenter.md) and the template tip for a song with no cues, Try again only after failures, the Timing offset folded away. Locked, with ONE reason that names the link to set up, until the Presenter Link is ready and Playback's Library Link answers with current data. The answers are made up; the switch really switches.", states: autoPresenterStates },
  { id: "page-services", title: "Page: Services", intro: "Services (Planning Center): the three sign-in notices, the optional Manual API Connection, the settings group, the action row.", states: servicesPages },
  { id: "page-backend", title: "Page: StagePilot", intro: "StagePilot: the summary cards first, the optional Advanced section, Connection Access, the Save bar.", states: backendPages },
  { id: "song-scan", title: "Section: Playback song scan", intro: "The ONE song-scan button of the Playback config's Song order section: Scan Playback Library when the Library Link works and its order holds, otherwise Scan Playback API; never hidden, greyed out with its reason when no scan can run. (Search finds a computer; Scan reads the songs.)", states: songScanStates },
  { id: "update-services", title: "Section: Update Services", intro: "The Song order section's one Services button. Its dialog shows the song times, and, only when the plan is not in Playback's order, a switch (on) that also puts the plan in that order; the order is written first. A second switch, off, offers to change the song names in Services to Playback's (written second, the times last); it is drawn only when a name differs. No switch when there is nothing to change, the check could not be made or the window is a Viewer. One result line per write, and ONE Restore Services that puts back the song times, the names and the order.", states: updateServicesStates },
  { id: "song-pairs", title: "Section: Pair a song by hand", intro: "The Song order section's ledger when a plan song has a different name from Playback's song: the plain action Pick the Playback song on a song that is only alike or has no match, the short chooser (title, key, length; Confirm and Cancel), a pair you made (Paired by you, Undo) and a song with no Playback song left to pair. Confirm and Undo do nothing here.", states: pairStates },
  { id: "page-playback", title: "Page: Playback / MIDI", intro: "Playback and MIDI: the Song order band (remembered open or closed), the MIDI input actions and the velocities.", states: playbackPages },
  { id: "page-lighting", title: "Page: Lighting", intro: "Lighting: OSC and MIDI views, the settings group on one line, Refresh outputs, the optional test cue and timeline.", states: lightingPages },
  { id: "page-connect-ai", title: "Page: Model context protocol access", intro: "One line that copies the prompt for an AI, and MCP Preferences: Revoke MCP Access and two switches.", states: connectAiPages },
  { id: "page-connect-consent", title: "Page: Connect an app (the consent screen)", intro: "Where a web AI app sends a person (/?connect=...): who is asking, where the browser goes back to, what it can do, Allow and Don't allow. Made-up requests; nothing is sent anywhere.", states: consentPages },
  { id: "page-remote", title: "Page: Remote access", intro: "Remote access (inside StagePilot): boxed groups, notices as lines and as named question groups, the remembered open section.", states: remotePages },
  { id: "song-timeline", title: "Dashboard: Song timeline", intro: "The read-only card at the top of the dashboard, open and folded to one line. Every timing and waveform here is made up.", states: songTimelineStates },
  { id: "startup-timelines", title: "State group: Startup timelines", intro: "The loading bar at startup, replayed on the real bar with the timings of a normal reopen (0.9 s), a first start after an update (6.5 s), a slow start (2 s, 16 s), a stall and a failure. Pick a speed; the bar paces itself to what this device did last time and never waits for an event to move.", states: startupStates },
  { id: "template-settings", title: "Template: Settings", intro: "SettingsSection: every column set, held, error, hint, busy, boxed.", states: settingsTemplates, lead: TEMPLATES_NOTE },
  { id: "template-actions", title: "Template: Actions", intro: "ActionRow and its buttons: idle, busy, disabled, with the note.", states: actionTemplates },
  { id: "template-scan", title: "Template: Scan", intro: "ScanProgress, ScanChooser and ScanHelp: the one search every Live Link block draws under its row, in each connection's colour: scanning, several found, nothing found, macOS blocking the local network.", states: scanTemplates },
  { id: "template-address", title: "Template: Address box", intro: "AddressBox: the one address box of every Live Link block (Lighting, Playback, ProPresenter), shown in all three at once: an ordinary text box with a small arrow inside its right edge that lists the Found and Recent addresses. Empty, typed, Recent, Found and Recent, only one of them, nothing yet, the keyboard in the list, a long list, error, held change, disabled. The Search, Connect and port stay the block's own.", states: addressTemplates },
  { id: "template-summary", title: "Template: Summary", intro: "StatusSummary: the list and the cards, with ok, warn and danger words.", states: summaryTemplates },
  { id: "template-notices", title: "Template: Notices", intro: "SectionNotice: the four tones as boxes, with a title and a button, as a question group, and as lines.", states: noticeTemplates },
  { id: "template-facts", title: "Template: Fact chips", intro: "FactChips: a song's small facts (key, length, tempo, mtID, capture status) as square chips, by themselves and in the cards that have them: Lighting's songs, Playback's config songs and the matchup ledger. The Presenter Link's cards are in Section: Presenter Link.", states: factTemplates },
  { id: "template-audit", title: "Template: Design audit follow-ups", intro: "Switched-off buttons that say why, the Event stream in plain words, the header's check list with its marks, the Save bar on a phone, and the Song order header while the order is learned.", states: auditStates },
  { id: "template-optional", title: "Template: Optional sections", intro: "OptionalSection and the band: closed, open, remembered, opened by a question.", states: optionalTemplates },
  { id: "template-layout", title: "Template: Panel order, and a new connection page", intro: "PanelLayout with every slot, with the summary first, and the worked example of DESIGN.md: a new connection built from the templates in 35 lines.", states: layoutTemplates },
];

/** One column of the side-by-side view: a connection, with the groups that show it (its Live Link block, then its page). */
const COLUMNS: { label: string; groups: string[] }[] = [
  { label: "Presentation", groups: ["presentation", "page-presentation", "presenter-link", "auto-presenter"] },
  { label: "Playback / MIDI", groups: ["playback", "song-pairs", "page-playback"] },
  { label: "Lighting", groups: ["lighting", "page-lighting"] },
  { label: "Services", groups: ["page-services"] },
  { label: "StagePilot", groups: ["page-backend", "page-remote", "page-connect-ai"] },
];

/** Every state of every connection, as the real blocks draw them (made-up data). `only` (a comma list of group ids, from `?only=`) draws just those groups: that is one column of the side-by-side view. */
export function Frame({ only }: { only?: string[] }) {
  // The real blocks' arrows list what worked before: made-up addresses, only where this browser remembers none.
  useState(() => { seedRecentAddresses(); return null; });
  const shown = GROUPS.filter((group) => !only || only.includes(group.id));
  return (
    <main className="mx-auto min-h-screen max-w-4xl space-y-10 bg-background p-4 font-type-body-md text-ink-body" data-gallery-frame>
      {!only && <p className="text-sm text-ink-muted">Press the Details button on a block to open or close it. Typing, Search and Connect do nothing here: the data is made up and no backend is asked.</p>}
      {shown.map((group) => (
        <Fragment key={group.id}>
          {!only && group.lead && <p className="border-t border-edge pt-6 text-sm text-ink-muted">{group.lead}</p>}
          <ConnectionGroup id={group.id} intro={group.intro} states={group.states} title={group.title} />
        </Fragment>
      ))}
    </main>
  );
}

type View = "stacked" | "side-by-side";

/** The page: a width switch over the frame, which is the same page in an iframe of that width (so the 640 px breakpoint really switches). Side by side: one frame per connection. */
export function Gallery() {
  const [width, setWidth] = useState<number | "fit">(1280);
  const [view, setView] = useState<View>("stacked");
  const pressed = (on: boolean) => `min-h-9 rounded-ds-lg border px-3 text-sm ${on ? "border-ink bg-surface-900 text-ink" : "border-edge text-ink-body can-hover:border-ink-muted"}`;
  const px = width === "fit" ? "100%" : width;
  return (
    <div className="flex h-screen min-h-0 flex-col bg-background text-ink-body" data-section-gallery>
      <header className="flex flex-wrap items-center gap-x-4 gap-y-2 border-b border-edge px-4 py-3">
        <h1 className="text-lg font-bold text-ink">StagePilot section gallery</h1>
        <p className="text-sm text-ink-muted">Every state of every section template (Connection, Settings, Actions, Summary, Notices, Optional, Panel order) and of every configuration page. Review-only; made-up data.</p>
        <p className="w-full text-xs text-ink-muted" data-testid="gallery-built-from">{builtFromLine()}</p>
        <div aria-label="View" className="ml-auto flex gap-2" role="group">
          {([["stacked", "One column"], ["side-by-side", "Side by side"]] as const).map(([value, label]) => (
            <button aria-pressed={view === value} className={pressed(view === value)} key={value} onClick={() => setView(value)} type="button">{label}</button>
          ))}
        </div>
        <div aria-label="Width" className="flex gap-2" role="group">
          {[...WIDTHS.map((item) => ({ value: item.value as number | "fit", label: item.label })), { value: "fit" as const, label: "Fit" }].map((item) => (
            <button aria-pressed={width === item.value} className={pressed(width === item.value)} key={item.label} onClick={() => setWidth(item.value)} type="button">{item.label}</button>
          ))}
        </div>
      </header>
      <div className="min-h-0 flex-1 overflow-auto bg-surface-950 p-3">
        {view === "stacked" ? (
          <iframe className="mx-auto block h-full max-w-full border border-edge bg-background" data-testid="gallery-frame" src="?frame=1" style={{ width: px }} title={`StagePilot sections at ${width === "fit" ? "the window's width" : `${width} px`}`} />
        ) : (
          <div className="flex h-full min-w-min gap-3" data-testid="gallery-columns">
            {COLUMNS.map((column) => (
              <section aria-label={column.label} className="flex h-full min-h-0 flex-none flex-col gap-1" key={column.label} style={{ width: width === "fit" ? "24rem" : width }}>
                <h2 className="text-sm font-semibold text-ink">{column.label}</h2>
                <iframe className="block min-h-0 w-full flex-1 border border-edge bg-background" data-testid="gallery-column-frame" src={`?frame=1&only=${column.groups.join(",")}`} title={`${column.label} at ${width === "fit" ? "24rem" : `${width} px`}`} />
              </section>
            ))}
          </div>
        )}
      </div>
    </div>
  );
}
