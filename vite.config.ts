import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

// Set by `tauri android dev` so a device can reach the dev server.
const host = process.env.TAURI_DEV_HOST;

export default defineConfig({
  root: "ui",
  plugins: [react()],
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
    host: host || false,
    hmr: host ? { protocol: "ws", host, port: 1421 } : undefined,
  },
  build: {
    outDir: "dist",
    emptyOutDir: true,
  },
});
