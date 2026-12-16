import { defineConfig } from "vite-plus";

// The extension is two scripts plus static files, with names the manifest and
// review.html refer to, so it is packed like a library, not built as an app.
// Each script is packed on its own so it is one self-contained file: the
// service worker and the page share modules but must not share a chunk whose
// name changes with its contents.
const script = {
  format: "esm",
  platform: "browser",
  target: "chrome121",
  outDir: "dist",
  // The two packs run in parallel into one folder, so neither may clean it;
  // the build script removes dist/ first.
  clean: false,
  dts: false,
  minify: false,
  sourcemap: false,
} as const;

export default defineConfig({
  pack: [
    { ...script, entry: ["src/background.ts"], copy: ["static/*"] },
    { ...script, entry: ["src/review.ts"] },
  ],
  test: {
    include: ["test/**/*.test.ts"],
  },
  fmt: {
    printWidth: 120,
  },
  lint: {
    options: {
      typeAware: true,
      typeCheck: true,
    },
  },
});
