import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import {
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import {
  checksum,
  checksums,
  packages,
  verify,
  version,
} from "./artifacts.mjs";
import { selection } from "./release.mjs";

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
  assert.throws(() => verify(dir, [...files, cli]), /Duplicate artifact/);
  writeFileSync(path, "changed");
  assert.throws(() => verify(dir, files));
  writeFileSync(path, "");
  assert.throws(() => checksums(dir, files));
  rmSync(path);
  assert.throws(() => verify(dir, files));
});

test("the candidate verifies the exact tap path and formula contents", (t) => {
  const dir = temporary(t);
  const folder = join(dir, "Formula");
  const files = ["Formula/pdce.rb"];
  mkdirSync(folder);
  const path = join(folder, "pdce.rb");
  writeFileSync(path, "formula");
  writeFileSync(join(dir, "SHA256SUMS"), checksums(dir, files));
  assert.equal(
    readFileSync(join(dir, "SHA256SUMS"), "utf8"),
    checksum(dir, files[0]) + "  Formula/pdce.rb\n",
  );
  verify(dir, files);
  const extra = join(folder, "other.rb");
  writeFileSync(extra, "unexpected");
  assert.throws(() => verify(dir, files));
  rmSync(extra);
  writeFileSync(path, "changed");
  assert.throws(() => verify(dir, files));
  rmSync(folder, { recursive: true });
  const outside = temporary(t);
  writeFileSync(join(outside, "pdce.rb"), "formula");
  symlinkSync(outside, folder, "junction");
  assert.throws(() => verify(dir, files), /Invalid directory/);
});

test("ordinary CI builds both applications unless explicitly selected", () => {
  for (const ref of [
    "refs/heads/cli-v" + version,
    "refs/pull/1/merge",
    "refs/tags/nightly",
  ]) {
    assert.equal(selection(ref, ""), "both");
    for (const component of ["both", "cli", "desktop"])
      assert.equal(selection(ref, component), component);
  }
  for (const invalid of ["all", "CLI", "constructor", "cli\ncomponent=desktop"])
    assert.throws(() => selection("refs/heads/master", invalid));
});

const revision = execFileSync("git", ["rev-parse", "HEAD"], {
  encoding: "utf8",
}).trim();

function candidate(t, component, expected) {
  const root = temporary(t);
  const files = [];
  const input = join(root, "target/downloads");
  for (const platform of ["linux-x64", "macos-arm64", "windows-x64"]) {
    const dir = join(input, "pdce-" + component + "-" + platform + "-unsigned");
    mkdirSync(dir, { recursive: true });
    const names = packages(platform);
    const downloads = expected.map((key) => names[key]);
    for (const name of downloads) writeFileSync(join(dir, name), name);
    writeFileSync(join(dir, "SHA256SUMS"), checksums(dir, downloads));
    files.push(...downloads);
  }
  const output = join(root, "target/candidate");
  function run(sha = revision, ref = "refs/heads/main") {
    execFileSync(
      process.execPath,
      [join(import.meta.dirname, "candidate.mjs"), component],
      {
        cwd: root,
        env: { ...process.env, GITHUB_SHA: sha, GITHUB_REF: ref },
        stdio: "pipe",
      },
    );
  }
  return { input, output, files, run };
}

for (const [component, prefix, expected] of [
  ["both", "v", ["cli", "desktop"]],
  ["cli", "cli-v", ["cli"]],
  ["desktop", "desktop-v", ["desktop"]],
]) {
  test(
    prefix + " tags require the exact workspace version and selection",
    () => {
      const ref = "refs/tags/" + prefix + version;
      assert.equal(selection(ref, ""), component);
      assert.equal(selection(ref, component), component);
      assert.throws(() =>
        selection(ref, component === "both" ? "cli" : "both"),
      );
      assert.throws(() => selection(ref + ".1", ""));
      assert.throws(() => selection("refs/tags/" + prefix, ""));
    },
  );

  test(
    component + " release tags generate a formula only for stable CLI releases",
    (t) => {
      const { output, files, run } = candidate(t, component, expected);
      const tag = prefix + version;
      run(revision, "refs/tags/" + tag);
      const source = "pdce-" + version + "-source.tar.gz";
      files.push(source, "REVISION");
      if (expected.includes("cli") && /^\d+\.\d+\.\d+$/.test(version)) {
        const formula = readFileSync(join(output, "Formula/pdce.rb"), "utf8");
        const url = `https://github.com/gengence/pdce/releases/download/${tag}/${source}`;
        assert(formula.includes(`url "${url}"`));
        assert(formula.includes('sha256 "' + checksum(output, source) + '"'));
        assert.doesNotMatch(formula, /@[A-Z0-9]+@/);
        files.push("Formula/pdce.rb");
      }
      verify(output, files);
    },
  );

  test(
    component +
      " candidate contains only selected packages and matching source",
    (t) => {
      const { output, files, run } = candidate(t, component, expected);
      run();
      const source = "pdce-" + version + "-source.tar.gz";
      assert.equal(
        readFileSync(join(output, "REVISION"), "utf8"),
        revision + "\n",
      );
      verify(output, [...files, source, "REVISION"]);
      for (const name of files)
        assert.equal(readFileSync(join(output, name), "utf8"), name);
      const entries = execFileSync("tar", ["-tzf", join(output, source)], {
        encoding: "utf8",
      });
      assert(entries.split("\n").includes("pdce-" + version + "/Cargo.lock"));
    },
  );
}

test("a candidate rejects unexpected, missing or changed downloads and the wrong commit", (t) => {
  const { input, output, run } = candidate(t, "cli", ["cli"]);
  const dir = join(input, "pdce-cli-windows-x64-unsigned");
  const { cli, desktop } = packages("windows-x64");
  assert.throws(() => run("wrong"));
  writeFileSync(join(dir, desktop), "desktop");
  writeFileSync(join(dir, "SHA256SUMS"), checksums(dir, [cli, desktop]));
  assert.throws(() => run());
  rmSync(join(dir, desktop));
  writeFileSync(join(dir, "SHA256SUMS"), checksums(dir, [cli]));
  writeFileSync(join(dir, cli), "changed");
  assert.throws(() => run());
  rmSync(dir, { recursive: true });
  assert.throws(() => run());
  assert.throws(() => readdirSync(output), { code: "ENOENT" });
});
