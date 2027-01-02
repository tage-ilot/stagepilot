// Checks the Mac App Store listing in docs/store/listing.md against Apple's limits, and the files that go with it:
// the six screenshots (PNG, exactly 2560x1600, no alpha channel, no other size; Apple allows up to 10) and the app icon (the
// .icns must carry a 1024x1024 PNG, the 512 pt @2x entry). It also checks the version the listing names against
// desktop/package.json (so a stable release cannot ship a stale listing), and that no AI product is named in the store text.
// Each text field is the first ```text block under its "### Heading".
// Run: node --test scripts/store_listing.test.mjs   (Node 18+, no dependencies)
import test from "node:test";
import assert from "node:assert/strict";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const storeDir = join(root, "docs", "store");
const listing = readFileSync(join(storeDir, "listing.md"), "utf8");

/** Apple counts characters, not bytes: an astral character (an emoji) counts once. */
const length = (text) => [...text].length;

/** The first fenced block under the heading `### name`. */
function field(name) {
  const lines = listing.split("\n");
  const start = lines.findIndex((line) => line.trim() === `### ${name}`);
  assert.notEqual(start, -1, `listing.md has no "### ${name}" heading`);
  let open = -1;
  for (let i = start + 1; i < lines.length; i += 1) {
    if (lines[i].startsWith("### ") || lines[i].startsWith("## ")) break;
    if (lines[i].startsWith("```")) {
      if (open === -1) open = i;
      else return lines.slice(open + 1, i).join("\n");
    }
  }
  assert.fail(`"### ${name}" has no fenced block`);
}

/** The text of a `### name` section up to the next heading (for the tables and the notes). */
function section(name) {
  const lines = listing.split("\n");
  const start = lines.findIndex((line) => line.trim() === `### ${name}`);
  assert.notEqual(start, -1, `listing.md has no "### ${name}" heading`);
  let end = start + 1;
  while (end < lines.length && !lines[end].startsWith("### ") && !lines[end].startsWith("## ")) end += 1;
  return lines.slice(start + 1, end).join("\n");
}

/** Other companies' names. They may appear in the description (compatibility statements) and nowhere that is searched or shown first. */
const THIRD_PARTY = ["propresenter", "planning center", "multitracks", "playback", "lightkey", "renewed vision", "cloudflare"];

/** AI products. The store text describes the feature in plain words and names none of them (Hunter's default; see UNSURE 4). */
const AI_NAMES = ["claude", "chatgpt", "openai", "anthropic", "codex", "gemini", "copilot"];

/** The version the listing names: "New in X.Y.Z:" in the What's New text. */
const listedVersion = (whatsNew) => /New in (\d+\.\d+\.\d+):/.exec(whatsNew)?.[1];

/** `version` of desktop/package.json under `dir` (the repository root, or a folder the test made). */
const packageVersion = (dir) => JSON.parse(readFileSync(join(dir, "desktop", "package.json"), "utf8")).version;

/**
 * The listing must name the version that is uploaded. While desktop/package.json is a pre-release ("2.47.2-rc.1": a
 * hyphen suffix) nothing is compared, because the store build is the next stable. Once it is a stable x.y.z, the listing
 * must name exactly that, so the release cannot go out with the text of the previous one. Throws when it does not.
 */
function assertListedVersion(listed, dir) {
  const pkg = packageVersion(dir);
  assert.match(pkg, /^\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?$/, `desktop/package.json version "${pkg}" is not x.y.z or x.y.z-suffix`);
  assert.match(listed ?? "", /^\d+\.\d+\.\d+$/, 'the What\'s New text has no "New in X.Y.Z:" line');
  if (pkg.includes("-")) return "skipped";
  assert.equal(listed, pkg, `listing.md names ${listed} but desktop/package.json is the stable ${pkg}: update docs/store/listing.md (What's New) and the screenshots' Backend card`);
  return "equal";
}

