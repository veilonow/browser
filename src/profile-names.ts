const FIRST = [
  "Mike", "Sarah", "James", "Emma", "Daniel", "Olivia", "Lucas", "Sophia", "Ethan", "Mia",
  "Noah", "Ava", "Liam", "Chloe", "Adam", "Grace", "Ryan", "Laura", "Oscar", "Nina",
  "Leo", "Hannah", "Victor", "Julia", "Samuel", "Elena", "David", "Maya", "Hugo", "Clara",
  "Marco", "Isabel", "Tom", "Lena", "Alex", "Zoe", "Ben", "Ruby", "Omar", "Sara",
];
const LAST = [
  "Smith", "Johnson", "Brown", "Taylor", "Wilson", "Martin", "Garcia", "Lopez", "Miller", "Davis",
  "Moore", "Clark", "Lewis", "Walker", "Hall", "Young", "King", "Wright", "Scott", "Green",
  "Baker", "Adams", "Nelson", "Hill", "Campbell", "Mitchell", "Roberts", "Carter", "Phillips", "Evans",
  "Turner", "Torres", "Parker", "Collins", "Edwards", "Stewart", "Morris", "Murphy", "Cook", "O'Neil",
];

/** "Mike Smith"-style name not used by any profile in `taken` (compared case-insensitively). */
export function randomPersonName(taken: readonly string[], rnd: () => number = Math.random, tries = 50): string {
  const used = new Set(taken.map((t) => t.toLowerCase()));
  const pick = <T,>(list: readonly T[]) => list[Math.min(list.length - 1, Math.floor(rnd() * list.length))];
  let name = "";
  for (let i = 0; i < tries; i++) {
    name = `${pick(FIRST)} ${pick(LAST)}`;
    if (!used.has(name.toLowerCase())) return name;
  }
  for (let n = 2; ; n++) {
    if (!used.has(`${name} ${n}`.toLowerCase())) return `${name} ${n}`;
  }
}
