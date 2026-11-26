import { defineConfig } from "vite";
import tailwindcss from "@tailwindcss/vite";
import { viteSingleFile } from "vite-plugin-singlefile";

// One HTML file with everything inlined: the server ships it with include_str!.
export default defineConfig({
  // The views are fetched at runtime, so Tailwind must scan them as plain files.
  plugins: [tailwindcss({ optimize: false }), viteSingleFile()],
  build: {
    outDir: "../src/web/page",
    emptyOutDir: false,
    assetsInlineLimit: 100000000,
    cssCodeSplit: false,
  },
});
