import { describe, expect, it } from "vitest";
import { formatBytes, formatDuration, jobDuration, percent } from "./format";

describe("format", () => {
  it("formats bytes with sensible precision", () => {
    expect(formatBytes(0)).toBe("0\u00a0B");
    expect(formatBytes(512)).toBe("512\u00a0B");
    expect(formatBytes(1536)).toBe("1.5\u00a0KB");
    expect(formatBytes(1024 ** 3 * 16)).toBe("16.0\u00a0GB");
    expect(formatBytes(1024 ** 3 * 250)).toBe("250\u00a0GB");
    expect(formatBytes(Number.NaN)).toBe("0\u00a0B");
  });

  it("formats durations with two units", () => {
    expect(formatDuration(42)).toBe("42s");
    expect(formatDuration(7 * 60 + 5)).toBe("7m");
    expect(formatDuration(5 * 3600 + 12 * 60)).toBe("5h 12m");
    expect(formatDuration(3 * 86400 + 4 * 3600 + 59)).toBe("3d 4h");
    expect(formatDuration(-5)).toBe("0s");
  });

  it("clamps percentages", () => {
    expect(percent(50, 200)).toBe(25);
    expect(percent(5, 0)).toBe(0);
    expect(percent(300, 100)).toBe(100);
  });

  it("measures job duration", () => {
    expect(jobDuration(null, null, 100)).toBe("—");
    expect(jobDuration(100, 100, 200)).toBe("<1s");
    expect(jobDuration(100, 135, 200)).toBe("35s");
    expect(jobDuration(100, null, 224)).toBe("2m 4s");
  });
});
