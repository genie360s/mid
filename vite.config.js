import { defineConfig } from "vite";

// mid frontend (Vite). Entry index.html at repo root; build output to ui/dist, which
// Tauri serves (see src-tauri/tauri.conf.json frontendDist).
export default defineConfig({
  root: ".",
  // Tauri expects a fixed dev port and no clearing of the screen.
  clearScreen: false,
  server: {
    port: 5173,
    strictPort: true,
  },
  build: {
    outDir: "ui/dist",
    emptyOutDir: true,
    // Tauri ships a modern system WebView (WebKit/WKWebView/WebView2); esnext lets us
    // use top-level await for the lazy Tauri API import.
    target: "esnext",
  },
});
