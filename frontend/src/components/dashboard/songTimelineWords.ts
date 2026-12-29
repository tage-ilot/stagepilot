import { formatElapsed } from "../lightingOsc";
import type { SongTimelineSummary } from "../../types";

export const clock = (seconds: number) => formatElapsed(Math.floor(seconds));
export const BIG_HEAT = 75;
// The approved dashboard strip label, not the name of the Lighting connection.
export const LIGHT_LANE_LABEL = "Lights";
const nextIn = (next: number | undefined, now: number) => next === undefined ? "none left" : `in ${Math.ceil(next - now)}\u00a0s`;

/** Start of a big cluster, not every hot bin of a sustained light change. */
export function bigLightChanges({ lights }: SongTimelineSummary): number[] {
  if (!lights) return [];
  return lights.heat.flatMap((heat, i) => heat >= BIG_HEAT && (lights.heat[i - 1] ?? 0) < BIG_HEAT ? [i * lights.bin_seconds] : []);
}

export function nextChanges(at: number, slides: SongTimelineSummary["slides"], big: number[], showSlides: boolean, showLights: boolean): string {
  return [
    showSlides && `Next slide ${nextIn(slides.find((s) => s.at_seconds > at)?.at_seconds, at)}`,
    showLights && `Next big light change ${nextIn(big.find((time) => time > at), at)}`,
  ].filter(Boolean).join(" · ");
}

function lastMatching<T>(items: T[], match: (item: T) => boolean): T | undefined {
  for (let i = items.length - 1; i >= 0; i--) {
    const item = items[i]!;
    if (match(item)) return item;
  }
}

export function inspectTime(summary: SongTimelineSummary, at: number): string {
  const section = lastMatching(summary.sections, ({ start, end }) => start <= at && (at < end || at === end && at === summary.length_seconds));
  const slide = lastMatching(summary.slides, (step) => step.at_seconds <= at);
  const lights = summary.lights;
  const heat = lights ? lights.heat[Math.min(lights.heat.length - 1, Math.floor(at / lights.bin_seconds))] ?? 0 : 0;
  return [formatElapsed(at), section?.name ?? "No section", slide ? `slide ${slide.number}` : summary.slides.length ? "no slide yet" : "no slide timing",
    lights ? heat >= BIG_HEAT ? "big light change" : heat >= 45 ? "medium light change" : heat ? "small light changes" : "lights holding" : "no light cues"].join(" · ");
}

export function rulerTicks(length: number, width: number): number[] {
  const slots = Math.max(2, Math.min(12, Math.floor(width / 60)));
  const steps = [1, 2, 5, 10, 15, 20, 30, 60, 90, 120, 180, 300, 600, 900, 1800, 3600];
  const step = steps.find((value) => length / value <= slots) ?? Math.ceil(length / slots / 3600) * 3600;
  // Leave room for the label at the right edge.
  const ticks = Array.from({ length: Math.floor(length / step) + 1 }, (_, i) => i * step)
    .filter((t) => t === 0 || length - t > length * 66 / Math.max(160, width));
  return [...ticks, length];
}
