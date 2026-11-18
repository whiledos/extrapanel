import { describe, expect, it } from "vitest";
import { score } from "./search";

describe("palette search", () => {
  it("matches everything for an empty query", () => {
    expect(score("", "Dashboard")).toBeGreaterThan(0);
    expect(score("   ", "Dashboard")).toBeGreaterThan(0);
  });

  it("ranks prefix above substring above subsequence", () => {
    const prefix = score("sit", "Sites");
    const inside = score("ite", "Sites");
    const loose = score("sts", "Sites");
    expect(prefix).toBeGreaterThan(inside);
    expect(inside).toBeGreaterThan(loose);
    expect(loose).toBeGreaterThan(0);
  });

  it("is case-insensitive and rejects non-matches", () => {
    expect(score("DASH", "dashboard")).toBeGreaterThan(0);
    expect(score("xyz", "Sites")).toBe(0);
    expect(score("seti", "Sites")).toBe(0); // letters must appear in order
  });
});
