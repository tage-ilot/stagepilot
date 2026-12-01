// Tests for the Developer ID signing / notarization release path. No Apple call is ever made:
// scripts/testdata/fake_apple_tools.sh stands in for xcrun, codesign, security, spctl, ditto,
// hdiutil, xattr, npx and uuidgen on PATH and records every call, so the tests prove the ORDER of
// the operations, the Hardened Runtime flags, that the archive and DMG are built from the STAPLED
// app, the failure paths, that no secret value reaches the log, and that temp files are removed.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";

const root = path.resolve(import.meta.dirname, "..");
const read = (file) => fs.readFileSync(path.join(root, file), "utf8").replace(/\r\n/g, "\n");
const skip = process.platform === "win32" ? "bash-script tests do not run on Windows" : false;

const SECRETS = {
  MACOS_DEVELOPER_ID_P12_BASE64: "UDEyLXNlY3JldC1ib2R5LWRldmlk",
  MACOS_DEVELOPER_ID_P12_PASSWORD: "p12-password-SECRET-1",
  APPLE_NOTARY_KEY_P8_BASE64: Buffer.from("-----BEGIN PRIVATE KEY-----\nNOTARY-KEY-SECRET\n-----END PRIVATE KEY-----\n").toString("base64"),
  APPLE_NOTARY_KEY_ID: "KEYID-SECRET-77",
  APPLE_NOTARY_ISSUER_ID: "69a6de70-ISSUER-SECRET",
  APPLE_TEAM_ID: "GGJT6738MD",
};
const IDENTITY = "Developer ID Application: JPL Bible Church Ministries, Inc. (GGJT6738MD)";
const SELF_SIGNED = {
  MACOS_SIGNING_P12_BASE64: "c2VsZi1zaWduZWQtcDEy",
  MACOS_SIGNING_P12_PASSWORD: "self-signed-password-SECRET",
};
// The team id is public (it is in the identity name and the designated requirement), so it is not a secret.
const LEAKABLE = [...Object.values({ ...SECRETS, APPLE_TEAM_ID: "" }).filter(Boolean), ...Object.values(SELF_SIGNED), "NOTARY-KEY-SECRET"];

const MACHO = Buffer.concat([Buffer.from([0xcf, 0xfa, 0xed, 0xfe]), Buffer.alloc(32)]);

/** A scratch world: fake tools first on PATH, a fake bundle dir, a private TMPDIR. */
function world() {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "sp-notarize-test-"));
  const bin = path.join(dir, "bin");
  const tmp = path.join(dir, "tmp");
  fs.mkdirSync(bin);
  fs.mkdirSync(tmp);
  const shim = path.join(root, "scripts/testdata/fake_apple_tools.sh");
  for (const tool of ["xcrun", "codesign", "security", "spctl", "ditto", "hdiutil", "xattr", "npx", "uuidgen"]) {
    fs.copyFileSync(shim, path.join(bin, tool));
    fs.chmodSync(path.join(bin, tool), 0o755);
  }
  const log = path.join(dir, "calls.log");
  fs.writeFileSync(log, "");
  const bundle = path.join(dir, "bundle");
  const app = path.join(bundle, "macos/StagePilot.app");
  fs.mkdirSync(path.join(app, "Contents/MacOS"), { recursive: true });
  fs.mkdirSync(path.join(app, "Contents/Resources/tools"), { recursive: true });
  fs.writeFileSync(
    path.join(app, "Contents/Info.plist"),
    '<?xml version="1.0"?>\n<plist version="1.0"><dict>\n<key>CFBundleExecutable</key>\n<string>stagepilot-desktop</string>\n</dict></plist>\n',
  );
  fs.writeFileSync(path.join(app, "Contents/MacOS/stagepilot-desktop"), MACHO, { mode: 0o755 });
  fs.writeFileSync(path.join(app, "Contents/Resources/cloudflared"), MACHO, { mode: 0o755 });
  fs.writeFileSync(path.join(app, "Contents/Resources/tools/extra-helper"), MACHO, { mode: 0o755 });
  fs.writeFileSync(path.join(app, "Contents/Resources/readme.txt"), "not a binary\n");
  const archive = path.join(bundle, "macos/StagePilot.app.tar.gz");
  fs.writeFileSync(archive, "old archive");
  fs.writeFileSync(`${archive}.sig`, "old signature");
  const dmg = path.join(bundle, "dmg/StagePilot_1.0.0_aarch64.dmg");
  fs.mkdirSync(path.dirname(dmg), { recursive: true });
  fs.writeFileSync(dmg, "old dmg");
  const env = {
    PATH: `${bin}${path.delimiter}${process.env.PATH}`,
    HOME: dir,
    TMPDIR: tmp,
    SHIM_LOG: log,
    TAURI_SIGNING_PRIVATE_KEY: "updater-key",
  };
  const run = (script, args = [], extra = {}) => {
    const result = spawnSync("bash", [path.join(root, "scripts", script), ...args], {
      env: { ...env, ...extra },
      encoding: "utf8",
      timeout: 60_000,
    });
    return { ...result, output: `${result.stdout}${result.stderr}` };
  };
  const calls = () => fs.readFileSync(log, "utf8").split("\n").filter((l) => l && !l.startsWith("META "));
  const meta = () => fs.readFileSync(log, "utf8").split("\n").filter((l) => l.startsWith("META ")).map((l) => l.slice(5));
  const leftovers = () => fs.readdirSync(tmp);
  return { dir, bin, tmp, bundle, app, archive, dmg, env, run, calls, meta, leftovers, cleanup: () => fs.rmSync(dir, { recursive: true, force: true }) };
}

