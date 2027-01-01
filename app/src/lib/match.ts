// OpenDRT matching settings in the user's words: what the settings panel, the batch and Refit share.

import type { MatchSettings } from "./api";

export type Brl = "auto" | "free" | "frozen";
export function getBrl(m: MatchSettings): Brl {
  if (m.freeze.includes("brl")) return "frozen";
  return m.auto_freeze_brilliance ? "auto" : "free";
}
export function setBrl(m: MatchSettings, v: Brl) {
  m.freeze = v === "frozen" ? ["brl"] : [];
  m.auto_freeze_brilliance = v === "auto";
}

// Noise levels (D55): the first three hold typical noise back (they act through Hue
// Shaping); the last three cap the worst colour's brightness noise against the LUT's.
export type NoiseLevel = "off" | "balanced" | "quieter" | "plus20" | "plus10" | "lut";
export const noiseLevels: { id: NoiseLevel; label: string; hint: string; shaping: number; cap: number | null; shapeOnly?: boolean }[] = [
  { id: "off", label: "Off", hint: "No noise check", shaping: 0, cap: null },
  { id: "balanced", label: "Balanced", hint: "Keeps Hue Shaping from adding noise; typical noise about the LUT's", shaping: 1, cap: null, shapeOnly: true },
  { id: "quieter", label: "Quieter", hint: "Pushes typical noise a little under the LUT's; a few colours can still be noisier", shaping: 2, cap: null, shapeOnly: true },
  { id: "plus20", label: "At most +20%", hint: "No colour gets more than 20% more brightness noise than the LUT gives it. Costs a little match, and time", shaping: 1, cap: 1.2 },
  { id: "plus10", label: "At most +10%", hint: "No colour gets more than 10% more brightness noise than the LUT. Costs some match, and time", shaping: 1, cap: 1.1 },
  { id: "lut", label: "No more than the LUT", hint: "No colour gets more brightness noise than the LUT gives it. Costs the most match, and time", shaping: 1, cap: 1.0 },
];
export function getNoise(m: MatchSettings): NoiseLevel {
  const cap = m.noise_cap ?? null;
  if (cap !== null) return cap <= 1.0 ? "lut" : cap <= 1.1 ? "plus10" : "plus20";
  return m.hue_shape_noise <= 0 ? "off" : m.hue_shape_noise >= 2 ? "quieter" : "balanced";
}
export function setNoise(m: MatchSettings, id: NoiseLevel) {
  const l = noiseLevels.find((x) => x.id === id)!;
  m.hue_shape_noise = l.shaping;
  m.noise_cap = l.cap;
}

export type Effort = "quick" | "standard" | "thorough";
const efforts: Record<Effort, [number, number]> = { quick: [40, 2], standard: [150, 3], thorough: [300, 4] };
export function getEffort(m: MatchSettings): Effort {
  return m.max_iterations <= 60 ? "quick" : m.max_iterations >= 250 ? "thorough" : "standard";
}
export function setEffort(m: MatchSettings, e: Effort) {
  [m.max_iterations, m.starts] = efforts[e];
}

/** The settings in one line. */
export function matchSummary(m: MatchSettings): string {
  const shaping = m.hue_shape ? ["Hue Shaping", m.hue_layers && "Film Layers", m.tps3d && "TPS3D"].filter(Boolean).join(" + ") : "no Hue Shaping";
  const brl = { auto: "", free: "brilliance fitted", frozen: "brilliance kept" }[getBrl(m)];
  return [
    m.tone_tint ? "Tone Tint" : "no Tone Tint",
    shaping,
    `noise ${noiseLevels.find((l) => l.id === getNoise(m))!.label.toLowerCase().replace("lut", "LUT")}`,
    `smoothing ${m.regularization === 0 ? "off" : m.regularization < 0.2 ? "light" : "strong"}`,
    brl,
    `${getEffort(m)} effort`,
  ]
    .filter(Boolean)
    .join(" · ");
}

/** Rough seconds a match takes on a fast computer; film layers and noise caps take several times
 * longer. Estimates while running use the real pace. */
export function secondsPerMatch(m: MatchSettings): number {
  const base = { quick: 2.5, standard: 6, thorough: 12 }[getEffort(m)];
  return base + (m.hue_shape && m.hue_layers ? 35 : 0) * (m.noise_cap !== null ? 2 : 1);
}

export function duration(s: number): string {
  if (s < 90) return `${Math.max(1, Math.round(s))} s`;
  if (s < 5400) return `${Math.round(s / 60)} min`;
  return `${(s / 3600).toFixed(1)} h`;
}
