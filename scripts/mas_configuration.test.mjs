// The Mac App Store flavor's files (docs/mac-app-store.md): the entitlements, the privacy manifest, the Tauri overlay and the build
// script say what the docs say, and the direct-download edition's files were not given the App Store's rules.
// Run with: node --test scripts/mas_configuration.test.mjs
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const tauri = path.join(root, "desktop/src-tauri");
const read = (...parts) => fs.readFileSync(path.join(root, ...parts), "utf8");
const json = (...parts) => JSON.parse(read(...parts));
const stripComments = (text) => text.replace(/<!--[\s\S]*?-->/g, "");
const keys = (text) => [...stripComments(text).matchAll(/<key>([^<]+)<\/key>/g)].map((m) => m[1]);

test("the app is sandboxed with exactly the entitlements it needs, and no Apple Events", () => {
  const text = read("desktop/src-tauri/mas/entitlements.plist");
  assert.deepEqual(keys(text).sort(), [
    "com.apple.security.app-sandbox",
    "com.apple.security.device.audio-input",
    "com.apple.security.files.bookmarks.app-scope",
    "com.apple.security.files.user-selected.read-write",
    "com.apple.security.network.client",
    "com.apple.security.network.server",
    "keychain-access-groups",
  ]);
  assert.equal((stripComments(text).match(/<true\/>/g) ?? []).length, 6);
  assert.match(text, /<string>\$\(AppIdentifierPrefix\)org\.stagepilot\.desktop<\/string>/);
  assert.doesNotMatch(stripComments(text), /apple-events|inherit|temporary-exception|allow-jit|disable-library-validation/);
});

test("the bundled cloudflared is signed as a child of the sandbox: sandbox + inherit, nothing else", () => {
  const text = read("desktop/src-tauri/mas/entitlements.child.plist");
  assert.deepEqual(keys(text).sort(), ["com.apple.security.app-sandbox", "com.apple.security.inherit"]);
  assert.equal((stripComments(text).match(/<true\/>/g) ?? []).length, 2);
});

test("the privacy manifest: no tracking, and the required-reason APIs that are used", () => {
  const text = stripComments(read("desktop/src-tauri/mas/PrivacyInfo.xcprivacy"));
  assert.match(text, /<key>NSPrivacyTracking<\/key>\s*<false\/>/);
  assert.match(text, /<key>NSPrivacyTrackingDomains<\/key>\s*<array\/>/);
  const categories = [...text.matchAll(/<string>(NSPrivacyAccessedAPICategory\w+)<\/string>/g)].map((m) => m[1]).sort();
  assert.deepEqual(categories, ["NSPrivacyAccessedAPICategoryFileTimestamp", "NSPrivacyAccessedAPICategorySystemBootTime"]);
  for (const reason of ["3B52.1", "C617.1", "35F9.1"]) assert.ok(text.includes(`<string>${reason}</string>`), reason);
  assert.doesNotMatch(text, /NSPrivacyCollectedDataTypeTracking<\/key>\s*<true\/>/);
  // The declared data is the data of docs/mac-app-store-privacy.md: the check-in, then the opt-in items. All linked, none tracking.
  const collected = [...text.matchAll(/<string>NSPrivacyCollectedDataType((?!Purpose)\w+)<\/string>/g)].map((m) => m[1]).sort();
  assert.deepEqual(collected, ["CoarseLocation", "DeviceID", "OtherDataTypes", "OtherDiagnosticData", "OtherUserContent", "ProductInteraction"]);
  assert.equal((text.match(/NSPrivacyCollectedDataTypeLinked<\/key>\s*<true\/>/g) ?? []).length, collected.length);
  assert.doesNotMatch(text, /NSPrivacyCollectedDataTypeLinked<\/key>\s*<false\/>/);
  for (const purpose of ["Analytics", "AppFunctionality"]) assert.ok(text.includes(`<string>NSPrivacyCollectedDataTypePurpose${purpose}</string>`), purpose);
});

test("Info.plist: the App Store keys are in the overlay, the Apple Events text stays in the direct edition's file only", () => {
  const overlay = read("desktop/src-tauri/mas/Info.plist");
  assert.match(overlay, /<key>LSApplicationCategoryType<\/key>\s*<string>public\.app-category\.productivity<\/string>/);
  assert.match(overlay, /<key>ITSAppUsesNonExemptEncryption<\/key>\s*<true\/>/);
  assert.doesNotMatch(stripComments(overlay), /NSAppleEventsUsageDescription/);
  const base = read("desktop/src-tauri/Info.plist");
  assert.match(base, /NSAppleEventsUsageDescription/, "the direct edition keeps its Apple Events text");
  assert.match(base, /NSMicrophoneUsageDescription/);
  assert.match(base, /NSLocalNetworkUsageDescription/);
});

