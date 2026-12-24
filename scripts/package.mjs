import assert from "node:assert/strict";
import { execFileSync, execSync } from "node:child_process";
import { parseArgs } from "node:util";
import {
  appendFileSync,
  copyFileSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  readdirSync,
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
  checksums,
  packages,
  targetDir,
  verify,
  version,
} from "./artifacts.mjs";
import { components } from "./release.mjs";

const { values, positionals } = parseArgs({
  options: { build: { type: "boolean" } },
  allowPositionals: true,
});
assert(positionals.length <= 1, "Expected one component or CLI target");
const [choice = "both"] = positionals;
const platforms = {
  "x86_64-pc-windows-gnu": "windows-x64-gnu",
  "x86_64-unknown-linux-musl": "linux-x64-musl",
};
const target = Object.hasOwn(platforms, choice) ? choice : undefined;
assert(!target || !values.build, "Build cross-target CLIs separately");
const selected = components(target ? "cli" : choice);
const native = { darwin: "macos", win32: "windows", linux: "linux" }[
  process.platform
];
assert(native, "Unsupported platform " + process.platform);
const platform = target ? platforms[target] : native + "-" + process.arch;
const names = packages(platform);
const { suffix, cli, desktop } = names;
const root = join(targetDir, target ?? "", "release");
const bundle = join(root, "bundle");
const dist = join(targetDir, "dist");
const files = selected.map((component) => names[component]);
if (values.build) {
  if (selected.includes("cli"))
    execFileSync(
      "cargo",
      ["build", "--release", "--locked", "-p", "pdce-cli"],
      {
        stdio: "inherit",
      },
    );
  if (selected.includes("desktop"))
    execSync("pnpm --dir apps/desktop tauri build --ci --no-sign -- --locked", {
      stdio: "inherit",
    });
}
mkdirSync(dist, { recursive: true });
const output = mkdtempSync(join(dist, suffix + "-"));
const stage = mkdtempSync(join(tmpdir(), "pdce-package-"));
const unpacked = join(stage, "unpacked");

function installer(folder, name) {
  const path = join(output, desktop);
  copyFileSync(join(bundle, folder, "pdce_" + version + "_" + name), path);
  return path;
}

function peHeader(bytes) {
  assert.equal(
    bytes.toString("latin1", 0, 2),
    "MZ",
    "Expected a PE executable",
  );
  const offset = bytes.readUInt32LE(60);
  assert.equal(bytes.readUInt32LE(offset), 0x4550);
  return offset;
}

function verifyTarget(binary, windows) {
  const bytes = readFileSync(binary);
  if (windows) {
    const offset = peHeader(bytes);
    assert.equal(bytes.readUInt16LE(offset + 4), 0x8664, "Expected x86-64");
    assert.equal(bytes.readUInt16LE(offset + 24), 0x20b, "Expected PE32+");
  } else {
    assert.equal(
      bytes.toString("latin1", 0, 4),
      "\x7fELF",
      "Expected an ELF executable",
    );
    assert.equal(bytes[4], 2, "Expected ELF64");
    assert.equal(bytes[5], 1, "Expected little-endian ELF");
    assert(
      [2, 3].includes(bytes.readUInt16LE(16)),
      "Expected an executable or PIE",
    );
    assert.equal(bytes.readUInt16LE(18), 62, "Expected x86-64");
    assert.notEqual(bytes.readBigUInt64LE(24), 0n, "Missing entry point");
  }
}

