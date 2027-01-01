import { describe, expect, it } from "vite-plus/test";
import { getRegisteredDeviceDisplayName } from "../app-helpers";

describe("getRegisteredDeviceDisplayName", () => {
  it("prefers non-empty displayName", () => {
    expect(getRegisteredDeviceDisplayName({ name: "BLE", displayName: "Desk" })).toBe("Desk");
  });

  it("falls back to name when displayName absent or blank", () => {
    expect(getRegisteredDeviceDisplayName({ name: "BLE" })).toBe("BLE");
    expect(getRegisteredDeviceDisplayName({ name: "BLE", displayName: "  " })).toBe("BLE");
  });
});
