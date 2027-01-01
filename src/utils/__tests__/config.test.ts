import { describe, expect, it } from "vite-plus/test";
import { clampBatteryThreshold, isWindows11OrLater } from "../config";

describe("config utils", () => {
  it.each([
    ["10.0.19045", false],
    ["10.0.22000", true],
    ["10.0.22631", true],
  ] as const)("detects Windows 11 or later for %s", (os, expected) => {
    expect(isWindows11OrLater(os)).toBe(expected);
  });

  it("clampBatteryThreshold clamps and rounds out-of-range values", () => {
    expect(clampBatteryThreshold(0, 20)).toBe(1);
    expect(clampBatteryThreshold(100, 95)).toBe(99);
    expect(clampBatteryThreshold(50.6, 20)).toBe(51);
    expect(clampBatteryThreshold(Number.NaN, 30)).toBe(30);
    expect(clampBatteryThreshold(Number.POSITIVE_INFINITY, 30)).toBe(30);
  });

  it("clampBatteryThreshold honors custom min/max bounds", () => {
    expect(clampBatteryThreshold(50, 20, { max: 40 })).toBe(40);
    expect(clampBatteryThreshold(10, 80, { min: 50 })).toBe(50);
    expect(clampBatteryThreshold(60, 20, { min: 30, max: 70 })).toBe(60);
  });
});
