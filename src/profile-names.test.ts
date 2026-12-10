import { describe, expect, it } from "vitest";

import { randomPersonName } from "./profile-names";

describe("random profile names", () => {
  it("gives a first and last name that no existing profile uses", () => {
    const seq = [0, 0, 0, 0, 0.5, 0.5];
    const rnd = () => seq.shift() ?? 0.9;
    const first = randomPersonName([], () => 0);
    expect(first).toMatch(/^[A-Z][a-z]+ [A-Z][a-z']+$/);
    // The first two draws collide with the existing name, so it must draw again.
    expect(randomPersonName([first.toUpperCase()], rnd)).not.toBe(first);
  });

  it("falls back to a numbered name when every pair is taken", () => {
    // rnd() = 0 always draws "Mike Smith"; once it is taken, a number keeps the name unique.
    expect(randomPersonName(["mike smith"], () => 0, 3)).toBe("Mike Smith 2");
    expect(randomPersonName(["Mike Smith", "Mike Smith 2"], () => 0, 3)).toBe("Mike Smith 3");
  });
});
