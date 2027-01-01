import {
  addFirstDevice,
  batteryLevelTestId,
  baseSeed,
  createSeededPage,
  expect,
  openDeviceMenu,
  test,
} from "../fixtures/app";

test("first launch shows no registered devices", async ({ page }) => {
  await expect(page.getByRole("heading", { name: "No devices registered" })).toBeVisible();
});

test("log level selection survives reopening and a new page", async ({ page, context }) => {
  await page.getByRole("button", { name: "Settings" }).click();
  const select = page.getByRole("combobox", { name: "Log level" });
  await expect(select).toBeEnabled();
  await select.click();
  await page.getByRole("option", { name: "Info", exact: true }).click();
  await expect(select).toHaveText("Info");
  await page.getByRole("button", { name: "Close", exact: true }).click();
  await page.getByRole("button", { name: "Settings" }).click();
  await expect(select).toHaveText("Info");
  const reopened = await createSeededPage(context, baseSeed);
  await reopened.getByRole("button", { name: "Settings" }).click();
  await expect(reopened.getByRole("combobox", { name: "Log level" })).toHaveText("Info");
  await reopened.close();
});

test("add device flow uses the canonical monitor command", async ({ page }) => {
  await addFirstDevice(page);
  await expect(page.getByTestId(batteryLevelTestId("kbd-1", "Central"))).toHaveText("87%");

  const monitorAddCalls = await page.evaluate(() =>
    window.__e2eTauriMock.getInvocations().filter((entry) => entry.cmd === "monitor_add_device"),
  );
  expect(monitorAddCalls).toHaveLength(1);
  expect(monitorAddCalls[0]?.args?.device).toEqual({ id: "kbd-1", name: "MockBoard One" });
});

test.describe("add device modal with no devices", () => {
  test.use({
    seed: {
      platform: "windows",
      availableDevices: [],
      batteryById: {},
    },
  });

  test("shows empty state when no devices are available", async ({ page }) => {
    await page.getByLabel("Add Device").click();
    await expect(page.getByRole("heading", { name: "Select Device" })).toBeVisible();
    await expect(page.getByText("No devices found")).toBeVisible();
  });
});

test("full monitor snapshots update battery information", async ({ page }) => {
  await addFirstDevice(page);
  await page.evaluate(() =>
    window.__e2eTauriMock.emitBatteryInfo("kbd-1", {
      battery_level: 42,
      user_description: "Central",
    }),
  );
  await expect(page.getByTestId(batteryLevelTestId("kbd-1", "Central"))).toHaveText("42%");
});

test("full monitor snapshots update disconnected state", async ({ page }) => {
  await addFirstDevice(page);
  await page.evaluate(() => window.__e2eTauriMock.emitMonitorStatus("kbd-1", false));
  await expect(page.getByLabel("Disconnected")).toBeVisible();

  await page.evaluate(() => window.__e2eTauriMock.emitMonitorStatus("kbd-1", true));
  await expect(page.getByLabel("Disconnected")).toHaveCount(0);
});

test("remove device uses the canonical monitor command", async ({ page }) => {
  await addFirstDevice(page);
  await openDeviceMenu(page, "MockBoard One");
  await page.getByRole("button", { name: "Remove" }).click();
  await expect(page.getByRole("heading", { name: "No devices registered" })).toBeVisible();

  const removeCalls = await page.evaluate(() =>
    window.__e2eTauriMock.getInvocations().filter((entry) => entry.cmd === "monitor_remove_device"),
  );
  expect(removeCalls).toHaveLength(1);
  expect(removeCalls[0]?.args?.id).toBe("kbd-1");
});

test("collapsed state is restored from the monitor snapshot", async ({ page, context }) => {
  await addFirstDevice(page);
  await page.getByRole("button", { name: "Collapse device" }).click();
  await expect(page.getByRole("button", { name: "Expand device" })).toBeVisible();

  const reloadedPage = await createSeededPage(context, {
    platform: "windows",
    availableDevices: [{ id: "kbd-1", name: "MockBoard One" }],
    batteryById: {
      "kbd-1": [{ battery_level: 87, user_description: "Central" }],
    },
  });
  await expect(reloadedPage.getByText("MockBoard One")).toBeVisible();
  await expect(reloadedPage.getByRole("button", { name: "Expand device" })).toBeVisible();
  await reloadedPage.close();
});

