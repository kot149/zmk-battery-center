import { useState } from "react";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vite-plus/test";
import type { RegisteredDevice } from "@/utils/app-helpers";
import RegisteredDevicesPanel from "../registered-devices-panel";

vi.mock("../battery-history-chart", () => ({
  default: ({ onClose }: { onClose: () => void }) => (
    <button type="button" onClick={onClose} aria-label="Close mocked chart">
      Close Chart
    </button>
  ),
}));

const sampleDevice: RegisteredDevice = {
  id: "dev-1",
  name: "MockBoard",
  isDisconnected: false,
  isCollapsed: false,
  batteryInfos: [{ battery_level: 55, user_description: "Central" }],
};

function panelActions() {
  return {
    onRemoveDevice: vi.fn(),
    onSetDeviceDisplayName: vi.fn(),
    onSetPartLabel: vi.fn(),
    onSetPartHidden: vi.fn(),
    onSetDeviceCollapsed: vi.fn(),
    onReorderDevices: vi.fn(),
  };
}

function ControlledCollapseHarness({ initialDevices }: { initialDevices: RegisteredDevice[] }) {
  const [registeredDevices, setRegisteredDevices] = useState(initialDevices);
  const [visible, setVisible] = useState(true);

  return (
    <>
      <button type="button" onClick={() => setVisible((prev) => !prev)}>
        Toggle Panel
      </button>
      {visible ? (
        <RegisteredDevicesPanel
          registeredDevices={registeredDevices}
          {...panelActions()}
          onSetDeviceCollapsed={(id, isCollapsed) =>
            setRegisteredDevices((devices) =>
              devices.map((device) => (device.id === id ? { ...device, isCollapsed } : device)),
            )
          }
        />
      ) : null}
    </>
  );
}

async function openDeviceMenu(user: ReturnType<typeof userEvent.setup>, deviceName: string) {
  const row = screen.getByText(deviceName).closest(".group");
  expect(row).not.toBeNull();
  await user.hover(row!);
  await user.click(within(row as HTMLElement).getByRole("button", { name: "Open menu" }));
}

