import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vite-plus/test";
import type { ReactNode } from "react";
import type { RegisteredDevice } from "@/utils/app-helpers";
import BatteryHistoryChart from "../battery-history-chart";
import {
  findRowIndexAtOrBefore,
  getXAxisConfig,
  MIN_X_AXIS_TICKS,
  MAX_X_AXIS_TICKS,
} from "@/utils/battery-chart-math";
import type { ChartRow } from "@/utils/battery-chart-math";
import { smooth } from "@/utils/battery-chart-math";
import { retainHistoryForChart } from "@/hooks/use-battery-chart-data";
import { ConfigProvider } from "@/providers/config-provider";
import { ThemeProvider } from "@/providers/theme-provider";

const mockReadBatteryHistory = vi.fn();
const mockListen = vi.fn();
const mockUnlisten = vi.fn();
const mockRecharts = vi.hoisted(() => ({
  lineChartData: [] as unknown[],
  xAxisTicks: [] as number[],
  tooltipContent: undefined as
    | ((props: { active?: boolean; payload?: unknown[]; label?: unknown }) => ReactNode)
    | undefined,
}));

type ChartContainerProps = {
  children?: ReactNode;
  data?: unknown[];
  ticks?: number[];
};

vi.mock("recharts", () => ({
  ResponsiveContainer: ({ children }: ChartContainerProps) => (
    <div data-testid="responsive-container">{children}</div>
  ),
  LineChart: ({ children, data }: ChartContainerProps) => {
    mockRecharts.lineChartData = data ?? [];
    return <div data-testid="line-chart">{children}</div>;
  },
  Line: () => null,
  XAxis: ({ ticks }: ChartContainerProps) => {
    mockRecharts.xAxisTicks = ticks ?? [];
    return <div data-testid="x-axis" />;
  },
  YAxis: () => null,
  Tooltip: ({
    content,
  }: {
    content?: (props: { active?: boolean; payload?: unknown[]; label?: unknown }) => ReactNode;
  }) => {
    mockRecharts.tooltipContent = content;
    return null;
  },
  Legend: () => null,
  ReferenceLine: () => null,
}));

vi.mock("@/utils/battery-history", () => ({
  readBatteryHistory: (...args: unknown[]) => mockReadBatteryHistory(...args),
  readBatteryHistorySnapshot: async (...args: unknown[]) => {
    const result = await mockReadBatteryHistory(...args);
    return Array.isArray(result)
      ? { records: result, epoch: "test-epoch", throughSequence: "0" }
      : result;
  },
}));

vi.mock("@tauri-apps/api/event", () => ({
  emit: vi.fn(async () => undefined),
  listen: (...args: unknown[]) => mockListen(...args),
}));

vi.mock("@/utils/storage", () => ({
  load: vi.fn(async () => ({
    get: vi.fn(async () => undefined),
    set: vi.fn(async () => undefined),
  })),
  getStorePath: vi.fn(async (filename: string) => filename),
}));

vi.mock("@tauri-apps/plugin-autostart", () => ({
  enable: vi.fn(async () => undefined),
  isEnabled: vi.fn(async () => false),
  disable: vi.fn(async () => undefined),
}));

vi.mock("@/utils/notification", () => ({
  requestNotificationPermission: vi.fn(async () => true),
}));

const device: RegisteredDevice = {
  id: "kbd-1",
  name: "MockBoard One",
  batteryInfos: [{ battery_level: 87, user_description: "Central" }],
  isDisconnected: false,
  isCollapsed: false,
};

const HOUR_MS = 60 * 60 * 1000;
const DAY_MS = 24 * HOUR_MS;
const FIXED_NOW = new Date(2026, 1, 1, 0, 0, 0, 0).getTime();

function createRecordedData({
  start,
  end,
  count,
}: {
  start: number;
  end: number;
  count: number;
}): ChartRow[] {
  const step = (end - start) / (count - 1);
  return Array.from({ length: count }, (_, index) => ({
    timestamp: start + step * index,
    Central: Math.max(0, 100 - index),
  }));
}

function chart(hiddenBatteryParts?: string[], source = device) {
  return (
    <ThemeProvider defaultTheme="dark">
      <ConfigProvider>
        <BatteryHistoryChart device={{ ...source, hiddenBatteryParts }} onClose={vi.fn()} />
      </ConfigProvider>
    </ThemeProvider>
  );
}

