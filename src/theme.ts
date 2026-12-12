// App theme ("vibe") catalogue + migration from the old dark/light setting.
export type Vibe = "nebula" | "aurora" | "candy" | "ocean" | "rose" | "sunset" | "latte";

export const VIBES: { id: Vibe; name: string; desc: string; colors: [string, string, string]; light?: boolean }[] = [
  { id: "aurora", name: "Aurora Glass", desc: "Frosted glass over a drifting aurora. Airy and modern.", colors: ["#5eead4", "#a78bfa", "#f0abfc"] },
  { id: "rose", name: "Rosé Pine", desc: "Soft muted dusk — iris, rose and pine on warm charcoal.", colors: ["#c4a7e7", "#ebbcba", "#9ccfd8"] },
  { id: "sunset", name: "Sunset", desc: "Warm dusk — coral, amber and magenta over deep plum.", colors: ["#ff7a59", "#ffb454", "#ff5d8f"] },
  { id: "ocean", name: "Deep Ocean", desc: "Cool dark blue — deep blue→cyan, calm and crisp.", colors: ["#3b82f6", "#22d3ee", "#38bdf8"] },
  { id: "nebula", name: "Neon Nebula", desc: "Dark & electric — violet→cyan neon with glowing edges.", colors: ["#7c5cff", "#22d3ee", "#ff4d9d"] },
  { id: "latte", name: "Latte", desc: "Warm daylight — creamy light with mauve, teal and peach.", colors: ["#8839ef", "#179299", "#fe640b"], light: true },
  { id: "candy", name: "Vibrant Light", desc: "Bright & clean white with bold, colourful accents.", colors: ["#5b47f5", "#10b981", "#f97316"], light: true },
];

export const VIBE_IDS = VIBES.map((v) => v.id);

// Old installs stored "dark"/"light" (and a since-removed "sunset"); map them so
// nobody's theme resets to an error on upgrade.
export function migrateVibe(raw: string | null): Vibe {
  if (raw === "light") return "candy";
  if (raw === "dark") return "nebula";
  // New installs (no saved vibe) default to Aurora Glass.
  return VIBE_IDS.includes(raw as Vibe) ? (raw as Vibe) : "aurora";
}
