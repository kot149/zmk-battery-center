const release = {
  version: "0.13.0",
  releaseUrl: "https://github.com/kot149/zmk-battery-center/releases/tag/v0.13.0",
};
const invoke = window.__TAURI_INTERNALS__.invoke;
window.__TAURI_INTERNALS__.invoke = (command, args = {}) => {
  if (command === "check_for_update") {
    return invoke(command, args).then(() => release);
  }
  if (command === "plugin:opener|open_url" && args.url === release.releaseUrl) {
    window.open(args.url, "_blank", "noopener,noreferrer");
  }
  return invoke(command, args);
};
