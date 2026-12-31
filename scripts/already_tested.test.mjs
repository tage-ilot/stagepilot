// scripts/ci/already_tested.sh with a stand-in for `gh`: what a push to main may leave out, and that every doubt runs the tests.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const read = (file) => fs.readFileSync(path.join(root, file), "utf8").replaceAll("\r\n", "\n");
const SHA = "a".repeat(40);
const BEFORE = "b".repeat(40);
const windows = process.platform === "win32";

/** `answers`: what `gh api` returns for the compare, runs and caches addresses (already through --jq); null makes that call fail. */
function run({ event = "push", message = "Merge", before = BEFORE, answers = {}, caches = [] } = {}) {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), "already-tested-"));
  try {
    const all = { compare: "crates/stagepilot-server/src/app.rs", runs: "1", caches: "1", ...answers };
    const cases = Object.entries({ compare: "/compare/", runs: "/actions/workflows/", caches: "/actions/caches" }).map(([key, address]) => {
      if (all[key] !== null) fs.writeFileSync(path.join(directory, key), `${all[key]}\n`);
      return `*${address}*) ${all[key] === null ? "exit 1" : `cat "${path.join(directory, key)}"`} ;;`;
    });
    fs.writeFileSync(path.join(directory, "gh"), `#!/usr/bin/env bash\necho "$2" >> "${directory}/asked"\ncase "$2" in\n${cases.join("\n")}\n*) exit 1 ;;\nesac\n`, { mode: 0o755 });
    const output = path.join(directory, "output");
    const done = spawnSync("bash", [path.join(root, "scripts/ci/already_tested.sh"), "rust.yml", ...caches], {
      encoding: "utf8",
      env: { ...process.env, PATH: `${directory}:${process.env.PATH}`, GITHUB_EVENT_NAME: event, GITHUB_REPOSITORY: "o/r", GITHUB_SHA: SHA, GITHUB_OUTPUT: output, BEFORE: before, MESSAGE: message },
    });
    assert.equal(done.status, 0, done.stderr);
    const asked = path.join(directory, "asked");
    return { ...Object.fromEntries(fs.readFileSync(output, "utf8").trim().split("\n").map((l) => l.split("="))), asked: fs.existsSync(asked) ? fs.readFileSync(asked, "utf8") : "" };
  } finally {
    fs.rmSync(directory, { recursive: true, force: true });
  }
}
const says = (options, skip, native, why) => {
  const { skip: s, native: n } = run(options);
  assert.deepEqual({ s, n }, { s: String(skip), n: String(native) }, why);
};

test("a push of a commit that already passed is skipped, and asks for exactly that commit", { skip: windows }, () => {
  says({}, true, true);
  assert.match(run().asked, new RegExp(`rust\\.yml/runs\\?head_sha=${SHA}&status=success`));
  says({ caches: ["rust-v3-macos-15-"] }, true, true);
});

test("pull requests and manual runs always test everything", { skip: windows }, () => {
  says({ event: "pull_request" }, false, true);
  says({ event: "workflow_dispatch" }, false, true);
});

test("whatever is not known or not proven runs everything", { skip: windows }, () => {
  says({ answers: { runs: "0" } }, false, true, "no green run");
  says({ answers: { runs: null } }, false, true, "GitHub does not answer");
  says({ answers: { runs: "null" } }, false, true, "an answer that is no number");
  says({ answers: { compare: null } }, false, true, "the changed files cannot be read");
  says({ answers: { compare: "" } }, false, true, "history was rewritten, or the list is too long");
  for (const before of ["", "0".repeat(40), "main"]) says({ before }, false, true, `before=${before}`);
});

test("main runs when it has to save a cache", { skip: windows }, () => {
  const caches = ["rust-v3-macos-15-", "rust-v3-windows-latest-"];
  says({ caches, answers: { caches: "0" } }, false, true);
  says({ caches, answers: { caches: null } }, false, true);
  says({ caches, answers: { compare: "README.md\nCargo.lock" } }, false, true);
  says({ answers: { compare: "README.md\nCargo.lock" } }, true, true, "a workflow without a cache does not care");
});

test("only a real release commit leaves macOS and Windows to the release workflow", { skip: windows }, () => {
  const files = "CHANGELOG.md\ndesktop/package.json\ndesktop/src-tauri/Cargo.lock\ndesktop/src-tauri/tauri.conf.json\nfrontend/package-lock.json\ncrates/stagepilot-lights/assets/lightkey-helper/SHA256SUMS.sig";
  const answers = { compare: files, runs: "0" };
  says({ message: "Release StagePilot v2.48.4\n\nNotes", answers }, false, false);
  says({ message: "Release StagePilot v2.48.4-rc.5", answers }, false, false);
  says({ message: "Release StagePilot v2.48.4 and a fix", answers }, false, true, "another title");
  says({ message: "Bump", answers }, false, true, "no release title");
  says({ message: "Release StagePilot v2.48.4", answers: { compare: `${files}\ncrates/stagepilot-server/src/app.rs`, runs: "0" } }, false, true, "it changes code");
  says({ message: "Release StagePilot v2.48.4", answers: { compare: `${files}\ncrates/stagepilot-lights/assets/lightkey-helper/helper.py`, runs: "0" } }, false, true, "it changes a helper");
});

test("every CI job asks first, and a release is published only after both the checks and the build", () => {
  for (const file of ["ci.yml", "rust.yml"]) {
    const text = read(`.github/workflows/${file}`);
    const jobs = text.slice(text.indexOf("\njobs:\n")).split(/\n(?=  [a-z-]+:\n)/).slice(1);
    assert.ok(jobs.length > 2, file);
    assert.match(jobs[0], /^ {2}already-tested:/);
    assert.ok(jobs[0].includes(`bash scripts/ci/already_tested.sh ${file}`), file);
    for (const job of jobs.slice(1)) {
      assert.match(job, /\n {4}needs: already-tested\n {4}if: needs\.already-tested\.outputs\.skip != 'true'/, `${file}: ${job.split("\n")[0]}`);
      assert.equal(/outputs\.native != 'false'/.test(job), /runs-on: (windows|\$\{\{ matrix\.runner)/.test(job), `${file}: ${job.split("\n")[0]}`);
    }
  }
  const rust = read(".github/workflows/rust.yml");
  assert.doesNotMatch(rust, /STAGEPILOT_QUICK_SONG_TESTS/, "the pull request run is the full one, because main does not repeat it");
  for (const [, runner] of rust.matchAll(/runner: ([a-z0-9-]+)/g)) assert.ok(rust.includes(` rust-v3-${runner}-`), `the cache of ${runner} is looked for`);
  const release = read(".github/workflows/release-macos.yml");
  assert.match(release, /name: Publish release and updater manifest\n {4}needs: \[checks, build\]\n/);
  const checks = release.slice(release.indexOf("\n  checks:"), release.indexOf("\n  build:"));
  assert.match(checks, /scripts\/validate_application\.sh/);
  assert.match(checks, /scripts\/test_macos_uninstaller\.sh/);
  assert.doesNotMatch(checks, /secrets\.|environment:/, "the checks need no secret");
  for (const runner of ["macos-15", "macos-15-intel", "windows-latest"]) assert.ok(checks.includes(`runner: ${runner}}`), runner);
});
