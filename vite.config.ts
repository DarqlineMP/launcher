import { defineConfig } from "vite";

// The Tauri dev server expects a fixed port; see src-tauri/tauri.conf.json `build.devUrl`.
export default defineConfig({
  root: "ui",
  clearScreen: false,
  server: { host: "127.0.0.1", port: 1420, strictPort: true },
  build: { outDir: "../dist", emptyOutDir: true, target: "es2022" },
});
