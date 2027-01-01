import { chromium, type Browser, type Page } from "@playwright/test";
import type { Monitor } from "@tauri-apps/api/window";
import { spawn, execFile } from "node:child_process";
import { promisify } from "node:util";
import { existsSync } from "node:fs";
import { mkdir, mkdtemp, readFile, writeFile } from "node:fs/promises";
import { resolve } from "node:path";
import { createServer } from "node:net";
import { release } from "node:os";
import assert from "node:assert/strict";

const exec = promisify(execFile);
const delay = (ms: number) => new Promise((done) => setTimeout(done, ms));
const root = process.cwd();

async function waitFor<T>(read: () => Promise<T>, valid: (value: T) => boolean, timeout = 30_000) {
  const start = performance.now();
  while (performance.now() - start < timeout) {
    const value = await read();
    if (valid(value)) return value;
    await delay(100);
  }
  throw new Error(`Condition not met within ${timeout}ms`);
}

async function unusedPort(): Promise<number> {
  const server = createServer();
  await new Promise<void>((done) => server.listen(0, "127.0.0.1", done));
  const address = server.address();
  assert(address && typeof address !== "string");
  await new Promise<void>((done, reject) =>
    server.close((error) => (error ? reject(error) : done())),
  );
  return address.port;
}

async function invoke<T>(
  page: Page,
  command: string,
  args: Record<string, unknown> = {},
): Promise<T> {
  return page.evaluate(
    ({ command, args }) =>
      (
        window as unknown as {
          __TAURI_INTERNALS__: {
            invoke: (command: string, args: Record<string, unknown>) => Promise<T>;
          };
        }
      ).__TAURI_INTERNALS__.invoke(command, args),
    { command, args },
  );
}

type Snapshot = {
  revision: number;
  config: { pinWindow: boolean };
  devices: Array<{ id: string; displayName?: string }>;
};
type Metrics = {
  processes: number;
  webviews: number;
  workingSetBytes: number;
  privateBytes: number;
};