test.describe("taskbar battery selection", () => {
  test.use({
    seed: {
      ...baseSeed,
      batteryById: {
        "kbd-1": [
          { battery_level: null, user_description: null },
          { battery_level: 60, user_description: "Left" },
          { battery_level: 50, user_description: "Right" },
        ],
      },
    },
  });

  test("replaces the dongle with the right battery and remembers the pair", async ({ page }) => {
    await addFirstDevice(page);
    const central = page.getByTestId(batteryLevelTestId("kbd-1", "Central"));
    await expect(central).toHaveText("N/A");
    const hide = page.getByRole("button", { name: "Hide Central" });
    const settings = page.getByRole("button", { name: "Settings" });
    await settings.hover();
    await expect(hide).toHaveCSS("opacity", "0");
    await central.hover();
    await expect(hide).toHaveCSS("opacity", "1");
    await hide.click();
    await expect(central).toBeHidden();
    await page.reload();
    await expect(page.getByTestId(batteryLevelTestId("kbd-1", "Left"))).toHaveText("60%");
    await expect(page.getByTestId(batteryLevelTestId("kbd-1", "Right"))).toHaveText("50%");
    await expect(central).toBeHidden();
    const summary = page.getByText("1 hidden part", { exact: true });
    const chevron = summary.locator("svg");
    await settings.hover();
    await expect(chevron).toHaveCSS("opacity", "0");
    await summary.hover();
    await expect(chevron).toHaveCSS("opacity", "1");
    await summary.click();
    await settings.hover();
    await expect(chevron).toHaveCSS("opacity", "1");
    await expect(central).toBeVisible();
    await expect(central).toHaveText("N/A");
    await central.hover();
    await page.getByRole("button", { name: "Show Central" }).click();
    await expect(page.getByText("1 hidden part")).toHaveCount(0);
    await expect(central).toBeVisible();

    await page.getByRole("button", { name: "Hide Left" }).click();
    await page.getByText("1 hidden part", { exact: true }).click();
    const hidden = page.locator("details");
    await expect(hidden.getByText("Left", { exact: true })).toBeVisible();
    await expect(hidden.getByText("60%")).toBeVisible();
  });

  test("keeps keyboard focus when hiding and restoring a battery", async ({ page }) => {
    await addFirstDevice(page);
    const hide = page.getByRole("button", { name: "Hide Left" });
    await hide.press("Enter");
    const summary = page.getByText("1 hidden part", { exact: true });
    await expect(summary).toBeFocused();
    await summary.press("Enter");
    await page.getByRole("button", { name: "Show Left" }).press("Enter");
    await expect(hide).toBeFocused();
  });

  test("keeps the keyboard out of device controls while viewing history", async ({ page }) => {
    await addFirstDevice(page);
    const chart = page.getByRole("button", { name: "Show battery history chart" });
    await chart.press("Enter");
    await expect(page.getByRole("button", { name: "Chart settings" })).toBeFocused();
    await page.keyboard.press("Tab");
    await expect(page.getByRole("button", { name: "Close", exact: true })).toBeFocused();
    await page.keyboard.press("Enter");
    await expect(chart).toBeFocused();
  });
});

test.describe("numeric monitor reload", () => {
  test.use({
    seed: {
      ...baseSeed,
      config: { fetchInterval: 200 },
      registeredDevices: [
        {
          id: "kbd-1",
          name: "MockBoard One",
          isDisconnected: false,
          batteryInfos: [{ battery_level: 87, user_description: "Central" }],
        },
      ],
    },
  });

  test("refreshes battery info without frontend polling", async ({ page }) => {
    await expect(page.getByTestId(batteryLevelTestId("kbd-1", "Central"))).toHaveText("87%");
    await page.evaluate(() => {
      window.__e2eTauriMock.setBatteryInfo("kbd-1", [
        { battery_level: 63, user_description: "Central" },
      ]);
    });
    await page.getByRole("button", { name: "Reload" }).click();
    await expect(page.getByTestId(batteryLevelTestId("kbd-1", "Central"))).toHaveText("63%");

    const reloadCalls = await page.evaluate(() =>
      window.__e2eTauriMock.getInvocations().filter((entry) => entry.cmd === "monitor_reload"),
    );
    expect(reloadCalls).toHaveLength(1);
  });
});

test("battery history chart accepts backend history events", async ({ page }) => {
  await addFirstDevice(page);
  await page
    .locator("div.group")
    .filter({ has: page.getByText("MockBoard One") })
    .hover();
  await page.getByRole("button", { name: "Show battery history chart" }).click();
  await expect(page.getByText("No history recorded yet")).toBeVisible();

  await page.evaluate(() => {
    window.__e2eTauriMock.appendHistory("MockBoard One", "kbd-1", [
      {
        timestamp: new Date().toISOString(),
        user_description: "Central",
        battery_level: 48,
      },
    ]);
  });
  await expect(page.getByText("No history recorded yet")).toHaveCount(0);
});
