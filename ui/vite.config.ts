import { defineConfig } from "vite";

// One script and one style sheet with fixed names, so the server can embed them (src/ui.rs) and
// the committed build in ui/dist stays reviewable. Nothing is loaded from a CDN.
export default defineConfig({
  build: {
    outDir: "dist",
    emptyOutDir: true,
    target: "es2020",
    cssCodeSplit: false,
    modulePreload: false,
    sourcemap: false,
    rollupOptions: {
      input: "src/main.tsx",
      output: {
        entryFileNames: "app.js",
        assetFileNames: "app[extname]",
      },
    },
  },
});
