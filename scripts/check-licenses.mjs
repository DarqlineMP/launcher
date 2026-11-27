// Fails when an npm package in package-lock.json has a license outside the allowlist
// (docs: README.md "Dependencies"). The lockfile records each package's license, so no extra tool is needed.
import { readFileSync } from "node:fs";

const ALLOWED = new Set([
  "MIT",
  "ISC",
  "BSD-2-Clause",
  "BSD-3-Clause",
  "0BSD",
  "Apache-2.0",
  "MPL-2.0",
  "CC0-1.0",
  "BlueOak-1.0.0",
]);

// An SPDX expression passes when one side of every OR, or every side of an AND, is allowed.
function allowed(expr) {
  const e = expr.trim().replace(/^\((.*)\)$/, "$1");
  if (e.includes(" OR ")) return e.split(" OR ").some(allowed);
  if (e.includes(" AND ")) return e.split(" AND ").every(allowed);
  return ALLOWED.has(e);
}

const lock = JSON.parse(readFileSync(new URL("../package-lock.json", import.meta.url), "utf8"));
const bad = [];
for (const [path, pkg] of Object.entries(lock.packages ?? {})) {
  if (path === "") continue;
  const license = pkg.license;
  if (typeof license !== "string" || !allowed(license)) bad.push(`${path}: ${JSON.stringify(license ?? null)}`);
}
if (bad.length) {
  console.error(`Packages with a license outside the allowlist:\n  ${bad.join("\n  ")}`);
  process.exit(1);
}
console.log(`npm licenses ok (${Object.keys(lock.packages).length - 1} packages)`);