function packageCli() {
  const windows = platform.startsWith("windows-");
  const executable = windows ? "pdce.exe" : "pdce";
  const tar =
    native === "macos"
      ? "/usr/bin/tar"
      : native === "windows"
        ? join(process.env.SystemRoot, "System32", "tar.exe")
        : "tar";
  for (const path of ["LICENSE", "README.md"])
    copyFileSync(path, join(stage, path));
  copyFileSync(join(root, executable), join(stage, executable));
  if (target) verifyTarget(join(stage, executable), windows);
  const path = join(output, cli);
  const contents = [executable, "LICENSE", "README.md"];
  if (windows && native === "linux") {
    execFileSync("zip", ["-q", path, ...contents], { cwd: stage });
    execFileSync("unzip", ["-q", path, "-d", unpacked]);
  } else {
    execFileSync(
      tar,
      [windows ? "-acf" : "-czf", path, "-C", stage, ...contents],
      { env: { ...process.env, COPYFILE_DISABLE: "1" } },
    );
    execFileSync(tar, ["-xf", path, "-C", unpacked]);
  }
  const binary = join(unpacked, executable);
  assert.deepEqual(readdirSync(unpacked).sort(), contents.sort());
  for (const name of contents)
    assert(
      readFileSync(join(unpacked, name)).equals(
        readFileSync(join(stage, name)),
      ),
      name,
    );
  if (target) return;
  assert.equal(
    execFileSync(binary, ["--version"], { encoding: "utf8" }).trim(),
    "pdce " + version,
  );
  execFileSync(
    process.execPath,
    ["scripts/smoke.mjs", binary, process.env.PDCE_SMOKE_COUNT ?? "5000"],
    { stdio: "inherit" },
  );
  if (native === "macos" && process.arch === "arm64")
    execFileSync("codesign", ["--verify", "--strict", binary]);
}

function packageMacos() {
  const app = join(stage, "pdce.app");
  execFileSync("ditto", [join(bundle, "macos/pdce.app"), app]);
  execFileSync("codesign", ["--force", "--sign", "-", "--timestamp=none", app]);
  const zip = join(output, desktop);
  execFileSync("ditto", ["-c", "-k", "--keepParent", app, zip]);
  execFileSync("ditto", ["-x", "-k", zip, unpacked]);
  execFileSync("codesign", [
    "--verify",
    "--deep",
    "--strict",
    join(unpacked, "pdce.app"),
  ]);
  const contents = join(unpacked, "pdce.app/Contents");
  const plist = join(contents, "Info.plist");
  const info = JSON.parse(
    execFileSync("plutil", ["-convert", "json", "-o", "-", plist]),
  );
  assert.equal(info.CFBundleShortVersionString, version);
  assert.equal(info.CFBundleIdentifier, "com.clbl.pdce");
  assert.equal(info.CFBundleExecutable, "pdce-desktop");
  const path = join(contents, "MacOS", info.CFBundleExecutable);
  assert(statSync(path).mode & 0o111);
  execFileSync("lipo", [
    path,
    "-verify_arch",
    process.arch === "arm64" ? "arm64" : "x86_64",
  ]);
}

function packageLinux() {
  const arch = process.arch === "x64" ? "amd64" : process.arch;
  const deb = installer("deb", arch + ".deb");
  const field = (name) =>
    execFileSync("dpkg-deb", ["--field", deb, name], {
      encoding: "utf8",
    }).trim();
  assert.equal(field("Package"), "pdce");
  assert.equal(field("Version"), version);
  assert.equal(field("Architecture"), arch);
  execFileSync("dpkg-deb", ["-x", deb, unpacked]);
  assert(statSync(join(unpacked, "usr/bin/pdce-desktop")).mode & 0o111);
}

function packageWindows() {
  const exe = installer("nsis", process.arch + "-setup.exe");
  execFileSync("7z", ["t", "-tnsis", exe]);
  peHeader(readFileSync(exe));
}

try {
  mkdirSync(unpacked);
  if (selected.includes("cli")) packageCli();
  if (selected.includes("desktop")) {
    if (native === "macos") packageMacos();
    else if (native === "linux") packageLinux();
    else packageWindows();
  }
  writeFileSync(join(output, "SHA256SUMS"), checksums(output, files));
  verify(output, files);
  if (process.env.GITHUB_OUTPUT)
    appendFileSync(process.env.GITHUB_OUTPUT, "path=" + output + "\n");
  else console.log(output);
} catch (error) {
  rmSync(output, { recursive: true, force: true });
  throw error;
} finally {
  rmSync(stage, { recursive: true, force: true });
}
