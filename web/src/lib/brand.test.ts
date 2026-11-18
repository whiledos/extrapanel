import { describe, expect, it } from "vitest";
import { brandCss, inkOnLight, luminance, readableOn } from "./brand";

describe("branding colours", () => {
  it("picks text that stays readable on the accent", () => {
    expect(readableOn("#ffffff")).toBe("#000000");
    expect(readableOn("#78abdd")).toBe("#000000");
    expect(readableOn("#1c3a5e")).toBe("#ffffff");
    expect(readableOn("#000000")).toBe("#ffffff");
  });

  it("darkens an accent until it reads as text on white", () => {
    for (const accent of ["#78abdd", "#ffe14d", "#7fffd4"]) {
      expect(luminance(inkOnLight(accent))).toBeLessThanOrEqual(0.17);
    }
    // a colour that is dark enough already stays as it is
    expect(inkOnLight("#1c5a95")).toBe("#1c5a95");
  });

  it("emits rules for both themes, and nothing for the default or for junk", () => {
    const css = brandCss("#3b82f6");
    expect(css).toContain(':root[data-theme="dark"]{--accent:#3b82f6');
    expect(css).toContain("--accent-ink:");
    expect(brandCss(null)).toBe("");
    expect(brandCss("red")).toBe("");
    expect(brandCss("#3b82f6;}body{display:none")).toBe("");
  });
});
