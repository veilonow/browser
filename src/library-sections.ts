type Entry = { id: string; platform: string; builtin: boolean };

export type LibrarySection<T extends Entry> = {
  key: string;
  kind: "premium" | "imported" | "preset";
  items: T[];
};

const PLATFORM_ORDER = ["macOS", "Windows", "Linux", "iOS", "Android"];

/** Bought premium devices first (always present, even empty), then the user's imports, then presets by platform. */
export function librarySections<T extends Entry>(items: readonly T[]): LibrarySection<T>[] {
  const premium = items.filter((i) => i.id.startsWith("premium-"));
  const imported = items.filter((i) => !i.builtin && !i.id.startsWith("premium-"));
  const byPlatform = new Map<string, T[]>();
  for (const it of items.filter((i) => i.builtin)) {
    const k = it.platform || "Other";
    byPlatform.set(k, [...(byPlatform.get(k) ?? []), it]);
  }
  const platforms = [
    ...PLATFORM_ORDER.filter((k) => byPlatform.has(k)),
    ...[...byPlatform.keys()].filter((k) => !PLATFORM_ORDER.includes(k)),
  ];
  return [
    { key: "premium", kind: "premium", items: premium },
    ...(imported.length ? [{ key: "imported", kind: "imported" as const, items: imported }] : []),
    ...platforms.map((k) => ({ key: k, kind: "preset" as const, items: byPlatform.get(k)! })),
  ];
}
