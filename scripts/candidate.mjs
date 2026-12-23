import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { copyFileSync, mkdirSync, readdirSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { checksums, packages, root, verify, version } from "./artifacts.mjs";
import { components } from "./release.mjs";

assert(process.argv.length <= 3, "Expected one component");
const component = process.argv[2] ?? "both";
const selected = components(component);
const input = "target/downloads";
const output = "target/candidate";
const platforms = ["linux-x64", "macos-arm64", "windows-x64"];
const artifacts = platforms.map(
  (platform) => "pdce-" + component + "-" + platform + "-unsigned",
);
assert.deepEqual(readdirSync(input).sort(), artifacts);
const revision = execFileSync("git", ["-C", root, "rev-parse", "HEAD"], {
  encoding: "utf8",
}).trim();
assert.equal(revision, process.env.GITHUB_SHA);
const downloads = platforms.flatMap((platform, index) => {
  const dir = join(input, artifacts[index]);
  const names = packages(platform);
  const files = selected.map((key) => names[key]);
  verify(dir, files);
  return files.map((name) => ({ dir, name }));
});
mkdirSync(output);
const files = [];
for (const { dir, name } of downloads) {
  copyFileSync(join(dir, name), join(output, name));
  files.push(name);
}
const source = "pdce-" + version + "-source.tar.gz";
execFileSync("git", [
  "-C",
  root,
  "archive",
  "--format=tar.gz",
  "--prefix=pdce-" + version + "/",
  "--output=" + resolve(output, source),
  revision,
]);
writeFileSync(join(output, "REVISION"), revision + "\n");
files.push(source, "REVISION");
writeFileSync(join(output, "SHA256SUMS"), checksums(output, files));
verify(output, files);