/** Index of the first call matching `pattern` at or after `from`; fails the test if there is none. */
function find(lines, pattern, from = 0) {
  const i = lines.findIndex((line, n) => n >= from && pattern.test(line));
  assert.ok(i >= 0, `expected a call matching ${pattern} after #${from}, got:\n${lines.join("\n")}`);
  return i;
}
function assertOrder(lines, patterns) {
  let at = -1;
  for (const pattern of patterns) at = find(lines, pattern, at + 1);
}
function assertNoSecrets(output, label) {
  for (const secret of LEAKABLE) assert.ok(!output.includes(secret), `${label} leaked a secret value (${secret.slice(0, 6)}...)`);
}

const notarizeArgs = (w, extra = []) => ["--app", w.app, "--dmg", w.dmg, "--archive", w.archive, "--identity", IDENTITY, "--keychain", "/tmp/kc.keychain-db", ...extra];
const notarizeEnv = {
  APPLE_NOTARY_KEY_P8_BASE64: SECRETS.APPLE_NOTARY_KEY_P8_BASE64,
  APPLE_NOTARY_KEY_ID: SECRETS.APPLE_NOTARY_KEY_ID,
  APPLE_NOTARY_ISSUER_ID: SECRETS.APPLE_NOTARY_ISSUER_ID,
};

test("secret sets choose the signing path and a half-configured set never falls back", { skip }, () => {
  const w = world();
  try {
    const choose = (env) => w.run("macos_release_secrets.sh", [], env);
    assert.equal(choose(SECRETS).stdout.trim(), "developer-id");
    assert.equal(choose({ ...SECRETS, ...SELF_SIGNED }).stdout.trim(), "developer-id");
    assert.equal(choose(SELF_SIGNED).stdout.trim(), "self-signed");
    // Some of the Developer ID secrets: a clear failure, even when the self-signed secrets exist.
    for (const missing of Object.keys(SECRETS)) {
      const { [missing]: _omitted, ...partial } = SECRETS;
      const result = choose({ ...partial, ...SELF_SIGNED });
      assert.notEqual(result.status, 0, `missing ${missing} must fail`);
      assert.equal(result.stdout.trim(), "", "no path is named on failure");
      assert.match(result.stderr, new RegExp(`half-configured: missing ${missing}`));
      assert.match(result.stderr, /Refusing to fall back/);
      assertNoSecrets(result.output, `half-configured without ${missing}`);
    }
    // Nothing configured, or only half of the self-signed pair: still no ad-hoc.
    const none = choose({});
    assert.notEqual(none.status, 0);
    assert.match(none.stderr, /refusing an ad-hoc release/);
    assert.notEqual(choose({ MACOS_SIGNING_P12_BASE64: "x" }).status, 0);
  } finally {
    w.cleanup();
  }
});

