import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { lstatSync, readdirSync, readFileSync } from "node:fs";
import { join, resolve } from "node:path";
import desktop from "../apps/desktop/package.json" with { type: "json" };
import config from "../apps/desktop/src-tauri/tauri.conf.json" with { type: "json" };

export const root = resolve(import.meta.dirname, "..");
const metadata = JSON.parse(
  execFileSync(
    "cargo",
    ["metadata", "--locked", "--no-deps", "--format-version", "1"],
    { cwd: root },
  ),
);
export const version = metadata.packages.find(
  (pkg) => pkg.name === "pdce-cli",
).version;
export const targetDir = metadata.target_directory;
assert.equal(
  metadata.packages.find((pkg) => pkg.name === "pdce-desktop").version,
  version,
);
assert.equal(
  desktop.version,
  version,
  "Desktop package version differs from Cargo",
);
assert.equal(
  config.version ?? version,
  version,
  "Tauri version differs from Cargo",
);

export function packages(platform) {
  const suffix = version + "-" + platform + "-unsigned";
  const [os] = platform.split("-");
  const extension = { macos: ".app.zip", linux: ".deb", windows: ".exe" }[os];
  assert(extension, "Unknown platform " + platform);
  return {
    suffix,
    cli: "pdce-cli-" + suffix + (os === "windows" ? ".zip" : ".tar.gz"),
    desktop: "pdce-desktop-" + suffix + extension,
  };
}

export function checksum(dir, name) {
  const path = join(dir, name);
  const stat = lstatSync(path);
  assert(stat.isFile() && stat.size > 0, "Invalid artifact " + name);
  return createHash("sha256").update(readFileSync(path)).digest("hex");
}

export function checksums(dir, files) {
  return files.map((name) => checksum(dir, name) + "  " + name + "\n").join("");
}

export function verify(dir, files) {
  assert.equal(new Set(files).size, files.length, "Duplicate artifact");
  const directories = new Map();
  for (const file of [...files, "SHA256SUMS"]) {
    let path = dir;
    for (const name of file.split("/")) {
      if (!directories.has(path)) directories.set(path, new Set());
      directories.get(path).add(name);
      path = join(path, name);
    }
  }
  for (const [path, names] of directories) {
    assert(lstatSync(path).isDirectory(), "Invalid directory " + path);
    assert.deepEqual(new Set(readdirSync(path)), names);
  }
  const manifest = join(dir, "SHA256SUMS");
  assert(lstatSync(manifest).isFile());
  assert.equal(readFileSync(manifest, "utf8"), checksums(dir, files));
}
