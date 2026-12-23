import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { copyFileSync, mkdirSync, readdirSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { checksums, packages, root, verify, version } from "./artifacts.mjs";

const input = "target/downloads";
const output = "target/candidate";
const platforms = ["linux-x64", "macos-arm64", "windows-x64"];
const artifacts = platforms.map((platform) => "pdce-" + platform + "-unsigned");
assert.deepEqual(readdirSync(input).sort(), artifacts);
mkdirSync(output);
const files = [];
for (const platform of platforms) {
  const dir = join(input, "pdce-" + platform + "-unsigned");
  const { cli, desktop } = packages(platform);
  verify(dir, [cli, desktop]);
  for (const name of [cli, desktop]) {
    copyFileSync(join(dir, name), join(output, name));
    files.push(name);
  }
}
const revision = execFileSync("git", ["-C", root, "rev-parse", "HEAD"], {
  encoding: "utf8",
}).trim();
assert.equal(revision, process.env.GITHUB_SHA);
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
