import { describe, it, expect } from "vitest";
import { isVeiloProxy, stripVeilo, flagEmoji } from "./App";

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
