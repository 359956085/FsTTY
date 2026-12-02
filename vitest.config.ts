import { configDefaults, defineConfig, mergeConfig } from "vitest/config";
import viteConfig from "./vite.config";

const windowsInstaller = ["scripts/windows-wizard-focus.test.mjs"];

export default mergeConfig(viteConfig, defineConfig({
  test: {
    projects: [
      {
        extends: true,
        test: {
          name: "unit",
          include: ["src/**/*.{test,spec}.{ts,tsx,js,jsx}", "scripts/**/*.{test,spec}.{mjs,ts,js}"],
          exclude: [...configDefaults.exclude, ...windowsInstaller],
          sequence: { groupOrder: 0 },
        },
      },
      {
        extends: true,
        test: {
          name: "windows-installer",
          include: windowsInstaller,
          // Run native windows alone after the parallel DOM/browser suite.
          fileParallelism: false,
          maxWorkers: 1,
          sequence: { groupOrder: 1 },
        },
      },
    ],
  },
}));
