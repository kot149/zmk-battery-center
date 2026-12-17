import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vite-plus/test";
import { platform, version } from "@tauri-apps/plugin-os";
import App from "@/app";
import { ThemeProvider } from "@/providers/theme-provider";
import { defaultConfig, TrayIconComponent, type Config } from "@/utils/config";
import type { RegisteredDevice } from "@/utils/app-helpers";

const mocks = vi.hoisted(() => ({
  invoke: vi.fn(async (..._args: unknown[]): Promise<unknown> => undefined),
  resizeWindowToContent: vi.fn(async () => undefined),
  moveWindowToTrayCenter: vi.fn(async () => undefined),
  listBatteryDevices: vi.fn(async () => [{ id: "kbd-2", name: "Available Keyboard" }]),
  isUpdateDismissed: vi.fn(async (_version: string) => false),
  dismissUpdateVersion: vi.fn(async (_version: string) => undefined),
  context: {
    config: null as unknown as Config,
    setConfig: vi.fn(),
    isConfigLoaded: true,
    isMonitorHydrationSettled: true,
    monitorError: null as string | null,
    registeredDevices: [] as RegisteredDevice[],
    isDeviceLoaded: true,
    addDevice: vi.fn(async () => undefined),
    removeDevice: vi.fn(async () => undefined),
    setDeviceDisplayName: vi.fn(async () => undefined),
    setPartLabel: vi.fn(async () => undefined),
    setDeviceCollapsed: vi.fn(async () => undefined),
    reorderDevices: vi.fn(async () => undefined),
    reloadMonitor: vi.fn(async () => undefined),
  },
}));

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => mocks.invoke(...args),
}));

vi.mock("@/utils/ble", () => ({
  listBatteryDevices: () => mocks.listBatteryDevices(),
}));

vi.mock("@/providers/config-provider", () => ({
  useConfigContext: () => mocks.context,
}));

vi.mock("@/hooks/use-window-events", () => ({
  useWindowEvents: vi.fn(),
}));

vi.mock("@/utils/window", () => ({
  resizeWindowToContent: () => mocks.resizeWindowToContent(),
  moveWindowToTrayCenter: () => mocks.moveWindowToTrayCenter(),
}));

vi.mock("@/utils/update", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/utils/update")>()),
  isUpdateDismissed: mocks.isUpdateDismissed,
  dismissUpdateVersion: mocks.dismissUpdateVersion,
}));

function device(id: string, name: string): RegisteredDevice {
  return {
    id,
    name,
    batteryInfos: [{ battery_level: 87, user_description: "Central" }],
    isDisconnected: false,
    isCollapsed: false,
  };
}

function renderApp() {
  return render(
    <ThemeProvider defaultTheme="dark">
      <App />
    </ThemeProvider>,
  );
}

