import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import {
  appendFileSync,
  closeSync,
  fstatSync,
  openSync,
  readSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  unlinkSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { DatabaseSync } from "node:sqlite";

const executable = resolve(
  process.argv[2] ??
    (process.platform === "win32"
      ? "target/release/pdce.exe"
      : "target/release/pdce"),
);
const count = Number(process.argv[3] ?? 5000);
assert(Number.isSafeInteger(count) && count > 0 && count <= 1000000);
const root = mkdtempSync(join(tmpdir(), "pdce-smoke-"));
const db = join(root, "test.db");
const channel = "1150000000000000000";
const owner = "315000000000000000";
const env = { ...process.env, PDCE_DB: db };
delete env.PDCE_TOKEN;

function run(...args) {
  const start = performance.now();
  const result = spawnSync(executable, args, {
    cwd: root,
    env,
    encoding: "utf8",
    timeout: 300000,
  });
  if (result.error) throw result.error;
  assert.equal(result.status, 0, result.stderr);
  console.log(
    args[0],
    Math.round(performance.now() - start),
    "ms",
    result.stderr.trim(),
  );
  return result;
}

function checkCount(archive) {
  assert.equal(
    archive.prepare("SELECT count(*) AS n FROM message").get().n,
    count,
  );
}

function checkImport(result, added, existing) {
  const report = result.stderr.match(
    /imported (\d+) messages .*\((\d+) already archived\)/,
  );
  assert(report, result.stderr);
  assert.equal(Number(report[1]), added);
  assert.equal(Number(report[2]), existing);
  const archive = new DatabaseSync(db, { readOnly: true });
  try {
    checkCount(archive);
  } finally {
    archive.close();
  }
}

try {
  const folder = join(root, "Messages", "c" + channel);
  mkdirSync(folder, { recursive: true });
  mkdirSync(join(root, "Account"));
  writeFileSync(
    join(root, "Account", "user.json"),
    JSON.stringify({ id: owner, username: "Test" }),
  );
  writeFileSync(
    join(folder, "channel.json"),
    JSON.stringify({ id: channel, name: "Archive test", type: "DM" }),
  );
  const transcript = join(folder, "messages.csv");
  writeFileSync(transcript, "ID,Timestamp,Contents,Attachments\n");
  for (let start = 0; start < count; start += 10000) {
    let chunk = "";
    for (let i = start; i < Math.min(count, start + 10000); i++) {
      chunk +=
        String(BigInt(channel) + BigInt(i)) +
        ",2023-09-09 00:00:00,Message " +
        i +
        ",\n";
    }
    appendFileSync(transcript, chunk);
  }
  const csv = run("import", ".");
  checkImport(csv, count, 0);
  unlinkSync(transcript);
  const json = join(folder, "messages.json");
  writeFileSync(json, "[");
  for (let start = 0; start < count; start += 10000) {
    let chunk = "";
    for (let i = start; i < Math.min(count, start + 10000); i++) {
      if (i > 0) chunk += ",";
      chunk += JSON.stringify({
        ID: String(BigInt(channel) + BigInt(i)),
        Contents: "Message " + i,
      });
    }
    appendFileSync(json, chunk);
  }
  appendFileSync(json, "]");
  const reimport = run("import", ".");
  checkImport(reimport, 0, count);
  run("export", channel, "--offline", "-o", "out.json");
  run("delete", "plan", "--dms");
  const summary = run("delete", "show", "--plan", "1").stdout.split("\t");
  assert.deepEqual(summary.slice(0, 3), ["1", channel, String(count)]);
  const archive = new DatabaseSync(db, { readOnly: true });
  try {
    assert.equal(
      archive.prepare("PRAGMA integrity_check").get().integrity_check,
      "ok",
    );
    checkCount(archive);
    assert.equal(archive.prepare("SELECT cursor FROM channel").get().cursor, 0);
  } finally {
    archive.close();
  }
  if (count <= 10000) {
    const data = JSON.parse(readFileSync(join(root, "out.json"), "utf8"));
    assert.equal(data.count, count);
    assert.equal(data.messages.at(-1).content, "Message " + (count - 1));
  } else {
    const fd = openSync(join(root, "out.json"), "r");
    try {
      const tail = Buffer.alloc(1024);
      assert.equal(
        readSync(fd, tail, 0, tail.length, fstatSync(fd).size - tail.length),
        tail.length,
      );
      assert(
        tail.toString().includes('"content":"Message ' + (count - 1) + '"'),
      );
      assert(
        tail
          .toString()
          .trimEnd()
          .endsWith('],"count":' + count + "}"),
      );
    } finally {
      closeSync(fd);
    }
  }
  env.PDCE_DB = join(root, "package.db");
  run("delete", "plan", "--dms", "--package", ".");
  const direct = run("delete", "show", "--plan", "1").stdout.split("\t");
  assert.deepEqual(direct.slice(0, 3), ["1", channel, String(count)]);
  console.log("Verified", count, "messages");
} finally {
  rmSync(root, { recursive: true, force: true });
}
