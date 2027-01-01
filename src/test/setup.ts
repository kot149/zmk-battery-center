import { vi } from "vite-plus/test";

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(),
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(async () => vi.fn()),
}));

vi.mock("@tauri-apps/plugin-os", () => ({
  platform: vi.fn(() => "windows"),
  version: vi.fn(() => "10.0.22631"),
}));

vi.mock("@tauri-apps/plugin-log", () => ({
  warn: vi.fn(async () => undefined),
  debug: vi.fn(async () => undefined),
  trace: vi.fn(async () => undefined),
  info: vi.fn(async () => undefined),
  error: vi.fn(async () => undefined),
}));
