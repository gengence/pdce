import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import {
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { checksums, packages, verify, version } from "./artifacts.mjs";

function temporary(t) {
  const dir = mkdtempSync(join(tmpdir(), "pdce-artifacts-"));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  return dir;
}

for (const [target, executable, error] of [
  ["x86_64-unknown-linux-musl", "pdce", /Expected an ELF executable/],
  ["x86_64-pc-windows-gnu", "pdce.exe", /Expected a PE executable/],
]) {
  test("rejects invalid CLI files for " + target, (t) => {
    const dir = temporary(t);
    const release = join(dir, target, "release");
    mkdirSync(release, { recursive: true });
    writeFileSync(join(release, executable), "invalid");
    const result = spawnSync(
      process.execPath,
      [join(import.meta.dirname, "package.mjs"), target],
      { encoding: "utf8", env: { ...process.env, CARGO_TARGET_DIR: dir } },
    );
    assert.equal(result.status, 1);
    assert.match(result.stderr, error);
    assert.deepEqual(readdirSync(join(dir, "dist")), []);
  });
}

test("only complete, unchanged downloads match the manifest", (t) => {
  const dir = temporary(t);
  const { cli, desktop } = packages("linux-x64");
  const files = [cli, desktop];
  const path = join(dir, cli);
  writeFileSync(path, "cli");
  writeFileSync(join(dir, desktop), "desktop");
  writeFileSync(join(dir, "SHA256SUMS"), checksums(dir, files));
  verify(dir, files);
  assert.throws(() => verify(dir, [cli]));
  writeFileSync(path, "changed");
  assert.throws(() => verify(dir, files));
  writeFileSync(path, "");
  assert.throws(() => checksums(dir, files));
  rmSync(path);
  assert.throws(() => verify(dir, files));
});

test("a candidate combines all three verified platforms and the checked-out source", (t) => {
  const root = temporary(t);
  const files = [];
  for (const platform of ["linux-x64", "macos-arm64", "windows-x64"]) {
    const dir = join(
      root,
      "target/downloads",
      "pdce-" + platform + "-unsigned",
    );
    mkdirSync(dir, { recursive: true });
    const { cli, desktop } = packages(platform);
    writeFileSync(join(dir, cli), "cli-" + platform);
    writeFileSync(join(dir, desktop), "desktop-" + platform);
    writeFileSync(join(dir, "SHA256SUMS"), checksums(dir, [cli, desktop]));
    files.push(cli, desktop);
  }
  const output = join(root, "target/candidate");
  const revision = execFileSync("git", ["rev-parse", "HEAD"], {
    encoding: "utf8",
  }).trim();
  const source = "pdce-" + version + "-source.tar.gz";
  const options = { cwd: root, env: { ...process.env, GITHUB_SHA: revision } };
  execFileSync(
    process.execPath,
    [join(import.meta.dirname, "candidate.mjs")],
    options,
  );
  assert.equal(readFileSync(join(output, "REVISION"), "utf8"), revision + "\n");
  verify(output, [...files, source, "REVISION"]);
  const entries = execFileSync("tar", ["-tzf", join(output, source)], {
    encoding: "utf8",
  });
  assert(entries.split("\n").includes("pdce-" + version + "/Cargo.lock"));
});