describe("RegisteredDevicesPanel", () => {
  it("restores only the selected battery when three labels read Central", async () => {
    const onSetPartHidden = vi.fn();
    const device = {
      ...sampleDevice,
      batteryInfos: [
        { battery_level: 60, user_description: null },
        { battery_level: 50, user_description: null, part_id: "~2:" },
        { battery_level: 40, user_description: "Central", part_id: "~1:Central" },
      ],
      hiddenBatteryParts: ["~2:"],
    };
    const user = userEvent.setup();
    render(
      <RegisteredDevicesPanel
        registeredDevices={[device]}
        {...panelActions()}
        onSetPartHidden={onSetPartHidden}
      />,
    );
    await user.click(screen.getByText("1 hidden part"));
    const details = screen.getByText("1 hidden part").closest("details")!;
    expect(within(details).getByText("50%")).toBeTruthy();
    expect(within(details).queryByText("60%")).toBeNull();
    expect(within(details).queryByText("40%")).toBeNull();
    await user.click(within(details).getByRole("button", { name: "Show Central" }));
    expect(onSetPartHidden).toHaveBeenCalledWith(device.id, "~2:", false);
  });

  it("renders device rows with battery percentage", () => {
    render(<RegisteredDevicesPanel registeredDevices={[sampleDevice]} {...panelActions()} />);
    expect(screen.getByText("MockBoard")).toBeTruthy();
    expect(screen.getByTestId("device-battery-level-dev-1-Central").textContent).toBe("55%");
  });

  it("requests removal of the selected device", async () => {
    const user = userEvent.setup();
    const onRemoveDevice = vi.fn();
    render(
      <RegisteredDevicesPanel
        registeredDevices={[sampleDevice]}
        {...panelActions()}
        onRemoveDevice={onRemoveDevice}
      />,
    );

    await openDeviceMenu(user, "MockBoard");
    await user.click(screen.getByRole("button", { name: "Remove" }));

    expect(onRemoveDevice).toHaveBeenCalledWith(sampleDevice);
    expect(screen.queryByRole("button", { name: "Remove" })).toBeNull();
  });

  it("renders disconnected badge when device is marked disconnected", () => {
    render(
      <RegisteredDevicesPanel
        registeredDevices={[{ ...sampleDevice, isDisconnected: true }]}
        {...panelActions()}
      />,
    );

    expect(screen.getByLabelText("Disconnected")).toBeTruthy();
  });

  it("renders 'No battery information' when batteryInfos is empty", () => {
    render(
      <RegisteredDevicesPanel
        registeredDevices={[{ ...sampleDevice, batteryInfos: [] }]}
        {...panelActions()}
      />,
    );

    expect(screen.getByText("No battery information")).toBeTruthy();
  });

  it("renders N/A when battery level is null", () => {
    render(
      <RegisteredDevicesPanel
        registeredDevices={[
          { ...sampleDevice, batteryInfos: [{ battery_level: null, user_description: "Central" }] },
        ]}
        {...panelActions()}
      />,
    );

    expect(screen.getByTestId("device-battery-level-dev-1-Central").textContent).toBe("N/A");
  });

  it.each([
    ["Beta", "Move Up", ["b", "a", "c"]],
    ["Beta", "Move Down", ["a", "c", "b"]],
  ] as const)("requests the full device order for %s: %s", async (name, action, ids) => {
    const user = userEvent.setup();
    const devices = [
      { ...sampleDevice, id: "a", name: "Alpha" },
      { ...sampleDevice, id: "b", name: "Beta" },
      { ...sampleDevice, id: "c", name: "Gamma" },
    ];
    const actions = panelActions();
    render(<RegisteredDevicesPanel registeredDevices={devices} {...actions} />);

    await openDeviceMenu(user, name);
    await user.click(screen.getByRole("button", { name: action }));

    expect(actions.onReorderDevices).toHaveBeenCalledWith(ids);
    expect(screen.queryByRole("button", { name: "Remove" })).toBeNull();
  });

  it("closes the menu when clicking outside overlay", async () => {
    const user = userEvent.setup();
    render(<RegisteredDevicesPanel registeredDevices={[sampleDevice]} {...panelActions()} />);

    await openDeviceMenu(user, "MockBoard");
    expect(screen.getByRole("button", { name: "Remove" })).toBeTruthy();

    const overlay = document.querySelector(".fixed.inset-0.z-0") as HTMLElement | null;
    expect(overlay).not.toBeNull();
    await user.click(overlay!);
    expect(screen.queryByRole("button", { name: "Remove" })).toBeNull();
  });

  it("commits a custom device display name for the selected device", async () => {
    const user = userEvent.setup();
    const actions = panelActions();
    render(<RegisteredDevicesPanel registeredDevices={[sampleDevice]} {...actions} />);

    await user.click(screen.getByRole("button", { name: "Edit device display name" }));
    const field = screen.getByDisplayValue("MockBoard");
    await user.clear(field);
    await user.keyboard("Custom KB{Enter}");

    expect(actions.onSetDeviceDisplayName).toHaveBeenCalledWith(sampleDevice.id, "Custom KB");
  });

  it("commits a custom label for the selected battery part", async () => {
    const user = userEvent.setup();
    const actions = panelActions();
    const dual: RegisteredDevice = {
      ...sampleDevice,
      batteryInfos: [
        { battery_level: 40, user_description: null },
        { battery_level: 60, user_description: "Peripheral" },
      ],
    };
    render(<RegisteredDevicesPanel registeredDevices={[dual]} {...actions} />);

    const editButtons = screen.getAllByRole("button", { name: "Edit battery part label" });
    expect(screen.getByText("Peripheral")).toBeTruthy();
    await user.click(editButtons[1]);

    const field = screen.getByDisplayValue("Peripheral");
    await user.clear(field);
    await user.keyboard("Right hand{Enter}");

    expect(actions.onSetPartLabel).toHaveBeenCalledWith(dual.id, "Peripheral", "Right hand");
  });

  it("opens and closes chart while notifying parent callback", async () => {
    const user = userEvent.setup();
    const onChartOpenChange = vi.fn();
    render(
      <RegisteredDevicesPanel
        registeredDevices={[sampleDevice]}
        {...panelActions()}
        onChartOpenChange={onChartOpenChange}
      />,
    );

    const row = screen.getByText("MockBoard").closest(".group");
    expect(row).not.toBeNull();
    await user.hover(row!);
    await user.click(screen.getByRole("button", { name: "Show battery history chart" }));

    await waitFor(() => {
      expect(screen.getByRole("button", { name: "Close mocked chart" })).toBeTruthy();
    });
    expect(onChartOpenChange).toHaveBeenCalledWith(true);

    await user.click(screen.getByRole("button", { name: "Close mocked chart" }));
    expect(onChartOpenChange).toHaveBeenCalledWith(false);
  });

  it("keeps collapse state when remounted with controlled state", async () => {
    const user = userEvent.setup();
    render(<ControlledCollapseHarness initialDevices={[sampleDevice]} />);

    expect(screen.getByText("55%")).toBeTruthy();
    await user.click(screen.getByRole("button", { name: "Collapse device" }));
    expect(screen.queryByText("55%")).toBeNull();

    await user.click(screen.getByRole("button", { name: "Toggle Panel" }));
    expect(screen.queryByText("MockBoard")).toBeNull();

    await user.click(screen.getByRole("button", { name: "Toggle Panel" }));
    expect(screen.queryByText("55%")).toBeNull();
    expect(screen.getByRole("button", { name: "Expand device" })).toBeTruthy();
  });

  it("uses container gap without margin for collapsed spacing", async () => {
    const user = userEvent.setup();
    render(<ControlledCollapseHarness initialDevices={[sampleDevice]} />);

    const collapseButton = screen.getByRole("button", { name: "Collapse device" });
    const expandedHeaderRow = collapseButton.closest("div");
    const expandedContentRow = screen.getByTestId("device-battery-row-dev-1-Central").parentElement;
    const expandedStack = expandedHeaderRow?.parentElement;
    expect(expandedStack?.className).toContain("gap-2");
    expect(expandedStack?.children).toHaveLength(2);
    expect(expandedStack?.children[0]).toBe(expandedHeaderRow);
    expect(expandedStack?.children[1]).toBe(expandedContentRow);

    await user.click(collapseButton);

    const expandButton = screen.getByRole("button", { name: "Expand device" });
    const collapsedHeaderRow = expandButton.closest("div");
    const collapsedStack = collapsedHeaderRow?.parentElement;
    expect(collapsedStack?.className).toContain("gap-2");
    expect(collapsedStack?.children).toHaveLength(1);
  });
});
