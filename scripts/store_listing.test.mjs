// Checks the Mac App Store listing in docs/store/listing.md against Apple's limits, and the files that go with it:
// the five screenshots (PNG, exactly 2560x1600, no alpha channel, no other size) and the app icon (the .icns must
// carry a 1024x1024 PNG, the 512 pt @2x entry). Each text field is the first ```text block under its "### Heading".
// Run: node --test scripts/store_listing.test.mjs   (Node 18+, no dependencies)
import test from "node:test";
import assert from "node:assert/strict";
import { existsSync, readFileSync, readdirSync } from "node:fs";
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
    [/Sunday Worship - Demo/, "names the demo plan"],
    [/SIGN-IN: none/, "no sign-in"],
    [/Start next/, "which button to press"],
    [/optional/i, "integrations are optional"],
    [/Companion/, "the Companion"],
    [/not needed for review/i, "the Companion is not needed for review"],
    [/local network/i, "the local network prompt"],
  ]) assert.match(notes, pattern, `review notes: ${why}`);
});

test("every screenshot is a PNG of exactly 2560x1600 without an alpha channel and has alt text", () => {
  const dir = join(storeDir, "screens");
  const files = readdirSync(dir).filter((f) => f.endsWith(".png")).sort();
  assert.deepEqual(files, ["01-dashboard.png", "02-presenter-link.png", "03-auto-presenter.png", "04-playback.png", "05-remote.png"]);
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