test("sign_macos_bundle --hardened signs inside-out with the runtime, timestamp and entitlements", { skip }, () => {
  const w = world();
  try {
    const entitlements = path.join(root, "desktop/src-tauri/entitlements.plist");
    const result = w.run("sign_macos_bundle.sh", ["--app", w.app, "--identity", IDENTITY, "--keychain", "/tmp/kc", "--hardened", "--entitlements", entitlements]);
    assert.equal(result.status, 0, result.output);
    const signs = w.calls().filter((l) => /^codesign --force/.test(l));
    assert.equal(signs.length, 3, signs.join("\n"));
    for (const line of signs) {
      assert.match(line, /--options runtime --timestamp/);
      assert.match(line, new RegExp(`--sign ${IDENTITY.replace(/[()]/g, "\\$&")}`));
      assert.doesNotMatch(line, /--timestamp=none/);
    }
    // Helpers first (cloudflared, then the other Mach-O file), the app last with the entitlements.
    assert.match(signs[0], /--identifier org\.stagepilot\.cloudflared .*Resources\/cloudflared$/);
    assert.match(signs[1], /--identifier org\.stagepilot\.helper\.extra-helper .*tools\/extra-helper$/);
    assert.match(signs[2], new RegExp(`--identifier org\\.stagepilot\\.desktop --entitlements ${entitlements.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")} ${w.app.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}$`));
    for (const line of signs.slice(0, 2)) assert.doesNotMatch(line, /--entitlements/);
    // The main executable is signed by the bundle signature, a text file never.
    assert.ok(!signs.some((l) => /MacOS\/stagepilot-desktop$|readme\.txt/.test(l)));
    const all = w.calls();
    assertOrder(all, [/--identifier org\.stagepilot\.helper/, /--identifier org\.stagepilot\.desktop/, /^codesign --verify --deep --strict/]);
    assert.match(result.stdout, /designated => identifier "org\.stagepilot\.desktop" and anchor apple generic/);
  } finally {
    w.cleanup();
  }
});

test("sign_macos_bundle keeps the old self-signed path unchanged and rejects bad flag mixes", { skip }, () => {
  const w = world();
  try {
    const result = w.run("sign_macos_bundle.sh", ["--app", w.app, "--identity", "StagePilot Beta Code Signing", "--keychain", "/tmp/kc"]);
    assert.equal(result.status, 0, result.output);
    const signs = w.calls().filter((l) => /^codesign --force/.test(l));
    assert.equal(signs.length, 2, "cloudflared, then the app: nothing else");
    for (const line of signs) {
      assert.match(line, /--timestamp=none/);
      assert.doesNotMatch(line, /runtime|--entitlements/);
    }
    assert.match(signs[0], /org\.stagepilot\.cloudflared/);
    assert.match(signs[1], /org\.stagepilot\.desktop/);

    const entitlements = path.join(root, "desktop/src-tauri/entitlements.plist");
    for (const args of [
      ["--app", w.app, "--identity", IDENTITY, "--hardened"],
      ["--app", w.app, "--identity", IDENTITY, "--entitlements", entitlements],
      ["--app", w.app, "--adhoc", "--hardened", "--entitlements", entitlements],
      ["--app", w.app, "--hardened", "--entitlements", entitlements],
      ["--app", w.app, "--identity", IDENTITY, "--hardened", "--entitlements", "/nonexistent.plist"],
    ]) {
      assert.notEqual(w.run("sign_macos_bundle.sh", args).status, 0, args.join(" "));
    }
    const noRuntime = w.run("sign_macos_bundle.sh", ["--app", w.app, "--identity", IDENTITY, "--hardened", "--entitlements", entitlements], { FAKE_NO_RUNTIME: "1" });
    assert.notEqual(noRuntime.status, 0);
    assert.match(noRuntime.stderr, /Hardened Runtime flag/);
  } finally {
    w.cleanup();
  }
});

