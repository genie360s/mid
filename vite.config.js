import { readFileSync } from "node:fs";
import { defineConfig } from "vite";

// mid frontend (Vite). Entry index.html at repo root; build output to ui/dist, which
// Tauri serves (see src-tauri/tauri.conf.json frontendDist).
export default defineConfig({
  root: ".",
  // The UI shows the version from the repo's single VERSION file (see scripts/version.mjs).
  define: { __MID_VERSION__: JSON.stringify(readFileSync(new URL("./VERSION", import.meta.url), "utf8").trim()) },
  // Tauri expects a fixed dev port and no clearing of the screen.
  clearScreen: false,
  server: {
    port: 5173,
    strictPort: true,
    // Cargo rebuilds the app under src-tauri/target while Vite runs; on Windows, watching the
    // locked .exe there crashes Vite with EBUSY. The Rust side has its own watcher.
    watch: { ignored: ["**/src-tauri/**"] },
  },
  build: {
    outDir: "ui/dist",
    emptyOutDir: true,
    // Tauri ships a modern system WebView (WebKit/WKWebView/WebView2); esnext lets us
    // use top-level await for the lazy Tauri API import.
    target: "esnext",
  },
});