function renderChart() {
  return render(chart());
}

describe("BatteryHistoryChart", () => {
  it("bounds finite and custom history with symmetric smoothing context", () => {
    const hour = 60 * 60 * 1000;
    const record = (offset: number) => ({
      timestamp: new Date(FIXED_NOW + offset).toISOString(),
      user_description: "Central",
      battery_level: Math.round(50 + offset / hour),
    });
    const records = [-3, -2, -1.5, -1, -0.5, 0, 0.5, 1, 1.5, 2, 3].map((hours) =>
      record(hours * hour),
    );
    const customRange = {
      start: new Date(FIXED_NOW - hour),
      end: new Date(FIXED_NOW + hour),
    };
    const custom = retainHistoryForChart(records, -1, customRange, hour / 2, FIXED_NOW);
    expect(custom).toHaveLength(7);
    const visible = (rows: typeof records) =>
      rows.filter((row) => {
        const time = new Date(row.timestamp).getTime();
        return time >= customRange.start.getTime() && time <= customRange.end.getTime();
      });
    expect(visible(smooth(custom, hour / 2))).toEqual(visible(smooth(records, hour / 2)));
    expect(retainHistoryForChart(records, hour, null, hour / 2, FIXED_NOW)).toHaveLength(9);
    expect(retainHistoryForChart(records, hour, null, 0, FIXED_NOW)).toHaveLength(8);
    expect(retainHistoryForChart(records, 0, null, hour / 2, FIXED_NOW)).toBe(records);
    expect(retainHistoryForChart(records, hour, null, hour / 2, FIXED_NOW + hour)).toHaveLength(7);
  });

  it("keeps smoothing input bounded after many old events", () => {
    const minute = 60 * 1000;
    const records = Array.from({ length: 1000 }, (_, index) => ({
      timestamp: new Date(FIXED_NOW - (1000 - index) * minute).toISOString(),
      user_description: "Central",
      battery_level: 80,
    }));
    expect(retainHistoryForChart(records, 10 * minute, null, 5 * minute, FIXED_NOW)).toHaveLength(
      15,
    );
  });

  beforeEach(() => {
    mockReadBatteryHistory.mockReset();
    mockListen.mockReset();
    mockUnlisten.mockReset();
    mockRecharts.lineChartData = [];
    mockRecharts.xAxisTicks = [];
    mockRecharts.tooltipContent = undefined;
    mockListen.mockImplementation(async () => mockUnlisten);
  });

  it("reuses chart data when the monitor sends the same hidden parts", async () => {
    mockReadBatteryHistory.mockResolvedValue([
      { timestamp: new Date().toISOString(), user_description: "Left", battery_level: 50 },
    ]);
    const view = render(chart(["Central"]));
    await screen.findByTestId("line-chart");
    const series = mockRecharts.lineChartData;
    view.rerender(chart(["Central"]));
    expect(mockRecharts.lineChartData).toBe(series);
  });

  it("hides legacy Central samples alongside the only named Central battery", async () => {
    const timestamp = new Date().toISOString();
    mockReadBatteryHistory.mockResolvedValue([
      { timestamp, user_description: "Central", battery_level: 60 },
      { timestamp, user_description: "~1:Central", battery_level: 59 },
    ]);
    render(
      chart(["~1:Central"], {
        ...device,
        batteryInfos: [{ user_description: "Central", part_id: "~1:Central", battery_level: 59 }],
      }),
    );
    await screen.findByText("All recorded batteries are hidden");
  });

  it("filters hidden history without losing records", async () => {
    const timestamp = new Date().toISOString();
    mockReadBatteryHistory.mockResolvedValue([
      { timestamp, user_description: "Central", battery_level: 60 },
      { timestamp, user_description: "Left", battery_level: 50 },
    ]);
    const view = render(chart(["Central"]));
    await screen.findByTestId("line-chart");
    expect(mockRecharts.lineChartData).toEqual([{ timestamp: Date.parse(timestamp), Left: 50 }]);
    view.rerender(chart(["Central", "Left"]));
    expect(screen.getByText("All recorded batteries are hidden")).toBeTruthy();
    view.rerender(chart(["Left"]));
    expect(mockRecharts.lineChartData).toEqual([{ timestamp: Date.parse(timestamp), Central: 60 }]);
  });

  it("shows empty message when no history exists", async () => {
    mockReadBatteryHistory.mockResolvedValue([]);
    renderChart();

    await waitFor(() => {
      expect(screen.getByText("No history recorded yet")).toBeTruthy();
    });
  });

  it("applies records-bearing events incrementally without re-reading history", async () => {
    mockReadBatteryHistory.mockResolvedValue([]);

    renderChart();

    await waitFor(() => {
      expect(screen.getByText("No history recorded yet")).toBeTruthy();
    });
    const handler = mockListen.mock.calls.find(
      (call) => call[0] === "battery-history-updated",
    )?.[1] as
      | ((event: { payload: { deviceId: string; epoch?: string; records?: unknown[] } }) => void)
      | undefined;
    expect(handler).toBeDefined();

    await act(async () => {
      handler?.({
        payload: {
          deviceId: "kbd-1",
          epoch: "test-epoch",
          records: [
            {
              timestamp: new Date().toISOString(),
              user_description: "Central",
              battery_level: 80,
              sequence: "1",
            },
          ],
        },
      });
    });

    await waitFor(() => {
      expect(screen.getByTestId("line-chart")).toBeTruthy();
    });
    expect(mockReadBatteryHistory).toHaveBeenCalledTimes(1);
  });

  it("keeps an event appended after an older snapshot boundary", async () => {
    let resolveRead!: (value: unknown) => void;
    mockReadBatteryHistory.mockReturnValueOnce(
      new Promise((resolve) => {
        resolveRead = resolve;
      }),
    );
    renderChart();
    await waitFor(() => expect(mockReadBatteryHistory).toHaveBeenCalledOnce());
    const handler = mockListen.mock.calls.find(
      (call) => call[0] === "battery-history-updated",
    )?.[1] as (event: { payload: unknown }) => void;
    const first = {
      timestamp: "2026-01-01T00:00:00.000Z",
      user_description: "Central",
      battery_level: 90,
    };
    const later = {
      timestamp: "2026-01-02T00:00:00.000Z",
      user_description: "Central",
      battery_level: 80,
      sequence: "9007199254740993",
    };
    await act(async () => {
      handler({ payload: { deviceId: "kbd-1", epoch: "test-epoch", records: [later] } });
      resolveRead({ records: [first], epoch: "test-epoch", throughSequence: "9007199254740992" });
    });
    await waitFor(() => expect(mockRecharts.lineChartData).toHaveLength(2));
    expect((mockRecharts.lineChartData as ChartRow[]).map((row) => row.Central)).toEqual([90, 80]);
  });

  it("does not duplicate an event covered by the snapshot or delivered twice", async () => {
    let resolveRead!: (value: unknown) => void;
    mockReadBatteryHistory.mockReturnValueOnce(
      new Promise((resolve) => {
        resolveRead = resolve;
      }),
    );
    renderChart();
    await waitFor(() => expect(mockReadBatteryHistory).toHaveBeenCalledOnce());
    const handler = mockListen.mock.calls.find(
      (call) => call[0] === "battery-history-updated",
    )?.[1] as (event: { payload: unknown }) => void;
    const record = {
      timestamp: "2026-01-01T00:00:00.000Z",
      user_description: "Central",
      battery_level: 80,
      sequence: "4",
    };
    await act(async () => {
      handler({ payload: { deviceId: "kbd-1", epoch: "test-epoch", records: [record] } });
      resolveRead({ records: [record, record], epoch: "test-epoch", throughSequence: "4" });
    });
    await waitFor(() => expect(mockRecharts.lineChartData).toHaveLength(1));
    await act(async () => {
      handler({ payload: { deviceId: "kbd-1", epoch: "test-epoch", records: [record] } });
    });
    expect(mockReadBatteryHistory).toHaveBeenCalledTimes(1);
    expect(mockRecharts.lineChartData).toHaveLength(1);
  });

  it("falls back to a full reload when the event carries no records", async () => {
    mockReadBatteryHistory.mockResolvedValueOnce([]).mockResolvedValueOnce([
      {
        timestamp: "2026-01-01T00:00:00.000Z",
        user_description: "Central",
        battery_level: 80,
      },
    ]);

    renderChart();

    await waitFor(() => {
      expect(mockListen).toHaveBeenCalledWith("battery-history-updated", expect.any(Function));
    });
    const handler = mockListen.mock.calls.find(
      (call) => call[0] === "battery-history-updated",
    )?.[1] as ((event: { payload: { deviceId: string } }) => void) | undefined;
    expect(handler).toBeDefined();

    await act(async () => {
      handler?.({ payload: { deviceId: "kbd-1" } });
    });

    await waitFor(() => {
      expect(mockReadBatteryHistory).toHaveBeenCalledTimes(2);
    });
  });

  it("does not reload for battery-history-updated events from other devices", async () => {
    mockReadBatteryHistory.mockResolvedValue([]);
    renderChart();

    await waitFor(() => {
      expect(mockListen).toHaveBeenCalledWith("battery-history-updated", expect.any(Function));
    });
    const handler = mockListen.mock.calls.find(
      (call) => call[0] === "battery-history-updated",
    )?.[1] as ((event: { payload: { deviceId: string } }) => void) | undefined;

    await act(async () => {
      handler?.({ payload: { deviceId: "kbd-2" } });
    });

    await waitFor(() => {
      expect(mockReadBatteryHistory).toHaveBeenCalledTimes(1);
    });
  });

  it("reloads history when the main window is shown", async () => {
    mockReadBatteryHistory.mockResolvedValueOnce([]).mockResolvedValueOnce([
      {
        timestamp: "2026-01-01T00:00:00.000Z",
        user_description: "Central",
        battery_level: 80,
      },
    ]);
    renderChart();

    await waitFor(() => {
      expect(mockListen).toHaveBeenCalledWith("main-window-shown", expect.any(Function));
      expect(mockReadBatteryHistory).toHaveBeenCalledTimes(1);
    });
    const handler = mockListen.mock.calls
      .filter((call) => call[0] === "main-window-shown")
      .slice(-1)[0]?.[1] as (() => void) | undefined;
    expect(handler).toBeDefined();

    await act(async () => {
      handler?.();
    });

    await waitFor(() => {
      expect(mockReadBatteryHistory).toHaveBeenCalledTimes(2);
    });
  });

  it("does not let a pre-suspend load overwrite refreshed history", async () => {
    let resolveOld!: (records: unknown[]) => void;
    mockReadBatteryHistory
      .mockReturnValueOnce(
        new Promise((resolve) => {
          resolveOld = resolve;
        }),
      )
      .mockResolvedValueOnce([
        {
          timestamp: new Date().toISOString(),
          user_description: "Central",
          battery_level: 80,
        },
      ]);
    renderChart();
    await waitFor(() => expect(mockReadBatteryHistory).toHaveBeenCalledOnce());
    const handlers = mockListen.mock.calls
      .filter((call) => call[0] === "main-window-shown")
      .map((call) => call[1] as () => void);
    await act(async () => {
      handlers.forEach((handler) => handler());
    });
    await waitFor(() => expect(screen.getByTestId("line-chart")).toBeTruthy());
    await act(async () => resolveOld([]));
    expect(screen.getByTestId("line-chart")).toBeTruthy();
  });

  it("cleans up battery-history-updated listener on unmount", async () => {
    mockReadBatteryHistory.mockResolvedValue([]);
    const view = renderChart();

    await waitFor(() => {
      expect(mockListen).toHaveBeenCalledWith("battery-history-updated", expect.any(Function));
    });

    view.unmount();
    await waitFor(() => {
      expect(mockUnlisten).toHaveBeenCalled();
    });
  });

  it("opens settings panel from chart settings button", async () => {
    const user = userEvent.setup();
    mockReadBatteryHistory.mockResolvedValue([]);
    renderChart();

    await user.click(screen.getByRole("button", { name: "Chart settings" }));
    expect(screen.getByText("Range:")).toBeTruthy();
    expect(screen.getByText("Smoothing:")).toBeTruthy();
  });

  it("keeps explicit x-axis ticks even when history has gaps", async () => {
    mockReadBatteryHistory.mockResolvedValue([
      {
        timestamp: "2026-10-21T00:00:00.000Z",
        user_description: "Central",
        battery_level: 90,
      },
      {
        timestamp: "2026-11-04T00:00:00.000Z",
        user_description: "Central",
        battery_level: 75,
      },
    ]);

    renderChart();

    await waitFor(() => {
      expect(mockRecharts.lineChartData.length).toBe(2);
      expect(mockRecharts.xAxisTicks.length).toBeGreaterThan(0);
    });

    const tickWithoutHistory = mockRecharts.xAxisTicks.find((tick) => {
      return !mockRecharts.lineChartData.some(
        (item) => (item as { timestamp: number }).timestamp === tick,
      );
    });
    expect(tickWithoutHistory).toBeDefined();
  });

  it("does not show tooltip content for tick-only rows without recorded data", async () => {
    mockReadBatteryHistory.mockResolvedValue([
      {
        timestamp: "2026-10-21T00:00:00.000Z",
        user_description: "Central",
        battery_level: 90,
      },
      {
        timestamp: "2026-11-04T00:00:00.000Z",
        user_description: "Central",
        battery_level: 75,
      },
    ]);

    renderChart();

    await waitFor(() => {
      expect(mockRecharts.tooltipContent).toBeTypeOf("function");
      expect(mockRecharts.lineChartData.length).toBe(2);
      expect(mockRecharts.xAxisTicks.length).toBeGreaterThan(0);
    });

    const tickWithoutHistory = mockRecharts.xAxisTicks.find((tick) => {
      return !mockRecharts.lineChartData.some(
        (item) => (item as { timestamp: number }).timestamp === tick,
      );
    });
    expect(tickWithoutHistory).toBeDefined();

    expect(
      mockRecharts.tooltipContent?.({
        active: true,
        payload: [{}],
        label: tickWithoutHistory,
      }),
    ).toBeNull();
  });
});

