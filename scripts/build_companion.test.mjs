// Tests for scripts/build_companion.sh and the Companion's bundle files. Nothing here builds a bundle (that needs a Mac with Xcode):
// the plan, the refusals and the files the script copies are checked, and the one-line wiring to the release scripts.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";

const root = path.resolve(import.meta.dirname, "..");
const read = (file) => fs.readFileSync(path.join(root, file), "utf8").replace(/\r\n/g, "\n");
const skip = process.platform === "win32" ? "bash-script tests do not run on Windows" : false;
const IDENTITY = "Developer ID Application: JPL Bible Church Ministries, Inc. (GGJT6738MD)";
const run = (args, env = {}) => {
  const r = spawnSync("bash", [path.join(root, "scripts/build_companion.sh"), ...args], { encoding: "utf8", env: { PATH: process.env.PATH, HOME: process.env.HOME, ...env }, timeout: 30_000 });
  return { ...r, output: `${r.stdout}${r.stderr}` };
};

test("the dry run prints the plan, signs nothing and needs no Mac", { skip }, () => {
  const plain = run(["--dry-run"]);
  assert.equal(plain.status, 0, plain.output);
  assert.match(plain.stdout, /bundle id org\.stagepilot\.companion, version \d+\.\d+\.\d+, macOS 13\.0 or newer/);
  assert.match(plain.stdout, /signing:  none \(unsigned\)/);
  assert.match(plain.stdout, /targets:  aarch64-apple-darwin x86_64-apple-darwin/);
  const release = run(["--dry-run", "--identity", IDENTITY, "--notarize", "--single-arch"]);
  assert.equal(release.status, 0, release.output);
  assert.match(release.stdout, /signing:  Developer ID, Hardened Runtime, notarized and stapled/);
  assert.match(release.stdout, /targets:  host/);
  assert.match(release.stdout, /notarize_macos_release\.sh --no-updater --dmg-builder/);
});

test("the version is the crate's version", { skip }, () => {
  const cargo = read("crates/stagepilot-companion/Cargo.toml").match(/^version = "([0-9.]+)"/m)[1];
  assert.match(run(["--dry-run"]).stdout, new RegExp(`StagePilot-Companion_${cargo.replace(/\./g, "\\.")}\\.dmg`));
});

test("flag mixes that would ship the wrong thing are refused, and a Linux box is told to use a Mac", { skip }, () => {
  for (const [args, why] of [
    [["--adhoc", "--identity", IDENTITY], /cannot be combined/],
    [["--notarize"], /needs --identity/],
    [["--notarize", "--adhoc"], /not --adhoc/],
    [["--identity", "Apple Distribution: x (ABCDE12345)"], /not an App Store app/],
    [["--identity", "Developer ID Application: x (ABCDE12345)", "--notarize", "--bogus"], /Unknown argument/],
  ]) {
    const r = run(args);
    assert.notEqual(r.status, 0, args.join(" "));
    assert.match(r.stderr, why, args.join(" "));
  }
  if (process.platform !== "darwin") {
    const r = run([]);
    assert.notEqual(r.status, 0);
    assert.match(r.stderr, /built on a Mac/);
  }
});

test("the bundle files say what the Companion is, and ask macOS for nothing it does not use", () => {
  const info = read("crates/stagepilot-companion/macos/Info.plist");
  assert.match(info, /<key>CFBundleIdentifier<\/key>\s*<string>org\.stagepilot\.companion<\/string>/);
  assert.match(info, /<key>CFBundleExecutable<\/key>\s*<string>StagePilot Companion<\/string>/);
  assert.match(info, /@VERSION@/);
  assert.match(info, /<key>NSAppleEventsUsageDescription<\/key>/);
  const entitlements = read("crates/stagepilot-companion/macos/entitlements.plist").replace(/<!--[\s\S]*?-->/g, "");
  assert.deepEqual([...entitlements.matchAll(/<key>([^<]+)<\/key>/g)].map((m) => m[1]), ["com.apple.security.automation.apple-events"]);
  assert.doesNotMatch(entitlements, /app-sandbox|allow-jit|allow-unsigned|disable-library-validation/);
  // The window's code: the real macOS prompt, the login choice, no network and no scripts of its own.
  const shell = read("crates/stagepilot-companion/macos/Shell.swift");
  assert.match(shell, /AXIsProcessTrustedWithOptions/);
  assert.match(shell, /SMAppService\.mainApp/);
  assert.match(shell, /Contents\/Helpers\/stagepilot-companion/);
  assert.doesNotMatch(shell, /URLSession|NSAppleScript|\/usr\/bin\/osascript/);
});

test("the build script uses the release scripts rather than copying them", () => {
  const build = read("scripts/build_companion.sh");
  assert.match(build, /sign_macos_bundle\.sh/);
  assert.match(build, /--hardened --entitlements/);
  assert.match(build, /notarize_macos_release\.sh/);
  assert.doesNotMatch(build, /notarytool|stapler/, "notarization lives in scripts/notarize_macos_release.sh");
  assert.match(read("desktop/package.json"), /build_companion\.test\.mjs/);
});
