// App theme ("vibe") catalogue + migration from the old dark/light setting.
export type Vibe = "nebula" | "aurora" | "candy" | "sunset";

export const VIBES: { id: Vibe; name: string; desc: string; colors: [string, string, string]; light?: boolean }[] = [
  { id: "nebula", name: "Neon Nebula", desc: "Dark & electric — violet→cyan neon with glowing edges.", colors: ["#7c5cff", "#22d3ee", "#ff4d9d"] },
  { id: "aurora", name: "Aurora Glass", desc: "Frosted glass over a drifting aurora. Airy and modern.", colors: ["#5eead4", "#a78bfa", "#f0abfc"] },
  { id: "candy", name: "Vibrant Light", desc: "Bright & clean white with bold, colourful accents.", colors: ["#5b47f5", "#10b981", "#f97316"], light: true },
  { id: "sunset", name: "Sunset Warmth", desc: "Warm dark — coral→magenta→violet with a soft glow.", colors: ["#ff6b6b", "#ffa94d", "#ff4d9d"] },
];

export const VIBE_IDS = VIBES.map((v) => v.id);

// Old installs stored "dark"/"light"; map them so nobody's theme resets on upgrade.
export function migrateVibe(raw: string | null): Vibe {
  if (raw === "light") return "candy";
  if (raw === "dark") return "nebula";
  return VIBE_IDS.includes(raw as Vibe) ? (raw as Vibe) : "nebula";
}