describe("getXAxisConfig", () => {
  it("generates between 5 and 7 ticks for the 1 day range", () => {
    const recordedData = createRecordedData({
      start: FIXED_NOW - 22 * HOUR_MS,
      end: FIXED_NOW,
      count: 12,
    });

    const result = getXAxisConfig({
      rangeMs: DAY_MS,
      now: FIXED_NOW,
      recordedData,
      customRange: null,
    });

    expect(result.xTicks).toEqual([
      new Date(2026, 0, 31, 0, 0, 0, 0).getTime(),
      new Date(2026, 0, 31, 6, 0, 0, 0).getTime(),
      new Date(2026, 0, 31, 12, 0, 0, 0).getTime(),
      new Date(2026, 0, 31, 18, 0, 0, 0).getTime(),
      new Date(2026, 1, 1, 0, 0, 0, 0).getTime(),
    ]);
    expect(result.xTicks).toHaveLength(5);
    expect(result.xTicks.length).toBeGreaterThanOrEqual(MIN_X_AXIS_TICKS);
    expect(result.xTicks.length).toBeLessThanOrEqual(MAX_X_AXIS_TICKS);
  });

  it("generates between 5 and 7 ticks for the 3 days range", () => {
    const recordedData = createRecordedData({
      start: FIXED_NOW - 66 * HOUR_MS,
      end: FIXED_NOW,
      count: 12,
    });

    const result = getXAxisConfig({
      rangeMs: 3 * DAY_MS,
      now: FIXED_NOW,
      recordedData,
      customRange: null,
    });

    expect(result.xTicks).toEqual([
      new Date(2026, 0, 29, 0, 0, 0, 0).getTime(),
      new Date(2026, 0, 29, 12, 0, 0, 0).getTime(),
      new Date(2026, 0, 30, 0, 0, 0, 0).getTime(),
      new Date(2026, 0, 30, 12, 0, 0, 0).getTime(),
      new Date(2026, 0, 31, 0, 0, 0, 0).getTime(),
      new Date(2026, 0, 31, 12, 0, 0, 0).getTime(),
      new Date(2026, 1, 1, 0, 0, 0, 0).getTime(),
    ]);
    expect(result.xTicks).toHaveLength(7);
    expect(result.xTicks.length).toBeGreaterThanOrEqual(MIN_X_AXIS_TICKS);
    expect(result.xTicks.length).toBeLessThanOrEqual(MAX_X_AXIS_TICKS);
  });

  it("generates between 5 and 7 ticks for the 1 week range", () => {
    const recordedData = createRecordedData({
      start: FIXED_NOW - 6 * DAY_MS,
      end: FIXED_NOW,
      count: 12,
    });

    const result = getXAxisConfig({
      rangeMs: 7 * DAY_MS,
      now: FIXED_NOW,
      recordedData,
      customRange: null,
    });

    expect(result.xTicks).toEqual([
      new Date(2026, 0, 25, 0, 0, 0, 0).getTime(),
      new Date(2026, 0, 26, 12, 0, 0, 0).getTime(),
      new Date(2026, 0, 28, 0, 0, 0, 0).getTime(),
      new Date(2026, 0, 29, 12, 0, 0, 0).getTime(),
      new Date(2026, 0, 31, 0, 0, 0, 0).getTime(),
    ]);
    expect(result.xTicks).toHaveLength(5);
    expect(result.xTicks.length).toBeGreaterThanOrEqual(MIN_X_AXIS_TICKS);
    expect(result.xTicks.length).toBeLessThanOrEqual(MAX_X_AXIS_TICKS);
  });

  it("generates between 5 and 7 ticks for the 2 weeks range", () => {
    const recordedData = createRecordedData({
      start: FIXED_NOW - 13 * DAY_MS,
      end: FIXED_NOW,
      count: 12,
    });

    const result = getXAxisConfig({
      rangeMs: 14 * DAY_MS,
      now: FIXED_NOW,
      recordedData,
      customRange: null,
    });

    expect(result.xTicks).toEqual([
      new Date(2026, 0, 18, 0, 0, 0, 0).getTime(),
      new Date(2026, 0, 21, 0, 0, 0, 0).getTime(),
      new Date(2026, 0, 24, 0, 0, 0, 0).getTime(),
      new Date(2026, 0, 27, 0, 0, 0, 0).getTime(),
      new Date(2026, 0, 30, 0, 0, 0, 0).getTime(),
    ]);
    expect(result.xTicks).toHaveLength(5);
    expect(result.xTicks.length).toBeGreaterThanOrEqual(MIN_X_AXIS_TICKS);
    expect(result.xTicks.length).toBeLessThanOrEqual(MAX_X_AXIS_TICKS);
  });

  it("generates between 5 and 7 ticks for the 1 month range", () => {
    const recordedData = createRecordedData({
      start: FIXED_NOW - 27 * DAY_MS,
      end: FIXED_NOW,
      count: 12,
    });

    const result = getXAxisConfig({
      rangeMs: 30 * DAY_MS,
      now: FIXED_NOW,
      recordedData,
      customRange: null,
    });

    expect(result.xTicks).toEqual([
      new Date(2026, 0, 2, 0, 0, 0, 0).getTime(),
      new Date(2026, 0, 9, 0, 0, 0, 0).getTime(),
      new Date(2026, 0, 16, 0, 0, 0, 0).getTime(),
      new Date(2026, 0, 23, 0, 0, 0, 0).getTime(),
      new Date(2026, 0, 30, 0, 0, 0, 0).getTime(),
    ]);
    expect(result.xTicks).toHaveLength(5);
    expect(result.xTicks.length).toBeGreaterThanOrEqual(MIN_X_AXIS_TICKS);
    expect(result.xTicks.length).toBeLessThanOrEqual(MAX_X_AXIS_TICKS);
  });

  it("generates between 5 and 7 ticks for the all range", () => {
    const recordedData = createRecordedData({
      start: new Date(2025, 11, 18, 0, 0, 0, 0).getTime(),
      end: FIXED_NOW,
      count: 12,
    });

    const result = getXAxisConfig({
      rangeMs: 0,
      now: FIXED_NOW,
      recordedData,
      customRange: null,
    });

    expect(result.xTicks).toEqual([
      new Date(2025, 11, 18, 0, 0, 0, 0).getTime(),
      new Date(2025, 11, 25, 0, 0, 0, 0).getTime(),
      new Date(2026, 0, 1, 0, 0, 0, 0).getTime(),
      new Date(2026, 0, 8, 0, 0, 0, 0).getTime(),
      new Date(2026, 0, 15, 0, 0, 0, 0).getTime(),
      new Date(2026, 0, 22, 0, 0, 0, 0).getTime(),
      new Date(2026, 0, 29, 0, 0, 0, 0).getTime(),
    ]);
    expect(result.xTicks).toHaveLength(7);
    expect(result.xTicks.length).toBeGreaterThanOrEqual(MIN_X_AXIS_TICKS);
    expect(result.xTicks.length).toBeLessThanOrEqual(MAX_X_AXIS_TICKS);
  });

  it("generates between 5 and 7 ticks for the custom range", () => {
    const customRange = {
      start: new Date(2026, 0, 22, 0, 0, 0, 0),
      end: new Date(2026, 1, 1, 0, 0, 0, 0),
    };
    const recordedData = createRecordedData({
      start: customRange.start.getTime(),
      end: customRange.end.getTime(),
      count: 12,
    });

    const result = getXAxisConfig({
      rangeMs: -1,
      now: FIXED_NOW,
      recordedData,
      customRange,
    });

    expect(result.xTicks).toEqual([
      new Date(2026, 0, 22, 0, 0, 0, 0).getTime(),
      new Date(2026, 0, 24, 0, 0, 0, 0).getTime(),
      new Date(2026, 0, 26, 0, 0, 0, 0).getTime(),
      new Date(2026, 0, 28, 0, 0, 0, 0).getTime(),
      new Date(2026, 0, 30, 0, 0, 0, 0).getTime(),
      new Date(2026, 1, 1, 0, 0, 0, 0).getTime(),
    ]);
    expect(result.xTicks).toHaveLength(6);
    expect(result.xTicks.length).toBeGreaterThanOrEqual(MIN_X_AXIS_TICKS);
    expect(result.xTicks.length).toBeLessThanOrEqual(MAX_X_AXIS_TICKS);
  });
});