/** A throwaway repository root with only desktop/package.json in it. */
function fakeRoot(version) {
  const dir = mkdtempSync(join(tmpdir(), "listing-version-"));
  mkdirSync(join(dir, "desktop"));
  writeFileSync(join(dir, "desktop", "package.json"), JSON.stringify({ name: "fake", version }));
  return dir;
}

test("the version named in the listing is the one in desktop/package.json once that is a stable release", () => {
  const listed = listedVersion(field("What's New in This Version"));
  assert.equal(listed, "2.48.0", "What's New is for the next stable, 2.48.0");
  // The real package.json: skipped while it is a pre-release, equal once it is stable.
  assert.ok(["skipped", "equal"].includes(assertListedVersion(listed, root)));
  // The check itself, against fake package.json files: it passes when it should and fails when it should.
  const cases = [
    ["2.48.0", "2.48.0", "equal"],
    ["2.48.0", "2.47.2-rc.1", "skipped"],
    ["2.48.0", "2.48.0-rc.3", "skipped"],
    ["2.48.0", "2.49.0", "fail"],
    ["2.48.0", "2.48.1", "fail"],
    [undefined, "2.48.0", "fail"],
  ];
  for (const [named, pkg, want] of cases) {
    const dir = fakeRoot(pkg);
    try {
      if (want === "fail") assert.throws(() => assertListedVersion(named, dir), undefined, `${named} against package.json ${pkg} must fail`);
      else assert.equal(assertListedVersion(named, dir), want, `${named} against package.json ${pkg}`);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  }
  // Every other version written in the store text is the same one (no 2.46.0 left behind).
  const texts = ["Promotional text", "Description", "What's New in This Version", "Review notes"].map(field).join("\n");
  for (const found of texts.matchAll(/\b(\d+\.\d+\.\d+)\b/g)) {
    if (found[1] === "127.0.0.1" || /^127\./.test(found[1])) continue;
    assert.equal(found[1], listed, `"${found[1]}" in the store text is not the listed version ${listed}`);
  }
});

test("no AI product is named in the store text (the feature is described in plain words)", () => {
  const all = ["Name", "Subtitle", "Promotional text", "Description", "Keywords", "What's New in This Version", "Review notes"].map(field).join("\n").toLowerCase();
  for (const name of AI_NAMES) assert.ok(!all.includes(name), `"${name}" must not be named in the store text`);
  for (const [text, label] of [[field("Description"), "description"], [field("Review notes"), "review notes"], [field("What's New in This Version"), "What's New"]]) {
    assert.match(text, /Allow MCP actions/, `${label} names the Allow MCP actions switch`);
    assert.match(text, /Revoke MCP Access/, `${label} names Revoke MCP Access`);
    assert.match(text, /Copy prompt/, `${label} says the owner starts it with Copy prompt`);
  }
  assert.match(field("Review notes"), /OFF by default/, "the review notes say Allow MCP actions is off by default");
  assert.match(field("Review notes"), /never by an assistant|never by an assistant\./, "the review notes say only the person can turn it on");
});

test("what the App Store edition cannot do is said, and Auto-Presenter is described as it is", () => {
  const description = field("Description");
  assert.match(description, /No start at login/);
  assert.match(description, /not updated for you|setup command again/i, "helpers are not updated automatically");
  assert.match(description, /Auto-Presenter\. [^\n]*off until you turn it on/);
  assert.match(description, /lyric cues/);
  assert.match(description, /Remote Access is off until you turn it on/);
  assert.ok(!/\bbars?\b/i.test(description + field("Review notes")), "Auto-Presenter follows cues, never bars");
});

test("name, subtitle and promotional text fit their limits", () => {
  const name = field("Name");
  const subtitle = field("Subtitle");
  const promo = field("Promotional text");
  assert.equal(name, "StagePilot Live");
  assert.ok(length(name) <= 30, `name is ${length(name)} characters (limit 30)`);
  assert.ok(length(subtitle) > 0 && length(subtitle) <= 30, `subtitle is ${length(subtitle)} characters (limit 30)`);
  assert.ok(length(promo) > 0 && length(promo) <= 170, `promotional text is ${length(promo)} characters (limit 170)`);
  assert.ok(!/\n/.test(name + subtitle), "name and subtitle are one line");
});

test("description and What's New fit 4000 characters and are plain text", () => {
  for (const [label, text] of [["description", field("Description")], ["What's New", field("What's New in This Version")]]) {
    assert.ok(length(text) > 100 && length(text) <= 4000, `${label} is ${length(text)} characters (limit 4000)`);
    assert.ok(!/[*_`#]{2,}|<[a-z/][^>]*>|\]\(http/i.test(text), `${label} is plain text: no markdown or HTML`);
  }
  const description = field("Description");
  assert.match(description, /ProPresenter/, "the description says what the app works with");
  assert.match(description, /StagePilot Companion/, "the description names the optional Companion");
  assert.match(description, /folder/i, "the description says the ProPresenter folder is chosen once");
  assert.match(description, /same network/i, "the description says Playback is on the same network");
});

test("keywords: at most 100 characters, comma separated, no space after a comma, no repeats, no other company's name", () => {
  const keywords = field("Keywords");
  assert.ok(length(keywords) <= 100, `keywords are ${length(keywords)} characters (limit 100)`);
  assert.ok(!/\n/.test(keywords), "keywords are one line");
  assert.ok(!/, | ,/.test(keywords), "no space around a comma (each costs one of the 100 characters)");
  const words = keywords.split(",");
  assert.ok(words.every((w) => w.length > 0), "no empty keyword");
  assert.equal(new Set(words.map((w) => w.toLowerCase())).size, words.length, "no keyword twice");
  const lower = keywords.toLowerCase();
  for (const brand of THIRD_PARTY) assert.ok(!lower.includes(brand), `keywords must not contain "${brand}"`);
  const name = field("Name").toLowerCase();
  for (const word of words) assert.ok(!name.split(/\s+/).includes(word.toLowerCase()), `keyword "${word}" is already in the name`);
});

test("other companies' names appear only in the description", () => {
  const elsewhere = [field("Name"), field("Subtitle"), field("Promotional text"), field("Keywords"), field("What's New in This Version")].join("\n").toLowerCase();
  for (const brand of THIRD_PARTY.filter((b) => b !== "cloudflare")) {
    assert.ok(!elsewhere.includes(brand), `"${brand}" must only be in the description, as a compatibility statement`);
  }
  const description = field("Description");
  assert.match(description, /trademarks of their owners/i);
  assert.match(description, /not made, endorsed or sponsored/i);
});

test("the fixed fields are exactly what was decided", () => {
  assert.match(listing, /^```text\n2026 JPL Church\n```$/m, "copyright is 2026 JPL Church");
  const urls = section("URLs");
  assert.ok(urls.includes("`https://tage-ilot.github.io/stagepilot/privacy/support.html`"), "support URL");
  assert.ok(urls.includes("`https://tage-ilot.github.io/stagepilot/`"), "marketing URL");
  assert.ok(urls.includes("`https://tage-ilot.github.io/stagepilot/privacy/`"), "privacy policy URL");
  assert.match(listing, /Primary \*\*Productivity\*\*\. Secondary: \*\*none\*\*/);
  assert.match(listing, /\*\*Free\.\*\*/);
  assert.match(listing, /REVIEW-CONTACT-TODO/);
  assert.match(listing, /jplmediaarts@gmail\.com/);
  // The same URLs as the privacy answers (the one place the privacy page and the support page are named).
  const privacy = readFileSync(join(root, "docs", "mac-app-store-privacy.md"), "utf8");
  for (const url of ["https://tage-ilot.github.io/stagepilot/privacy/support.html", "https://tage-ilot.github.io/stagepilot/privacy/", "https://tage-ilot.github.io/stagepilot/"]) {
    assert.ok(privacy.includes(url), `${url} is also in mac-app-store-privacy.md`);
  }
  for (const page of ["index.html", "privacy/index.html", "privacy/support.html"]) {
    assert.ok(existsSync(join(root, "docs", page)), `docs/${page} (served by GitHub Pages) exists`);
  }
});

test("App Review notes: 4000 characters, say what a reviewer without a church rig needs", () => {
  const notes = field("Review notes");
  assert.ok(length(notes) <= 4000, `review notes are ${length(notes)} characters (limit 4000)`);
  for (const [pattern, why] of [
    [/demo mode/i, "starts in demo mode"],
    [/Sunday Worship \u2014 Demo/, "names the demo plan as the app spells it (an em dash)"],
    [/SIGN-IN: none/, "no sign-in"],
    [/Allow MCP actions/, "the AI access switch"],
    [/Revoke MCP Access/, "the way to cut every assistant off"],
    [/Start next/, "which button to press"],
    [/optional/i, "integrations are optional"],
    [/Companion/, "the Companion"],
    [/not needed for review/i, "the Companion is not needed for review"],
    [/local network/i, "the local network prompt"],
  ]) assert.match(notes, pattern, `review notes: ${why}`);
});

test("every screenshot (at most 10) is a PNG of exactly 2560x1600 without an alpha channel and has alt text", () => {
  const dir = join(storeDir, "screens");
  const files = readdirSync(dir).filter((f) => f.endsWith(".png")).sort();
  assert.deepEqual(files, ["01-dashboard.png", "02-presenter-link.png", "03-auto-presenter.png", "04-playback.png", "05-remote.png", "06-agent-access.png"]);
  assert.ok(files.length <= 10, "Apple allows at most 10 screenshots");
  for (const file of files) {
    const data = readFileSync(join(dir, file));
    assert.equal(data.subarray(0, 8).toString("hex"), "89504e470d0a1a0a", `${file} is a PNG`);
    assert.equal(data.subarray(12, 16).toString("latin1"), "IHDR");
    const [width, height] = [data.readUInt32BE(16), data.readUInt32BE(20)];
    assert.deepEqual([width, height], [2560, 1600], `${file} is ${width}x${height}`);
    assert.equal(data[24], 8, `${file} is 8 bits per channel`);
    assert.equal(data[25], 2, `${file} is RGB (colour type 2): no alpha`);
    const alt = new RegExp(`^- \`screens/${file.replace(".", "\\.")}\`: (.{20,})$`, "m").exec(listing);
    assert.ok(alt, `listing.md has an alt text line for ${file}`);
  }
});

test("the app icon has a 1024x1024 PNG entry (ic10, 512 pt @2x) in icon.icns", () => {
  const icns = readFileSync(join(root, "desktop", "src-tauri", "icons", "icon.icns"));
  assert.equal(icns.subarray(0, 4).toString("latin1"), "icns");
  assert.equal(icns.readUInt32BE(4), icns.length, "the icns length field matches the file");
  const entries = new Map();
  for (let offset = 8; offset < icns.length;) {
    const type = icns.subarray(offset, offset + 4).toString("latin1");
    const size = icns.readUInt32BE(offset + 4);
    entries.set(type, icns.subarray(offset + 8, offset + size));
    offset += size;
  }
  const wanted = { ic07: 128, ic08: 256, ic09: 512, ic10: 1024, ic11: 32, ic12: 64, ic13: 256, ic14: 512 };
  for (const [type, pixels] of Object.entries(wanted)) {
    const png = entries.get(type);
    assert.ok(png, `icon.icns has ${type}`);
    assert.equal(png.subarray(1, 4).toString("latin1"), "PNG", `${type} is a PNG`);
    assert.deepEqual([png.readUInt32BE(16), png.readUInt32BE(20)], [pixels, pixels], `${type} is ${pixels}x${pixels}`);
  }
  assert.ok(entries.has("is32") && entries.has("il32"), "the legacy 16 and 32 pixel entries are present");
});
