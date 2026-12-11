import { describe, expect, it } from "vitest";
import { migrateVibe, VIBE_IDS } from "./theme";

describe("migrateVibe", () => {
  it("maps the old dark/light settings so upgrades don't reset the theme", () => {
    // Regression: old installs only ever stored "dark" or "light".
    expect(migrateVibe("dark")).toBe("nebula");
    expect(migrateVibe("light")).toBe("candy");
  });

  it("keeps a already-saved vibe untouched", () => {
    for (const id of VIBE_IDS) expect(migrateVibe(id)).toBe(id);
  });

  it("falls back to nebula for a missing or unknown value", () => {
    expect(migrateVibe(null)).toBe("nebula");
    expect(migrateVibe("")).toBe("nebula");
    expect(migrateVibe("midnight")).toBe("nebula");
  });
});
