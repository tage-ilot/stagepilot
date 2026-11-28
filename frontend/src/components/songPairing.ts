// Which Playback song goes with which service-plan song, mirroring crates/stagepilot-playback/src/arrangement.rs.
// The person's decisions come first and always win: a plan song they paired with a Playback song by hand (the
// saved pair map, plan song id -> Playback song number) goes with that song, and a song they skipped is left out.
// Only the songs they have not decided are paired by place: the Nth of those on the plan side with the Nth of
// those on the Playback side. Neither list is ever reordered.

export type ArrangementLine =
  | { kind: "pair"; plan: number; playback: number }
  | { kind: "plan-skip"; plan: number }
  | { kind: "playback-skip"; playback: number }
  | { kind: "plan-alone"; plan: number }
  | { kind: "playback-alone"; playback: number };

/**
 * The person's pairs that can be used: both songs are there, neither is skipped (a skip is a decision too) and a
 * Playback song goes with one plan song only. `[plan index, Playback index]`, the same rule as `pair_songs` in Rust.
 */
export function handPairs(
  planIds: readonly string[],
  playbackCount: number,
  planSkips: ReadonlySet<string>,
  playbackSkips: ReadonlySet<number>,
  order: readonly number[],
  paired: Readonly<Record<string, number>>,
): Map<number, number> {
  const byPlan = new Map<number, number>();
  const taken = new Set<number>();
  for (const [planId, songId] of Object.entries(paired)) {
    const plan = planIds.indexOf(planId);
    const playback = order.slice(0, playbackCount).indexOf(songId);
    if (plan < 0 || playback < 0 || planSkips.has(planId) || playbackSkips.has(songId) || byPlan.has(plan) || taken.has(playback)) continue;
    byPlan.set(plan, playback);
    taken.add(playback);
  }
  return byPlan;
}

export function arrangeSongs(
  planIds: readonly string[],
  playbackCount: number,
  planSkips: ReadonlySet<string>,
  playbackSkips: ReadonlySet<number>,
  /** Playback song IDs in order; a skip is stored by ID, so it follows the song. */
  order: readonly number[],
  /** The person's pairs (plan song id -> Playback song number), read before the pairing by place. */
  paired: Readonly<Record<string, number>> = {},
): ArrangementLine[] {
  const lines: ArrangementLine[] = [];
  const byPlan = handPairs(planIds, playbackCount, planSkips, playbackSkips, order, paired);
  const byPlayback = new Map([...byPlan].map(([plan, playback]) => [playback, plan] as const));
  const donePlan = new Set<number>();
  const donePlayback = new Set<number>();
  const emit = (plan: number, playback: number) => {
    lines.push({ kind: "pair", plan, playback });
    donePlan.add(plan);
    donePlayback.add(playback);
  };
  let plan = 0;
  let playback = 0;
  while (plan < planIds.length || playback < playbackCount) {
    // A pair the person made is shown where either of its songs is first reached, and once.
    if (plan < planIds.length && donePlan.has(plan)) { plan += 1; continue; }
    if (playback < playbackCount && donePlayback.has(playback)) { playback += 1; continue; }
    if (plan < planIds.length && byPlan.has(plan)) { emit(plan, byPlan.get(plan)!); plan += 1; continue; }
    if (playback < playbackCount && byPlayback.has(playback)) { emit(byPlayback.get(playback)!, playback); playback += 1; continue; }
    if (plan < planIds.length && planSkips.has(planIds[plan]!)) { lines.push({ kind: "plan-skip", plan }); plan += 1; continue; }
    if (playback < playbackCount && playbackSkips.has(order[playback]!)) { lines.push({ kind: "playback-skip", playback }); playback += 1; continue; }
    if (plan < planIds.length && playback < playbackCount) { emit(plan, playback); plan += 1; playback += 1; continue; }
    if (plan < planIds.length) { lines.push({ kind: "plan-alone", plan }); plan += 1; continue; }
    lines.push({ kind: "playback-alone", playback });
    playback += 1;
  }
  return lines;
}

/** Whole seconds the two lengths are apart, or null when either is unknown. */
export function secondsApart(plan: number | null | undefined, playback: number | null | undefined): number | null {
  if (typeof plan !== "number" || typeof playback !== "number" || !Number.isFinite(plan) || !Number.isFinite(playback)) return null;
  return Math.abs(plan - Math.floor(playback + 0.5));
}

/** Past this many seconds the pair is probably two different songs. */
export const LIKELY_DIFFERENT_SECONDS = 120;
/** Within this many seconds the pair is a confident match. */
export const CLOSE_SECONDS = 30;
