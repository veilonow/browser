import { describe, it, expect } from "vitest";
import { isVeiloProxy, stripVeilo, flagEmoji, countryName, veiloByCountry } from "./App";

describe("flagEmoji", () => {
  it("maps a 2-letter country code to regional-indicator flag", () => {
    expect(flagEmoji("US")).toBe("🇺🇸");
    expect(flagEmoji("fr")).toBe("🇫🇷");
  });
  it("falls back to the globe for anything that is not two letters", () => {
    expect(flagEmoji("")).toBe("🌐");
    expect(flagEmoji("USA")).toBe("🌐");
    expect(flagEmoji("1")).toBe("🌐");
  });
});

describe("stripVeilo", () => {
  it("removes the 'Veilo · ' prefix, case-insensitively", () => {
    expect(stripVeilo("Veilo · US Mobile")).toBe("US Mobile");
    expect(stripVeilo("veilo·France")).toBe("France");
  });
  it("leaves a non-Veilo name untouched", () => {
    expect(stripVeilo("My Datacenter US")).toBe("My Datacenter US");
  });
});

describe("isVeiloProxy", () => {
  it("is true only for names that start with Veilo", () => {
    expect(isVeiloProxy({ name: "Veilo · US" } as never)).toBe(true);
    expect(isVeiloProxy({ name: "Veilo US" } as never)).toBe(true);
    expect(isVeiloProxy({ name: "my veilo copy" } as never)).toBe(false);
    expect(isVeiloProxy({ name: "" } as never)).toBe(false);
  });
});

describe("countryName", () => {
  it("expands a 2-letter code to a readable region name", () => {
    expect(countryName("US")).toBe("United States");
    expect(countryName("de")).toBe("Germany");
  });
  it("falls back to the raw value when it is not a 2-letter code", () => {
    expect(countryName("")).toBe("Other");
    expect(countryName("ZZZ")).toBe("ZZZ");
  });
});

describe("veiloByCountry", () => {
  it("groups routes by country, preserving first-seen order and keeping both routes of a country", () => {
    const list = [
      { id: "a", name: "Veilo · US Rotating", country: "US" },
      { id: "b", name: "Veilo · Germany", country: "DE" },
      { id: "c", name: "Veilo · US Sticky", country: "US" },
    ] as never[];
    const groups = veiloByCountry(list);
    expect(groups.map((g) => g.cc)).toEqual(["US", "DE"]);
    expect(groups[0].entries.map((e) => (e as { id: string }).id)).toEqual(["a", "c"]);
    expect(groups[1].entries).toHaveLength(1);
  });
});
