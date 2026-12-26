import { defineConfig, devices } from "@playwright/test";

export default defineConfig({
  testDir: "./tests",
  // The app harness models one stateful native process. Running scenarios in
  // parallel made otherwise deterministic navigation assertions flaky.
  fullyParallel: false,
  forbidOnly: !!process.env.CI,
  retries: process.env.CI ? 2 : 0,
  workers: 1,
  reporter: [["html", { open: "never" }]],
  use: {
    baseURL: "http://127.0.0.1:1420",
    trace: "on-first-retry",
    // Chromium's documented test stream decodes real WAVs and advances clocks
    // without depending on the host audio device. Native/device acceptance is
    // separate: https://chromium.googlesource.com/chromium/src.git/+/refs/heads/main/media/base/media_switches.cc
    launchOptions: { args: ["--disable-audio-output"] },
  },
  projects: [
    {
      name: "chromium",
      use: { ...devices["Desktop Chrome"] },
    },
  ],
  webServer: {
    command: "TAURI_DEV_HOST=127.0.0.1 bun run dev",
    url: "http://127.0.0.1:1420",
    reuseExistingServer: !process.env.CI,
    timeout: 30000,
  },
});
