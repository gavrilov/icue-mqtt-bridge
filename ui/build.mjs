// Builds the window: type-check + compile with tsc, copy the static files.
// No bundler: the output is one ES module, one stylesheet and one HTML file.
import { execFileSync } from "node:child_process";
import { copyFileSync, mkdirSync, rmSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { createRequire } from "node:module";

const root = dirname(fileURLToPath(import.meta.url));
const dist = join(root, "dist");
rmSync(dist, { recursive: true, force: true });
mkdirSync(dist, { recursive: true });

const tsc = createRequire(import.meta.url).resolve("typescript/bin/tsc");
execFileSync(process.execPath, [tsc, "-p", join(root, "tsconfig.json")], { stdio: "inherit" });

for (const file of ["index.html", "styles.css"]) {
  copyFileSync(join(root, file), join(dist, file));
}
console.log("ui built ->", dist);
