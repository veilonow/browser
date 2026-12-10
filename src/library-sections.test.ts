import { describe, expect, it } from "vitest";

import { librarySections } from "./library-sections";

const e = (id: string, platform: string, builtin: boolean) => ({ id, platform, builtin });

describe("fingerprint library sections", () => {
  it("puts bought premium fingerprints in their own first section, apart from presets of the same platform", () => {
    const s = librarySections([
      e("win-11-chrome", "Windows", true),
      e("premium-dell-xps13-9320", "Windows", false),
      e("mac-m2", "macOS", true),
      e("my-import", "Windows", false),
    ]);
    expect(s.map((x) => [x.key, x.items.map((i) => i.id)])).toEqual([
      ["premium", ["premium-dell-xps13-9320"]],
      ["imported", ["my-import"]],
      ["macOS", ["mac-m2"]],
      ["Windows", ["win-11-chrome"]],
    ]);
  });

  it("lists phone presets after the desktop ones", () => {
    const s = librarySections([e("mobile-pixel-8", "Android", true), e("mobile-iphone-15", "iOS", true), e("linux-chrome", "Linux", true)]);
    expect(s.map((x) => x.key)).toEqual(["premium", "Linux", "iOS", "Android"]);
  });

  it("keeps an empty premium section so the library can offer to buy one", () => {
    const s = librarySections([e("win-11-chrome", "Windows", true)]);
    expect(s.map((x) => [x.key, x.items.length])).toEqual([["premium", 0], ["Windows", 1]]);
  });
});