test("notarize: staples before it archives, rebuilds the DMG from the stapled app, and checks last", { skip }, () => {
  const w = world();
  try {
    const result = w.run("notarize_macos_release.sh", notarizeArgs(w), notarizeEnv);
    assert.equal(result.status, 0, result.output);
    const calls = w.calls();
    assertOrder(calls, [
      /^codesign --verify --deep --strict/,
      /^codesign -d --verbose=2/,
      /^ditto -c -k --keepParent .*StagePilot\.app .*StagePilot-app\.zip$/,
      /^xcrun notarytool submit .*StagePilot-app\.zip /,
      /^xcrun stapler staple .*StagePilot\.app$/,
      /^npx tauri signer sign .*StagePilot\.app\.tar\.gz$/,
      /^hdiutil attach /,
      /^hdiutil create /,
      /^codesign --force --sign Developer ID Application: .* --keychain \/tmp\/kc\.keychain-db --timestamp .*\.dmg$/,
      /^xcrun notarytool submit .*\.dmg /,
      /^xcrun stapler staple .*\.dmg$/,
      /^spctl -a -vv -t exec .*StagePilot\.app$/,
      /^spctl -a -vv -t open --context context:primary-signature .*\.dmg$/,
      /^xcrun stapler validate .*StagePilot\.app$/,
      /^xcrun stapler validate .*\.dmg$/,
    ]);
    for (const submit of calls.filter((l) => /^xcrun notarytool submit/.test(l))) {
      assert.match(submit, /--key \S+\/AuthKey\.p8 --key-id \S+ --issuer \S+ --wait --timeout 30m$/);
    }
    // The archive and the DMG were built from the stapled app: the ticket is inside both.
    assert.ok(w.meta().includes("archive-has-ticket"), "updater archive was built before stapling");
    assert.match(fs.readFileSync(w.dmg, "utf8"), /StagePilot\.app\/Contents\/CodeResources/);
    assert.match(fs.readFileSync(w.dmg, "utf8"), /TICKET-IN-DMG=yes/);
    assert.match(fs.readFileSync(w.dmg, "utf8"), /Uninstall StagePilot\.command/);
    assert.match(fs.readFileSync(w.dmg, "utf8"), /STAPLED-DMG-TICKET/);
    assert.equal(fs.readFileSync(`${w.archive}.sig`, "utf8").trim(), "minisign signature", "a fresh updater signature");
    // The p8 existed with mode 600 when notarytool ran, and nothing is left behind afterwards.
    const p8 = w.meta().filter((m) => m.startsWith("p8 "));
    assert.equal(p8.length, 2);
    for (const line of p8) assert.match(line, /^p8 exists mode=600 /);
    const p8Path = /path=(\S+)/.exec(p8[0])[1];
    assert.ok(!fs.existsSync(p8Path), "the decoded p8 is deleted");
    assert.deepEqual(w.leftovers(), [], "no temp files remain");
    assertNoSecrets(result.output, "notarize output");
  } finally {
    w.cleanup();
  }
});

test("sign_macos_bundle --app-id gives another app (the StagePilot Companion) its own identifier and changes nothing else", { skip }, () => {
  const w = world();
  try {
    const entitlements = path.join(root, "crates/stagepilot-companion/macos/entitlements.plist");
    const result = w.run("sign_macos_bundle.sh", ["--app", w.app, "--identity", IDENTITY, "--keychain", "/tmp/kc", "--hardened", "--entitlements", entitlements, "--app-id", "org.stagepilot.companion"]);
    assert.equal(result.status, 0, result.output);
    const signs = w.calls().filter((l) => /^codesign --force/.test(l));
    assert.match(signs[signs.length - 1], /--identifier org\.stagepilot\.companion --entitlements .*companion\/macos\/entitlements\.plist /);
    assert.ok(!signs.some((l) => /--identifier org\.stagepilot\.desktop/.test(l)));
    const bad = w.run("sign_macos_bundle.sh", ["--app", w.app, "--adhoc", "--app-id", "not an id; rm -rf"]);
    assert.notEqual(bad.status, 0);
    assert.match(bad.stderr, /not a bundle identifier/);
  } finally {
    w.cleanup();
  }
});