describe("findRowIndexAtOrBefore", () => {
  it("returns -1 for an empty array", () => {
    expect(findRowIndexAtOrBefore([], 100)).toBe(-1);
  });

  it("returns -1 when target is before all rows", () => {
    const rows: ChartRow[] = [{ timestamp: 10 }, { timestamp: 20 }];
    expect(findRowIndexAtOrBefore(rows, 5)).toBe(-1);
  });

  it("returns the exact index on an exact match", () => {
    const rows: ChartRow[] = [{ timestamp: 10 }, { timestamp: 20 }, { timestamp: 30 }];
    expect(findRowIndexAtOrBefore(rows, 20)).toBe(1);
  });

  it("returns the earlier index when target is between two rows", () => {
    const rows: ChartRow[] = [{ timestamp: 10 }, { timestamp: 20 }, { timestamp: 30 }];
    expect(findRowIndexAtOrBefore(rows, 25)).toBe(1);
  });

  it("returns the last index when target is after all rows", () => {
    const rows: ChartRow[] = [{ timestamp: 10 }, { timestamp: 20 }, { timestamp: 30 }];
    expect(findRowIndexAtOrBefore(rows, 100)).toBe(2);
  });
});

describe("Tooltip value resolution", () => {
  const rows: ChartRow[] = [
    { timestamp: 100, Left: 80, Right: 90 },
    { timestamp: 200, Left: 70 },
    { timestamp: 300, Left: 60, Right: 50 },
  ];

  function resolveValue(recordedData: ChartRow[], labelTimestamp: number, _allKeys: string[]) {
    const atOrBefore = findRowIndexAtOrBefore(recordedData, labelTimestamp);
    const row =
      atOrBefore >= 0 && recordedData[atOrBefore].timestamp === labelTimestamp
        ? recordedData[atOrBefore]
        : undefined;
    const fallbackStartIndex = atOrBefore;

    return (key: string): number | undefined => {
      if (row?.[key] != null) return row[key] as number;
      for (let j = fallbackStartIndex; j >= 0; j--) {
        if (recordedData[j][key] != null) return recordedData[j][key] as number;
      }
      return undefined;
    };
  }

  it("returns exact values for a timestamp with all keys present", () => {
    const resolve = resolveValue(rows, 100, ["Left", "Right"]);
    expect(resolve("Left")).toBe(80);
    expect(resolve("Right")).toBe(90);
  });

  it("falls back to previous value when a key is missing in the exact row", () => {
    const resolve = resolveValue(rows, 200, ["Left", "Right"]);
    expect(resolve("Left")).toBe(70);
    expect(resolve("Right")).toBe(90);
  });

  it("returns undefined for a non-exact timestamp with no prior data", () => {
    const resolve = resolveValue(rows, 50, ["Left", "Right"]);
    expect(resolve("Left")).toBeUndefined();
    expect(resolve("Right")).toBeUndefined();
  });

  it("uses at-or-before fallback for a timestamp between rows", () => {
    const resolve = resolveValue(rows, 250, ["Left", "Right"]);
    expect(resolve("Left")).toBe(70);
    expect(resolve("Right")).toBe(90);
  });
});