async function main() {
  assert.equal(process.platform, "win32", "This lifecycle test uses the Windows tray");
  const binary = resolve(
    root,
    "target",
    process.env.CARGO_BUILD_TARGET ?? "",
    "debug/zmk-battery-center.exe",
  );
  await mkdir(resolve(root, "test-results"), { recursive: true });
  const dataDir = await mkdtemp(resolve(root, "test-results/window-lifecycle-"));
  const hasWidget = Number(release().split(".")[2]) >= 22000;
  await writeFile(
    resolve(dataDir, "config.json"),
    JSON.stringify({
      config: {
        pinWindow: true,
        fetchInterval: 1000,
        externalBatterySnapshot: true,
      },
    }),
  );
  await writeFile(
    resolve(dataDir, "devices.json"),
    JSON.stringify({
      devices: [
        {
          id: "lifecycle-test-device",
          name: "Lifecycle fixture",
          batteryInfos: [],
          isDisconnected: true,
          isCollapsed: false,
        },
      ],
    }),
  );
  const port = await unusedPort();
  const app = spawn(binary, [], {
    env: {
      ...process.env,
      CARGO_MANIFEST_DIR: resolve(root, "src-tauri"),
      ZMK_BATTERY_CENTER_DATA_DIR: dataDir,
      WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${port}`,
    },
    stdio: ["ignore", "pipe", "pipe"],
  });
  let output = "";
  app.stdout.on("data", (chunk) => {
    output += chunk;
  });
  app.stderr.on("data", (chunk) => {
    output += chunk;
  });
  const exited = new Promise<void>((done) => app.once("exit", () => done()));
  await new Promise<void>((done, reject) => {
    app.once("spawn", done);
    app.once("error", reject);
  });
  const driver = async (
    action:
      | "click"
      | "quick-reopen"
      | "close"
      | "metrics"
      | "widget"
      | "widget-invoke"
      | "widget-click"
      | "widget-position"
      | "widget-menu"
      | "tray-visible"
      | "widget-double",
  ) => {
    assert.equal(app.exitCode, null, `App exited early: ${output}`);
    const { stdout } = await exec("powershell", [
      "-NoProfile",
      "-File",
      resolve(root, "scripts/window_test_driver.ps1"),
      "-ProcessId",
      String(app.pid),
      "-Action",
      action,
    ]);
    return stdout.trim();
  };
  const metrics = async () => JSON.parse(await driver("metrics")) as Metrics;
  const snapshotPath = resolve(dataDir, "external/battery-state-v1.json");
  const readPublished = async () =>
    JSON.parse(await readFile(snapshotPath, "utf8")) as {
      revision: number;
      generatedAtUnixMs: number;
      devices: Array<{ id: string; displayName: string }>;
    };
  const assertTray = (visible: boolean) =>
    waitFor(
      () => driver("tray-visible"),
      (value) => value === (visible ? "True" : "False"),
    );
  const assertWidgetPosition = async (page: Page) => {
    const rects = await driver("widget-position");
    const { widget, window, vertical } = JSON.parse(rects);
    const monitors = await invoke<Monitor[]>(page, "plugin:window|available_monitors");
    const monitor = monitors.find(
      ({ position, size }) =>
        widget[0] >= position.x &&
        widget[0] < position.x + size.width &&
        widget[1] >= position.y &&
        widget[1] < position.y + size.height,
    );
    assert(monitor, `No monitor for widget: ${rects}`);
    const { position, size } = monitor.workArea;
    const right = position.x + size.width;
    const bottom = position.y + size.height;
    assert(
      window[0] >= position.x &&
        window[2] <= right &&
        window[1] >= position.y &&
        window[3] <= bottom,
      `Window must fit in the work area: ${rects}`,
    );
    const axis = vertical ? 1 : 0;
    const cross = vertical ? 0 : 1;
    assert(
      window[cross + 2] === widget[cross] || window[cross] === widget[cross + 2],
      `Window must touch the widget: ${rects}`,
    );
    const center = (widget[axis] + widget[axis + 2]) / 2;
    const length = window[axis + 2] - window[axis];
    const start = vertical ? position.y : position.x;
    const end = vertical ? bottom : right;
    const expected = Math.max(start, Math.min(center - length / 2, end - length));
    assert(
      Math.abs(window[axis] - expected) <= 1,
      `Window must be centered on the widget unless constrained by the work area: ${rects}`,
    );
  };
  let browser: Browser | undefined;
  const samples: Record<string, Metrics | number | string> = {};
  const waitForSuspension = (offset: number) =>
    waitFor(async () => {
      assert.equal(app.exitCode, null, `App exited early: ${output}`);
      return (
        output
          .slice(offset)
          .match(/event=webview_suspend(?:ed|_declined|_failed|_schedule_failed)\b/)?.[0] ?? ""
      );
    }, Boolean);
  try {
    await delay(2500);
    samples.startup = await metrics();
    assert.equal(
      samples.startup.webviews,
      0,
      "Headless startup must not create WebView2 processes",
    );

    await waitFor(async () => existsSync(snapshotPath), Boolean);
    const initial = await readPublished();
    assert.equal(initial.devices[0]?.id, "lifecycle-test-device");
    assert.equal(initial.devices[0].displayName, "Lifecycle fixture");

    // The regular tray icon has not yet reported a position on cold startup.
    if (hasWidget) await waitFor(() => driver("widget"), Boolean);
    const firstClickAt = Number(await driver(hasWidget ? "widget-click" : "click"));
    await waitFor(async () => {
      try {
        return (await fetch(`http://127.0.0.1:${port}/json/version`)).ok;
      } catch {
        return false;
      }
    }, Boolean);
    browser = await chromium.connectOverCDP(`http://127.0.0.1:${port}`);
    const page = await waitFor(
      async () =>
        browser!
          .contexts()
          .flatMap((context) => context.pages())
          .find((candidate) => !candidate.url().startsWith("devtools:")),
      (candidate) => !!candidate,
    );
    assert(page);
    await page.waitForSelector("#app");
    await waitFor(
      () => invoke<boolean>(page, "plugin:window|is_visible", { label: "main" }),
      Boolean,
    );
    assert((await page.locator("#app").innerText()).length > 0, "Window must render content");
    const first = { page, duration: Date.now() - firstClickAt };
    samples.firstOpenMs = first.duration;
    if (hasWidget) await assertWidgetPosition(page);
    assert.equal(
      await invoke<string>(first.page, "plugin:app|identifier"),
      "com.zmk-battery-center.lifecycle-test",
      "Build with the isolated lifecycle-test identifier before running this test",
    );
    await first.page.evaluate(() => {
      document.documentElement.dataset.lifecycleMarker = "original-view";
    });
    await driver("quick-reopen");
    await delay(1500);
    assert.equal(
      await first.page.evaluate(() => document.documentElement.dataset.lifecycleMarker),
      "original-view",
      "Reopening within the grace period must reuse the original WebView",
    );
    assert(await invoke<boolean>(first.page, "plugin:window|is_visible", { label: "main" }));
    samples.visible = await metrics();
    assert(samples.visible.webviews > 0);
    await first.page.screenshot({ path: resolve(dataDir, "visible.png") });
    const snapshot = await invoke<Snapshot>(first.page, "get_monitor_state");
    assert.equal(snapshot.devices[0]?.id, "lifecycle-test-device");
    const beforeHide = await invoke<Snapshot>(first.page, "monitor_set_device_display_name", {
      id: "lifecycle-test-device",
      displayName: "Retained WebView",
    });
    const hideLogOffset = output.length;
    await driver("click");
    await waitFor(
      () => invoke<boolean>(first.page, "plugin:window|is_visible", { label: "main" }),
      (visible) => !visible,
    );
    // Mutate before the suspension grace period ends, then leave the renderer idle.
    await invoke<Snapshot>(first.page, "monitor_set_device_display_name", {
      id: "lifecycle-test-device",
      displayName: "Changed while hidden",
    });
    samples.suspension = await waitForSuspension(hideLogOffset);
    samples.hidden = await metrics();
    const stored = JSON.parse(await readFile(resolve(dataDir, "devices.json"), "utf8"));
    assert.equal(stored.devices[0].displayName, "Changed while hidden");
    const published = await waitFor(
      readPublished,
      (next) =>
        next.revision > initial.revision && next.devices[0]?.displayName === "Changed while hidden",
    );
    const hiddenAt = Date.now();
    await waitFor(
      readPublished,
      (next) => next.revision > published.revision && next.generatedAtUnixMs > hiddenAt,
    );
    const reopenAt = Number(await driver("click"));
    await waitFor(
      () => invoke<boolean>(page, "plugin:window|is_visible", { label: "main" }),
      Boolean,
    );
    await page.getByText("Changed while hidden").waitFor();
    samples.reopenMs = Date.now() - reopenAt;
    assert.equal(
      await page.evaluate(() => document.documentElement.dataset.lifecycleMarker),
      "original-view",
      "Reopening after suspension must retain the original WebView",
    );
    assert.equal(
      browser
        .contexts()
        .flatMap((context) => context.pages())
        .filter((candidate) => !candidate.url().startsWith("devtools:")).length,
      1,
      "Reopening must not create a second main page",
    );
    const restored = await invoke<Snapshot>(page, "get_monitor_state");
    assert(
      restored.revision > beforeHide.revision,
      "Background state must advance while the view is hidden",
    );
    assert.equal(restored.devices[0]?.displayName, "Changed while hidden");
    await page.screenshot({ path: resolve(dataDir, "reopened.png") });
    if (hasWidget) {
      const visible = () => invoke<boolean>(page, "plugin:window|is_visible", { label: "main" });
      await assertTray(false);
      await driver("widget-menu");
      await driver("widget-invoke");
      await waitFor(visible, (value) => !value);

      // Reopen from a different DPI without changing the desktop's display settings.
      const scale = () => invoke<number>(page, "plugin:window|scale_factor", { label: "main" });
      const initialScale = await scale();
      const monitors = await invoke<Monitor[]>(page, "plugin:window|available_monitors");
      const other = monitors.find((monitor) => monitor.scaleFactor !== initialScale);
      if (other) {
        await invoke(page, "plugin:window|set_position", {
          label: "main",
          value: { Physical: other.workArea.position },
        });
        await waitFor(scale, (value) => value === other.scaleFactor);
      }
      await driver("widget-invoke");
      await waitFor(visible, Boolean);
      await assertWidgetPosition(page);
      await invoke(page, "monitor_update_config", { patch: { pinWindow: false } });
      await page.getByRole("button", { name: "Settings" }).click();
      const widget = () => driver("widget");
      const percentage = page.getByRole("switch", { name: "Battery percentage" });
      const icon = page.getByRole("switch", { name: "App icon" });
      const battery = page.getByRole("switch", { name: "Battery icon" });
      const widgetLength = async () => {
        const { widget, dpi, vertical } = JSON.parse(await driver("widget-position"));
        const axis = vertical ? 1 : 0;
        return { length: widget[axis + 2] - widget[axis], dpi };
      };
      const { length: initialLength, dpi } = await widgetLength();
      // The role label and "--" share padding when the battery icon is hidden.
      const shortLength = Math.min(initialLength, Math.ceil(((12 + 22 + 10) * dpi) / 96));
      for (const checked of [false, true]) {
        await battery.click();
        await waitFor(
          () => battery.isChecked(),
          (value) => value === checked,
        );
        await waitFor(
          widgetLength,
          ({ length }) => length === (checked ? initialLength : shortLength),
        );
        await invoke(page, "position_main_window_at_tray");
        await assertWidgetPosition(page);
        // A focus loss hides the unpinned window after 200 ms.
        await delay(300);
        assert(await visible(), "Changing widget length must not hide the main window");
        assert(await icon.isVisible(), "Settings must remain open");
      }
      await page.screenshot({ path: resolve(dataDir, "taskbar-settings.png") });
      await driver("widget-double");
      await delay(300);
      assert(await visible(), "Two clicks must restore the original visibility");
      await assertWidgetPosition(page);
      await icon.click();
      await page.getByRole("switch", { name: "Role label" }).click();
      await battery.click();
      await percentage.click();
      await waitFor(widget, (next) => !next);
      await assertTray(true);
      assert(await icon.isDisabled(), "The last component must stay selected");
      await driver("click");
      await waitFor(visible, (value) => !value);
      await driver("click");
      await waitFor(visible, Boolean);
      await percentage.click();
      await waitFor(widget, Boolean);
      await assertTray(false);
      await percentage.click();
      await waitFor(widget, (next) => !next);
      await assertTray(true);
      await invoke(page, "monitor_update_config", { patch: { pinWindow: true } });
    }
    const closeLogOffset = output.length;
    await driver("close");
    await waitFor(
      () => invoke<boolean>(page, "plugin:window|is_visible", { label: "main" }),
      (visible) => !visible,
    );
    samples.closeSuspension = await waitForSuspension(closeLogOffset);
    samples.hiddenAgain = await metrics();
    console.log(JSON.stringify({ dataDir, samples }, null, 2));
    console.log("Windows retained WebView lifecycle test passed.");
  } finally {
    await browser?.close().catch(() => {});
    if (app.exitCode === null) app.kill();
    await Promise.race([exited, delay(5000)]);
    await writeFile(resolve(dataDir, "metrics.json"), JSON.stringify(samples, null, 2));
    await writeFile(resolve(dataDir, "app.log"), output);
    console.log(`Lifecycle artifacts: ${dataDir}`);
  }
}

main().catch((error) => {
  console.error(error);
  process.exitCode = 1;
});