test("notarize --no-updater (the Companion): staples the app, lets the caller rebuild the DMG around it, then signs and notarizes the DMG; no updater archive", { skip }, () => {
  const w = world();
  try {
    const builder = path.join(w.dir, "dmg-builder.sh");
    fs.writeFileSync(builder, `#!/usr/bin/env bash\necho "BUILDER $1 $2" >> "$SHIM_LOG"\n`, { mode: 0o755 });
    const args = ["--app", w.app, "--dmg", w.dmg, "--identity", IDENTITY, "--keychain", "/tmp/kc.keychain-db", "--no-updater", "--dmg-builder", builder];
    const result = w.run("notarize_macos_release.sh", args, notarizeEnv);
    assert.equal(result.status, 0, result.output);
    assert.match(result.stdout, /Notarized and stapled the app and the DMG\.\n/);
    const calls = w.calls();
    assertOrder(calls, [
      /^codesign -d --verbose=2/,
      /^xcrun notarytool submit .*StagePilot-app\.zip /,
      /^xcrun stapler staple .*StagePilot\.app$/,
      /^BUILDER .*StagePilot\.app .*\.dmg$/,
      /^codesign --force --sign Developer ID Application: .* --timestamp .*\.dmg$/,
      /^xcrun notarytool submit .*\.dmg /,
      /^xcrun stapler staple .*\.dmg$/,
      /^spctl -a -vv -t exec .*StagePilot\.app$/,
    ]);
    assert.ok(!calls.some((l) => /^npx |tar -czf|hdiutil/.test(l)), calls.join("\n"));
    assertNoSecrets(result.output, "notarize --no-updater");
    // Flag mixes that would leave a half-done release are refused before Apple is called.
    for (const bad of [
      ["--app", w.app, "--dmg", w.dmg, "--identity", IDENTITY, "--no-updater"],
      ["--app", w.app, "--dmg", w.dmg, "--identity", IDENTITY, "--no-updater", "--dmg-builder", builder, "--archive", w.archive],
      ["--app", w.app, "--dmg", w.dmg, "--identity", IDENTITY, "--dmg-builder", builder, "--archive", w.archive],
    ]) {
      const before = w.calls().length;
      assert.notEqual(w.run("notarize_macos_release.sh", bad, notarizeEnv).status, 0, bad.join(" "));
      assert.equal(w.calls().length, before, "Apple is not called");
    }
    const dry = w.run("notarize_macos_release.sh", ["--dry-run", "--no-updater", "--dmg-builder", "x.sh"]);
    assert.equal(dry.status, 0, dry.output);
    assert.match(dry.stdout, /archive:  \(none: --no-updater; the DMG is rebuilt by x\.sh\)/);
  } finally {
    w.cleanup();
  }
});

test("notarize: notarytool output is redacted and a leak of the key id or issuer never reaches the log", { skip }, () => {
  const w = world();
  try {
    const result = w.run("notarize_macos_release.sh", notarizeArgs(w), { ...notarizeEnv, FAKE_LEAK: "1" });
    assert.equal(result.status, 0, result.output);
    assert.match(result.output, /Authenticating with key id \*\*\* and issuer \*\*\*/);
    assertNoSecrets(result.output, "notarize output");
  } finally {
    w.cleanup();
  }
});