test("the Tauri overlay: no updater, the app bundle only, the privacy manifest inside, the minimum macOS from the macOS config", () => {
  const mas = json("desktop/src-tauri/tauri.mas.conf.json");
  assert.equal(mas.plugins.updater, null, "merging the overlay removes the updater's configuration");
  assert.equal(mas.bundle.createUpdaterArtifacts, false);
  assert.deepEqual(mas.bundle.targets, ["app"]);
  assert.equal(mas.bundle.category, "Productivity");
  assert.equal(mas.bundle.resources["mas/PrivacyInfo.xcprivacy"], "PrivacyInfo.xcprivacy");
  assert.equal(mas.bundle.resources["resources/cloudflared"], "cloudflared");
  assert.equal(mas.bundle.macOS.infoPlist, "mas/Info.plist");
  assert.equal(mas.bundle.macOS.minimumSystemVersion, undefined, "the minimum comes from tauri.macos.conf.json");
  assert.equal(json("desktop/src-tauri/tauri.macos.conf.json").bundle.macOS.minimumSystemVersion, "12.0");
  assert.equal(mas.bundle.externalBin, undefined);
  // The direct edition's own configuration still has its updater.
  assert.ok(json("desktop/src-tauri/tauri.conf.json").plugins.updater.pubkey);
  assert.equal(json("desktop/src-tauri/tauri.conf.json").bundle.createUpdaterArtifacts, true);
});

test("the cargo features: the updater is on by default and is not part of the App Store flavor", () => {
  const cargo = read("desktop/src-tauri/Cargo.toml");
  assert.match(cargo, /^default = \["updater"\]$/m);
  assert.match(cargo, /^updater = \["dep:tauri-plugin-updater"\]$/m);
  const mas = cargo.match(/^mas = \[([^\]]*)\]$/m);
  assert.ok(mas, "a mas feature");
  assert.doesNotMatch(mas[1], /updater/);
  assert.match(cargo, /tauri-plugin-updater = \{ version = "=2\.10\.1", optional = true \}/);
});

test("the App Store capability file is the default one without the updater", () => {
  const base = json("desktop/src-tauri/capabilities/default.json");
  const mas = json("desktop/src-tauri/capabilities-mas/default.json");
  assert.deepEqual(mas.permissions, base.permissions.filter((p) => p !== "updater:default"));
  assert.ok(base.permissions.includes("updater:default"));
});

test("build_mas.sh: universal, no updater, cloudflared signed with the child entitlements before the app, nothing fetched but cloudflared", () => {
  const file = path.join(root, "scripts/build_mas.sh");
  assert.equal(spawnSync("bash", ["-n", file]).status, 0, "valid bash");
  if (process.platform !== "win32") assert.ok(fs.statSync(file).mode & 0o111, "executable");
  const script = read("scripts/build_mas.sh");
  assert.match(script, /--target universal-apple-darwin/);
  assert.match(script, /--features mas -- --no-default-features/);
  assert.match(script, /VITE_STAGEPILOT_EDITION=mas/);
  assert.match(script, /stage_cloudflared\.py" --universal/);
  assert.match(script, /--entitlements "\$MAS\/entitlements\.child\.plist" "\$CHILD"/);
  assert.match(script, /CODE_SIGN_IDENTITY/);
  assert.match(script, /Delete :NSAppleEventsUsageDescription/);
  assert.ok(script.indexOf("entitlements.child.plist") < script.indexOf("Xcode signs the main app"), "the child is signed first");
  assert.doesNotMatch(script.replace(/^#.*$/gm, ""), /\b(curl|wget|npm (ci|install)|cargo (install|update)|pip install)\b/);
  if (process.platform !== "win32") {
    const checked = spawnSync("bash", [file, "--check"], { encoding: "utf8" });
    assert.equal(checked.status, 0, checked.stderr);
  }
});

test("the pieces are documented and wired into CI and the release tests", () => {
  const docs = read("docs/mac-app-store.md");
  for (const needle of ["ITSAppUsesNonExemptEncryption", "PrivacyInfo.xcprivacy", "Choose the ProPresenter folder", "Import settings from the direct-download StagePilot", "scripts/build_mas.sh", "Not proven without a sandboxed run"]) {
    assert.ok(docs.includes(needle), needle);
  }
  const ci = read(".github/workflows/ci.yml");
  assert.match(ci, /--no-default-features --features mas/);
  assert.match(ci, /build_mas\.sh --check/);
  assert.match(json("desktop/package.json").scripts["release:test"], /mas_configuration\.test\.mjs/);
});