describe("App", () => {
  beforeEach(() => {
    vi.mocked(version).mockReset();
    vi.mocked(platform).mockReset();
    mocks.context.config = { ...defaultConfig };
    mocks.context.setConfig.mockReset();
    mocks.context.isConfigLoaded = true;
    mocks.context.isMonitorHydrationSettled = true;
    mocks.context.monitorError = null;
    mocks.context.registeredDevices = [];
    mocks.context.isDeviceLoaded = true;
    mocks.context.addDevice.mockReset();
    mocks.context.addDevice.mockResolvedValue(undefined);
    mocks.context.removeDevice.mockReset();
    mocks.context.removeDevice.mockResolvedValue(undefined);
    mocks.context.setDeviceDisplayName.mockReset();
    mocks.context.setDeviceDisplayName.mockResolvedValue(undefined);
    mocks.context.setPartLabel.mockReset();
    mocks.context.setPartLabel.mockResolvedValue(undefined);
    mocks.context.setDeviceCollapsed.mockReset();
    mocks.context.setDeviceCollapsed.mockResolvedValue(undefined);
    mocks.context.reorderDevices.mockReset();
    mocks.context.reorderDevices.mockResolvedValue(undefined);
    mocks.context.reloadMonitor.mockReset();
    mocks.context.reloadMonitor.mockResolvedValue(undefined);
    mocks.invoke.mockReset();
    mocks.invoke.mockImplementation(async (command: unknown) => {
      if (command === "get_log_level_state") return { level: "warn", generation: 0 };
      return command === "check_for_update" ? null : undefined;
    });
    mocks.resizeWindowToContent.mockClear();
    mocks.moveWindowToTrayCenter.mockClear();
    mocks.listBatteryDevices.mockReset();
    mocks.listBatteryDevices.mockResolvedValue([{ id: "kbd-2", name: "Available Keyboard" }]);
    mocks.isUpdateDismissed.mockReset();
    mocks.isUpdateDismissed.mockResolvedValue(false);
    mocks.dismissUpdateVersion.mockReset();
    mocks.dismissUpdateVersion.mockResolvedValue(undefined);
  });

  it("renders canonical devices and signals readiness after hydration", async () => {
    mocks.context.registeredDevices = [device("kbd-1", "Keyboard")];
    renderApp();

    expect(screen.getByText("Keyboard")).toBeTruthy();
    await waitFor(() =>
      expect(mocks.invoke).toHaveBeenCalledWith("window_ready", { width: 0, height: 0 }),
    );
    expect(mocks.resizeWindowToContent).not.toHaveBeenCalled();
    expect(mocks.moveWindowToTrayCenter).not.toHaveBeenCalled();
  });

  it("loads settings when opened", async () => {
    const user = userEvent.setup();
    renderApp();

    await user.click(screen.getByRole("button", { name: "Settings" }));

    await waitFor(() => {
      expect(screen.getByText("Auto start at login")).toBeTruthy();
    });
    const updateSwitch = screen.getByRole("switch", {
      name: "Check for zmk-battery-center update",
    });
    expect(updateSwitch.getAttribute("data-state")).toBe("unchecked");
    await user.click(updateSwitch);
    const updateConfig = mocks.context.setConfig.mock.calls[0]?.[0] as (config: Config) => Config;
    expect(updateConfig(defaultConfig).updateCheckEnabled).toBe(true);
  });

  it("lets Windows 11 users add a battery component to a saved app-only selection", async () => {
    const user = userEvent.setup();
    vi.mocked(version).mockReturnValue("10.0.22000");
    mocks.context.config = { ...defaultConfig, trayIconComponents: [TrayIconComponent.AppIcon] };
    renderApp();
    await user.click(screen.getByRole("button", { name: "Settings" }));

    await screen.findByText("Taskbar components");
    expect(screen.getByRole("switch", { name: "App icon" }).hasAttribute("disabled")).toBe(true);
    await user.click(screen.getByRole("switch", { name: "Battery percentage" }));
    const update = mocks.context.setConfig.mock.calls[0][0] as (config: Config) => Config;
    expect(update(mocks.context.config).trayIconComponents).toEqual([
      TrayIconComponent.AppIcon,
      TrayIconComponent.BatteryPercent,
    ]);
  });

  it("lets the user add taskbar components but keeps the last one selected", async () => {
    const user = userEvent.setup();
    vi.mocked(version).mockReturnValue("10.0.22631");
    mocks.context.config = {
      ...defaultConfig,
      trayIconComponents: [TrayIconComponent.BatteryIcon],
    };
    renderApp();
    await user.click(screen.getByRole("button", { name: "Settings" }));

    const battery = await screen.findByRole("switch", { name: "Battery icon" });
    expect(battery.hasAttribute("disabled")).toBe(true);
    await user.click(screen.getByRole("switch", { name: "App icon" }));
    const update = mocks.context.setConfig.mock.calls[0][0] as (config: Config) => Config;
    expect(update(mocks.context.config).trayIconComponents).toEqual([
      TrayIconComponent.BatteryIcon,
      TrayIconComponent.AppIcon,
    ]);
  });

  it("keeps macOS tray components editable", async () => {
    vi.mocked(platform).mockReturnValue("macos");
    mocks.context.config = { ...defaultConfig, trayIconComponents: [TrayIconComponent.RoleLabel] };
    const user = userEvent.setup();
    renderApp();
    await user.click(screen.getByRole("button", { name: "Settings" }));

    await screen.findByText("Tray icon components");
    await user.click(screen.getByRole("switch", { name: "App icon" }));
    const update = mocks.context.setConfig.mock.calls[0][0] as (config: Config) => Config;
    expect(update(mocks.context.config).trayIconComponents).toContain(TrayIconComponent.AppIcon);
  });

  it("hides taskbar components on Windows 10", async () => {
    const user = userEvent.setup();
    vi.mocked(version).mockReturnValue("10.0.19045");
    renderApp();
    await user.click(screen.getByRole("button", { name: "Settings" }));

    await screen.findByText("Auto start at login");
    expect(screen.queryByRole("switch", { name: "App icon" })).toBeNull();
  });

  it("shows logging controls without a heading", async () => {
    const user = userEvent.setup();
    mocks.invoke.mockImplementation(async (command: unknown) => {
      if (command === "get_log_level_state") return { level: "info", generation: 0 };
      return null;
    });
    renderApp();
    await user.click(screen.getByRole("button", { name: "Settings" }));
    const select = await screen.findByRole("combobox", { name: "Log level" });
    await waitFor(() => expect(select.textContent).toBe("Info"));
    expect(screen.queryByRole("heading", { name: "Logging" })).toBeNull();
    const logging = select.parentElement!.parentElement!;
    expect(logging.querySelector("p")).toBeNull();
  });

  it("keeps the selected log level when saving fails", async () => {
    const scroll = vi.fn();
    const previousScroll = HTMLElement.prototype.scrollIntoView;
    HTMLElement.prototype.scrollIntoView = scroll;
    try {
      const user = userEvent.setup();
      mocks.invoke.mockImplementation(async (command: unknown) => {
        if (command === "get_log_level_state") return { level: "warn", generation: 0 };
        if (command === "set_log_level") throw new Error("Could not save log level");
        return null;
      });
      renderApp();
      await user.click(screen.getByRole("button", { name: "Settings" }));
      const select = await screen.findByRole("combobox", { name: "Log level" });
      await waitFor(() => expect(select.textContent).toBe("Warn"));
      select.focus();
      await user.keyboard("{ArrowDown}");
      await user.click(await screen.findByRole("option", { name: "Debug" }));
      expect((await screen.findByRole("alert")).textContent).toContain("Could not save log level");
      expect(select.textContent).toBe("Warn");
    } finally {
      if (previousScroll) HTMLElement.prototype.scrollIntoView = previousScroll;
      else Reflect.deleteProperty(HTMLElement.prototype, "scrollIntoView");
    }
  });

  it("reveals the window when monitor hydration fails", async () => {
    mocks.context.isConfigLoaded = false;
    mocks.context.isDeviceLoaded = false;
    mocks.context.isMonitorHydrationSettled = true;
    mocks.context.monitorError = "Failed to load monitor state: backend unavailable";

    renderApp();

    expect(screen.getByRole("alert").textContent).toContain("backend unavailable");
    await waitFor(() =>
      expect(mocks.invoke).toHaveBeenCalledWith("window_ready", { width: 0, height: 0 }),
    );
  });

  it("sends measured content dimensions with readiness", async () => {
    const width = vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockReturnValue(360);
    const height = vi.spyOn(HTMLElement.prototype, "clientHeight", "get").mockReturnValue(240);
    try {
      renderApp();
      await waitFor(() =>
        expect(mocks.invoke).toHaveBeenCalledWith("window_ready", { width: 360, height: 240 }),
      );
    } finally {
      width.mockRestore();
      height.mockRestore();
    }
  });

  it("waits for hydration before signaling readiness", async () => {
    mocks.context.isMonitorHydrationSettled = false;
    renderApp();
    expect(mocks.invoke.mock.calls.filter(([command]) => command === "window_ready")).toHaveLength(
      0,
    );
  });

  it("resizes subsequent layouts without revealing the window again", async () => {
    const user = userEvent.setup();
    renderApp();
    await waitFor(() =>
      expect(
        mocks.invoke.mock.calls.filter(([command]) => command === "window_ready"),
      ).toHaveLength(1),
    );

    await user.click(screen.getByRole("button", { name: "Settings" }));
    await waitFor(() => expect(mocks.resizeWindowToContent).toHaveBeenCalled());
    expect(mocks.invoke.mock.calls.filter(([command]) => command === "window_ready")).toHaveLength(
      1,
    );
  });

  it("retries readiness after a native reveal error", async () => {
    let attempts = 0;
    mocks.invoke.mockImplementation(async (command: unknown) => {
      if (command === "check_for_update") return null;
      if (command === "window_ready" && attempts++ === 0) throw new Error("reveal failed");
      return undefined;
    });

    renderApp();

    await waitFor(() =>
      expect(
        mocks.invoke.mock.calls.filter(([command]) => command === "window_ready"),
      ).toHaveLength(2),
    );
  });

  it("shows an available update and resizes after it arrives", async () => {
    mocks.context.config = { ...defaultConfig, updateCheckEnabled: true };
    let resolveUpdate!: (value: { version: string; releaseUrl: string }) => void;
    const update = new Promise<{ version: string; releaseUrl: string }>((resolve) => {
      resolveUpdate = resolve;
    });
    mocks.invoke.mockImplementation(async (command: unknown) =>
      command === "check_for_update" ? update : undefined,
    );
    renderApp();
    const status = screen.getByRole("status");
    expect(status.textContent).toBe("");

    await waitFor(() =>
      expect(
        mocks.invoke.mock.calls.filter(([command]) => command === "window_ready"),
      ).toHaveLength(1),
    );
    resolveUpdate({ version: "0.13.0", releaseUrl: "https://example.com/release" });

    expect(await screen.findByRole("button", { name: "Open release v0.13.0" })).toBeTruthy();
    expect(status.textContent).toBe("Update available: zmk-battery-center v0.13.0.");
    await waitFor(() => expect(mocks.resizeWindowToContent).toHaveBeenCalled());
    expect(
      mocks.invoke.mock.calls.filter(([command]) => command === "check_for_update"),
    ).toHaveLength(1);
  });

  it("dismisses an update and keeps that version hidden on the next mount", async () => {
    mocks.context.config = { ...defaultConfig, updateCheckEnabled: true };
    const user = userEvent.setup();
    mocks.invoke.mockImplementation(async (command: unknown) =>
      command === "check_for_update"
        ? { version: "0.13.0", releaseUrl: "https://example.com/release" }
        : undefined,
    );
    const first = renderApp();
    await user.click(await screen.findByRole("button", { name: "Dismiss update v0.13.0" }));
    expect(mocks.dismissUpdateVersion).toHaveBeenCalledWith("0.13.0");
    expect(screen.queryByText("zmk-battery-center v0.13.0 is available")).toBeNull();

    first.unmount();
    mocks.isUpdateDismissed.mockResolvedValue(true);
    renderApp();
    await waitFor(() => expect(mocks.isUpdateDismissed).toHaveBeenCalledTimes(2));
    expect(screen.queryByText("zmk-battery-center v0.13.0 is available")).toBeNull();
  });

  it("does not check for updates while disabled", async () => {
    renderApp();
    await waitFor(() =>
      expect(mocks.invoke).toHaveBeenCalledWith("window_ready", { width: 0, height: 0 }),
    );
    expect(
      mocks.invoke.mock.calls.filter(([command]) => command === "check_for_update"),
    ).toHaveLength(0);
    expect(screen.queryByText("zmk-battery-center v0.13.0 is available")).toBeNull();
  });

  it("hides an already fetched update when disabled", async () => {
    mocks.context.config = { ...defaultConfig, updateCheckEnabled: true };
    mocks.invoke.mockImplementation(async (command: unknown) =>
      command === "check_for_update"
        ? { version: "0.13.0", releaseUrl: "https://example.com/release" }
        : undefined,
    );
    const view = renderApp();
    expect(await screen.findByText("zmk-battery-center v0.13.0 is available")).toBeTruthy();

    mocks.context.config = { ...defaultConfig, updateCheckEnabled: false };
    view.rerender(
      <ThemeProvider defaultTheme="dark">
        <App />
      </ThemeProvider>,
    );
    expect(screen.queryByText("zmk-battery-center v0.13.0 is available")).toBeNull();
  });

  it("adds a device through the narrow monitor command", async () => {
    const user = userEvent.setup();
    renderApp();

    await user.click(screen.getAllByRole("button", { name: "Add Device" })[0]!);
    await waitFor(() =>
      expect(screen.getByRole("heading", { name: "Select Device" })).toBeTruthy(),
    );
    await user.click(screen.getByRole("button", { name: "Available Keyboard" }));

    await waitFor(() => {
      expect(mocks.context.addDevice).toHaveBeenCalledWith({
        id: "kbd-2",
        name: "Available Keyboard",
      });
    });
  });

  it("routes device presentation changes to narrow monitor commands", async () => {
    const user = userEvent.setup();
    mocks.context.registeredDevices = [device("kbd-1", "Keyboard"), device("kbd-2", "Second")];
    renderApp();

    await user.click(screen.getAllByRole("button", { name: "Edit device display name" })[0]!);
    const nameField = screen.getByDisplayValue("Keyboard");
    await user.clear(nameField);
    await user.keyboard("Desk keyboard{Enter}");
    expect(mocks.context.setDeviceDisplayName).toHaveBeenCalledWith("kbd-1", "Desk keyboard");

    await user.click(screen.getAllByRole("button", { name: "Collapse device" })[0]!);
    expect(mocks.context.setDeviceCollapsed).toHaveBeenCalledWith("kbd-1", true);

    const secondRow = screen.getByText("Second").closest(".group");
    expect(secondRow).not.toBeNull();
    await user.hover(secondRow!);
    await user.click(within(secondRow as HTMLElement).getByRole("button", { name: "Open menu" }));
    await user.click(screen.getByRole("button", { name: "Move Up" }));
    expect(mocks.context.reorderDevices).toHaveBeenCalledWith(["kbd-2", "kbd-1"]);
  });

  it("routes remove and reload actions to monitor commands", async () => {
    const user = userEvent.setup();
    mocks.context.config = { ...defaultConfig, fetchInterval: 10_000 };
    mocks.context.registeredDevices = [device("kbd-1", "Keyboard")];
    renderApp();

    await user.hover(screen.getByText("Keyboard").closest(".group")!);
    await user.click(screen.getByRole("button", { name: "Open menu" }));
    await user.click(screen.getByRole("button", { name: "Remove" }));
    expect(mocks.context.removeDevice).toHaveBeenCalledWith("kbd-1");

    await user.click(screen.getByRole("button", { name: "Reload" }));
    expect(mocks.context.reloadMonitor).toHaveBeenCalledOnce();
  });
});