test("notarize: a rejected app prints Apple's reasons and stops before stapling or archiving", { skip }, () => {
  const w = world();
  try {
    const result = w.run("notarize_macos_release.sh", notarizeArgs(w), { ...notarizeEnv, FAKE_NOTARY: "reject", FAKE_REJECT_ON: "app" });
    assert.notEqual(result.status, 0);
    assert.match(result.stderr, /Notarization of the app did not succeed \(status: Invalid/);
    assert.match(result.stderr, /Resources\/cloudflared: The signature of the binary is invalid\./);
    assert.match(result.stderr, /does not have the hardened runtime enabled/);
    const calls = w.calls();
    find(calls, /^xcrun notarytool log sub-app-0001 /);
    assert.ok(!calls.some((l) => /stapler|^npx|hdiutil|^spctl/.test(l)), calls.join("\n"));
    assert.equal(fs.readFileSync(w.archive, "utf8"), "old archive", "the updater archive is untouched");
    assert.equal(fs.readFileSync(w.dmg, "utf8"), "old dmg");
    assert.deepEqual(w.leftovers(), [], "the p8 and work folder are removed on failure too");
    assertNoSecrets(result.output, "rejection output");
  } finally {
    w.cleanup();
  }
});

test("notarize: a rejected DMG fails after the app is stapled and never staples or checks the DMG", { skip }, () => {
  const w = world();
  try {
    const result = w.run("notarize_macos_release.sh", notarizeArgs(w), { ...notarizeEnv, FAKE_NOTARY: "reject", FAKE_REJECT_ON: "dmg", FAKE_LOG_FAIL: "1" });
    assert.notEqual(result.status, 0);
    assert.match(result.stderr, /Notarization of the dmg did not succeed/);
    assert.match(result.stderr, /the log could not be fetched/);
    const calls = w.calls();
    find(calls, /^xcrun stapler staple .*StagePilot\.app$/);
    assert.ok(!calls.some((l) => /stapler staple .*\.dmg|^spctl|stapler validate/.test(l)), calls.join("\n"));
    assert.deepEqual(w.leftovers(), []);
  } finally {
    w.cleanup();
  }
});

test("notarize: a timeout names the wait, the submission id and stops", { skip }, () => {
  const w = world();
  try {
    const result = w.run("notarize_macos_release.sh", notarizeArgs(w), { ...notarizeEnv, FAKE_NOTARY: "timeout", STAGEPILOT_NOTARY_TIMEOUT: "30m" });
    assert.notEqual(result.status, 0);
    assert.match(result.stderr, /did not finish within 30m/);
    assert.match(result.stderr, /submission id sub-app-0001/);
    assert.ok(!w.calls().some((l) => /stapler staple/.test(l)));
    assert.deepEqual(w.leftovers(), []);
    assertNoSecrets(result.output, "timeout output");
  } finally {
    w.cleanup();
  }
});

test("notarize: a missing secret, a wrong identity or an app without the runtime stops before Apple is called", { skip }, () => {
  const w = world();
  try {
    for (const missing of Object.keys(notarizeEnv)) {
      const { [missing]: _omitted, ...partial } = notarizeEnv;
      const result = w.run("notarize_macos_release.sh", notarizeArgs(w), partial);
      assert.notEqual(result.status, 0, missing);
      assert.match(result.stderr, new RegExp(`not configured: ${missing}`));
      assertNoSecrets(result.output, `missing ${missing}`);
    }
    assert.equal(w.calls().length, 0, "no Apple tool was called");
    assert.deepEqual(w.leftovers(), [], "no p8 was ever written");

    const selfSigned = w.run("notarize_macos_release.sh", ["--app", w.app, "--dmg", w.dmg, "--archive", w.archive, "--identity", "StagePilot Beta Code Signing"], notarizeEnv);
    assert.notEqual(selfSigned.status, 0);
    assert.match(selfSigned.stderr, /Developer ID Application/);
    assert.equal(w.calls().length, 0);

    const noRuntime = w.run("notarize_macos_release.sh", notarizeArgs(w), { ...notarizeEnv, FAKE_NO_RUNTIME: "1" });
    assert.notEqual(noRuntime.status, 0);
    assert.match(noRuntime.stderr, /not signed with the Hardened Runtime/);
    assert.ok(!w.calls().some((l) => /notarytool/.test(l)));
    assert.deepEqual(w.leftovers(), []);
  } finally {
    w.cleanup();
  }
});

test("notarize --dry-run prints the plan and calls nothing", { skip }, () => {
  const w = world();
  try {
    const bare = w.run("notarize_macos_release.sh", ["--dry-run"]);
    assert.equal(bare.status, 0, bare.output);
    assert.match(bare.stdout, /plan \(dry run: nothing is executed\)/);
    assert.match(bare.stdout, /APPLE_NOTARY_KEY_ID: MISSING/);
    const steps = ["ditto -c -k --keepParent", "notarytool submit", "stapler staple", "tar -czf", "tauri signer sign", "inject_macos_uninstaller.sh", "spctl -a -vv -t exec", "context:primary-signature", "stapler validate"];
    let at = -1;
    for (const step of steps) {
      const next = bare.stdout.indexOf(step, at + 1);
      assert.ok(next > at, `plan lists "${step}" in order`);
      at = next;
    }
    assert.equal(w.calls().length, 0);
    const withSecrets = w.run("notarize_macos_release.sh", ["--dry-run", "--app", w.app, "--dmg", w.dmg], notarizeEnv);
    assert.equal(withSecrets.status, 0);
    assert.match(withSecrets.stdout, /APPLE_NOTARY_KEY_ID: set/);
    assertNoSecrets(withSecrets.output, "dry-run output");
    assert.equal(w.calls().length, 0);
    assert.deepEqual(w.leftovers(), []);
  } finally {
    w.cleanup();
  }
});

test("resign: all six secrets take the Developer ID path from import to stapling", { skip }, () => {
  const w = world();
  try {
    const result = w.run("resign_macos_release.sh", [w.bundle], { ...SECRETS, FAKE_IDENTITY: IDENTITY });
    assert.equal(result.status, 0, result.output);
    assert.match(result.stdout, /== macOS signing path: developer-id /);
    const calls = w.calls();
    assertOrder(calls, [
      /^security create-keychain/,
      /^security import /,
      /^security set-key-partition-list/,
      /^security find-identity/,
      /^codesign --force --sign Developer ID Application: .* --options runtime --timestamp --identifier org\.stagepilot\.cloudflared/,
      /^codesign --force --sign Developer ID Application: .* --options runtime --timestamp --identifier org\.stagepilot\.desktop --entitlements \S+entitlements\.plist /,
      /^codesign --verify --deep --strict/,
      /^xcrun notarytool submit .*StagePilot-app\.zip/,
      /^xcrun stapler staple .*StagePilot\.app$/,
      /^npx tauri signer sign/,
      /^xcrun notarytool submit .*\.dmg/,
      /^xcrun stapler staple .*\.dmg$/,
      /^xcrun stapler validate .*\.dmg$/,
      /^security delete-keychain/,
    ]);
    assert.ok(w.meta().includes("archive-has-ticket"));
    assert.deepEqual(w.leftovers(), [], "temporary keychain files and the p8 are gone");
    assertNoSecrets(result.output.replace(/^::add-mask::.*$/gm, ""), "resign output");
  } finally {
    w.cleanup();
  }
});

test("resign: a half-configured Developer ID set fails before any keychain or signing work", { skip }, () => {
  const w = world();
  try {
    const { APPLE_NOTARY_KEY_ID: _omitted, ...partial } = SECRETS;
    const result = w.run("resign_macos_release.sh", [w.bundle], { ...partial, ...SELF_SIGNED });
    assert.notEqual(result.status, 0);
    assert.match(result.stderr, /half-configured: missing APPLE_NOTARY_KEY_ID/);
    assert.equal(w.calls().length, 0, "no keychain, codesign or notary call");
    assertNoSecrets(result.output, "half-configured output");
  } finally {
    w.cleanup();
  }
});

test("resign: without the Developer ID secrets the old self-signed path runs unchanged", { skip }, () => {
  const w = world();
  try {
    const result = w.run("resign_macos_release.sh", [w.bundle], { ...SELF_SIGNED, FAKE_IDENTITY: "StagePilot Beta Code Signing" });
    assert.equal(result.status, 0, result.output);
    assert.match(result.stdout, /== macOS signing path: self-signed /);
    const calls = w.calls();
    assert.ok(!calls.some((l) => /notarytool|stapler|spctl|runtime|--entitlements/.test(l)), calls.join("\n"));
    const signs = calls.filter((l) => /^codesign --force/.test(l));
    assert.equal(signs.length, 2);
    for (const line of signs) assert.match(line, /--timestamp=none/);
    assertOrder(calls, [/^security import /, /^codesign --force .*cloudflared/, /^codesign --force .*org\.stagepilot\.desktop/, /^npx tauri signer sign/, /^hdiutil create /]);
    assert.deepEqual(w.leftovers(), []);
    assertNoSecrets(result.output.replace(/^::add-mask::.*$/gm, ""), "self-signed output");
  } finally {
    w.cleanup();
  }
});

test("resign: a certificate that is not this team's Developer ID identity is refused", { skip }, () => {
  const w = world();
  try {
    const result = w.run("resign_macos_release.sh", [w.bundle], { ...SECRETS, FAKE_IDENTITY: "Developer ID Application: Someone Else (ZZZZZZZZZZ)" });
    assert.notEqual(result.status, 0);
    assert.match(result.stderr, /No valid "Developer ID Application: \.\.\. \(GGJT6738MD\)" identity/);
    assert.ok(!w.calls().some((l) => /^codesign|notarytool/.test(l)));
    assert.deepEqual(w.leftovers(), []);
  } finally {
    w.cleanup();
  }
});

test("the release is wired to the Developer ID path: entitlements, usage text, workflow, verifier, docs", () => {
  const entitlements = read("desktop/src-tauri/entitlements.plist");
  const keys = [...entitlements.matchAll(/<key>([^<]+)<\/key>/g)].map((m) => m[1]).sort();
  assert.deepEqual(keys, ["com.apple.security.automation.apple-events", "com.apple.security.device.audio-input"], "exactly the two entitlements");
  assert.equal((entitlements.match(/<true\/>/g) ?? []).length, 2);
  assert.doesNotMatch(entitlements.replace(/<!--[\s\S]*?-->/g, ""), /allow-jit|allow-unsigned|disable-library-validation/);

  const info = read("desktop/src-tauri/Info.plist");
  assert.match(info, /<key>NSAppleEventsUsageDescription<\/key>\s*<string>StagePilot controls ProPresenter to add songs\.<\/string>/);

  const workflow = read(".github/workflows/release-macos.yml");
  for (const name of Object.keys(SECRETS)) assert.match(workflow, new RegExp(`${name}: \\$\\{\\{ secrets\\.${name} \\}\\}`), name);
  assert.match(workflow, /bash scripts\/macos_release_secrets\.sh/);
  assert.match(workflow, /STAGEPILOT_EXPECT_DEVELOPER_ID=1/);
  assert.match(workflow, /STAGEPILOT_EXPECT_STABLE_SIGNING=1/);
  assert.doesNotMatch(workflow, /notarytool/, "notarization lives in scripts/notarize_macos_release.sh");

  const verifier = read("scripts/verify_macos_release_bundle.sh");
  assert.match(verifier, /STAGEPILOT_EXPECT_DEVELOPER_ID/);
  assert.match(verifier, /xcrun stapler validate "\$APP"/);

  const resign = read("scripts/resign_macos_release.sh");
  assert.match(resign, /macos_release_secrets\.sh/);
  assert.match(resign, /--hardened/);
  assert.match(resign, /notarize_macos_release\.sh/);

  const pkg = JSON.parse(read("desktop/package.json")).scripts;
  assert.match(pkg["release:test"], /notarize_macos_release\.test\.mjs/);

  const install = read("desktop/src-tauri/src/macos_install.rs");
  assert.match(install, /if !should_clear_quarantine\(&bundle\)/);
  const docs = read("docs/releasing-stagepilot.md");
  for (const name of Object.keys(SECRETS)) assert.ok(docs.includes(name), `docs list ${name}`);
  assert.ok(docs.includes("scripts/notarize_macos_release.sh --dry-run"));
});

test("the entitlements file is well-formed XML: a double dash inside a comment makes macOS refuse it and Developer ID signing fails", () => {
  const plist = read("desktop/src-tauri/entitlements.plist");
  for (const [, body] of plist.matchAll(/<!--([\s\S]*?)-->/g)) assert.ok(!body.includes("--"), "no -- inside an XML comment");
  assert.ok(plist.includes("<key>com.apple.security.device.audio-input</key>"));
  assert.ok(plist.includes("<key>com.apple.security.automation.apple-events</key>"));
});
