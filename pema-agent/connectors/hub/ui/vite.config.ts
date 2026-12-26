import react from "@vitejs/plugin-react";
import { defineConfig } from "vite";

// One script for both `/pancake/ui/client.js` and `/tiktok/ui/client.js` (`script` of `GET /v1/admin/ui`), so `base` is
// relative; React is the host's, never bundled twice.
export default defineConfig({
  base: "./",
  plugins: [react()],
  define: { "process.env.NODE_ENV": JSON.stringify("production") },
  build: {
    outDir: "dist",
    emptyOutDir: true,
    lib: { entry: "src/main.tsx", formats: ["iife"], name: "conteteHub", fileName: () => "client.js" },
    rolldownOptions: {
      external: ["react", "react/jsx-runtime"],
      output: {
        globals: { react: "__CONTETE_AGENT__.React", "react/jsx-runtime": "__CONTETE_AGENT__.jsxRuntime" },
      },
    },
  },
});
