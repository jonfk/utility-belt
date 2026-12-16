// Build script: bundles the service worker and review page, copies static/.
// Uses only bun and node built-ins so it runs without node_modules.
import { cpSync, existsSync, readdirSync, rmSync } from "node:fs";
import { join } from "node:path";

const root = import.meta.dir;
const dist = join(root, "dist");
const staticDir = join(root, "static");

rmSync(dist, { recursive: true, force: true });

const result = await Bun.build({
  entrypoints: [join(root, "src/background.ts"), join(root, "src/review.ts")],
  outdir: dist,
  target: "browser",
  format: "esm",
  splitting: false,
  minify: false,
  sourcemap: "none",
  naming: "[name].[ext]",
});

if (!result.success) {
  for (const log of result.logs) console.error(log);
  process.exit(1);
}

if (existsSync(staticDir)) {
  for (const entry of readdirSync(staticDir)) {
    cpSync(join(staticDir, entry), join(dist, entry), { recursive: true });
  }
}

const files = readdirSync(dist).sort();
console.log(`built ${files.length} files into dist/: ${files.join(", ")}`);
