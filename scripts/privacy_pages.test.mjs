// Checks the static privacy pages that GitHub Pages serves from docs/ (docs/index.html,
// docs/privacy/index.html, docs/privacy/support.html): each file is well formed, has the basics
// a screen reader needs, makes no request to another host (no script, no outside stylesheet,
// font, image, frame, form or @import), and every relative link and in-page anchor resolves.
// Run: node --test scripts/privacy_pages.test.mjs   (Node 18+, no dependencies)
import test from "node:test";
import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const docs = resolve(dirname(fileURLToPath(import.meta.url)), "..", "docs");
const PAGES = ["index.html", "privacy/index.html", "privacy/support.html"];
const VOID = new Set(["area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "source", "track", "wbr"]);
// Elements that can fetch something by themselves. None may point at another host; most are not allowed at all.
const FORBIDDEN_TAGS = ["script", "iframe", "frame", "object", "embed", "form", "base", "audio", "video", "link"];
const FETCH_ATTRS = ["src", "srcset", "poster", "data", "action", "formaction", "ping"];
const isRemote = (value) => /^\s*(?:[a-z][a-z0-9+.-]*:)?\/\//i.test(value) || /^\s*(?:https?|ftp|ws|wss):/i.test(value);

/** Minimal tokenizer: tags with attributes, text, comments, and a nesting check. */
function parse(html, name) {
  const withoutComments = html.replace(/<!--[\s\S]*?-->/g, "");
  const tags = [];
  const stack = [];
  const re = /<\/?([a-zA-Z][a-zA-Z0-9-]*)((?:\s+[^\s"'>\/=]+(?:\s*=\s*(?:"[^"]*"|'[^']*'|[^\s"'>]+))?)*)\s*\/?>/g;
  let rest = withoutComments.replace(/<!doctype[^>]*>/i, "");
  // Raw text elements: their content is not markup.
  rest = rest.replace(/<style[^>]*>[\s\S]*?<\/style>/gi, "<style></style>");
  let m;
  while ((m = re.exec(rest))) {
    const closing = m[0].startsWith("</");
    const tag = m[1].toLowerCase();
    const attrs = {};
    for (const a of m[2].matchAll(/([^\s"'>\/=]+)(?:\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'>]+)))?/g)) {
      attrs[a[1].toLowerCase()] = a[2] ?? a[3] ?? a[4] ?? "";
    }
    tags.push({ tag, closing, attrs });
    if (VOID.has(tag)) continue;
    if (closing) {
      const open = stack.pop();
      assert.equal(open, tag, `${name}: </${tag}> closes <${open}>`);
    } else if (!m[0].endsWith("/>")) {
      stack.push(tag);
    }
  }
  assert.deepEqual(stack, [], `${name}: unclosed elements ${stack.join(", ")}`);
  // A stray "<" that is not a tag, comment or entity would be mis-parsed.
  const textOnly = rest.replace(re, "");
  assert.ok(!/<[a-zA-Z\/!]/.test(textOnly), `${name}: a "<" that is not a valid tag`);
  return tags;
}

/** Throws when the page could make the browser fetch anything from another host, or run code. */
function noRemoteRequests(html, page) {
  const tags = parse(html, page);
  for (const t of tags.filter((x) => !x.closing)) {
    assert.ok(!FORBIDDEN_TAGS.includes(t.tag), `${page}: <${t.tag}> is not allowed (no scripts, outside stylesheets, frames, forms)`);
    for (const attr of FETCH_ATTRS) {
      if (t.attrs[attr] === undefined) continue;
      for (const part of t.attrs[attr].split(",")) {
        const url = part.trim().split(/\s+/)[0];
        assert.ok(!isRemote(url), `${page}: <${t.tag} ${attr}="${url}"> would load from another host`);
      }
    }
    for (const name of Object.keys(t.attrs)) {
      assert.ok(!/^on[a-z]+$/.test(name), `${page}: inline event handler ${name}`);
    }
    if (t.tag === "meta" && (t.attrs["http-equiv"] ?? "").toLowerCase() === "refresh") assert.fail(`${page}: meta refresh`);
  }
  for (const css of html.matchAll(/<style[^>]*>([\s\S]*?)<\/style>/gi)) {
    assert.ok(!/@import/i.test(css[1]), `${page}: @import in <style>`);
    for (const u of css[1].matchAll(/url\(\s*['"]?([^'")]+)/gi)) {
      assert.ok(!isRemote(u[1]), `${page}: css url(${u[1]}) loads from another host`);
    }
  }
  assert.ok(!/\sstyle\s*=\s*["'][^"']*url\(/i.test(html), `${page}: url() in an inline style attribute`);
}

for (const page of PAGES) {
  test(`${page}: well formed, accessible basics`, () => {
    const html = readFileSync(join(docs, page), "utf8");
    assert.match(html, /^<!DOCTYPE html>/i, "doctype");
    const tags = parse(html, page);
    const open = (t) => tags.filter((x) => x.tag === t && !x.closing);
    assert.equal(open("html").length, 1);
    assert.ok(open("html")[0].attrs.lang, "<html lang>");
    assert.equal(open("title").length, 1, "one <title>");
    assert.ok(open("meta").some((x) => (x.attrs.name ?? "") === "viewport"), "viewport meta");
    assert.equal(open("main").length, 1, "one <main>");
    assert.equal(open("h1").length, 1, "one <h1>");
    for (const img of open("img")) assert.ok(img.attrs.alt, "every <img> has alt text");
    const ids = open("h2").concat(open("h3")).map((x) => x.attrs.id).filter(Boolean);
    assert.equal(new Set(ids).size, ids.length, "heading ids are unique");
  });

  test(`${page}: no request to another host`, () => {
    noRemoteRequests(readFileSync(join(docs, page), "utf8"), page);
  });

  test(`${page}: relative links and anchors resolve`, () => {
    const html = readFileSync(join(docs, page), "utf8");
    const tags = parse(html, page).filter((x) => !x.closing);
    const ids = new Set(tags.map((x) => x.attrs.id).filter(Boolean));
    const base = dirname(join(docs, page));
    const targets = tags.flatMap((t) => [t.attrs.href, t.attrs.src, ...(t.attrs.srcset ?? "").split(",").map((s) => s.trim().split(/\s+/)[0])]).filter(Boolean);
    for (const target of targets) {
      if (isRemote(target) || /^(mailto|tel):/i.test(target)) continue;
      if (target.startsWith("#")) {
        assert.ok(ids.has(target.slice(1)), `${page}: anchor ${target} has no id`);
        continue;
      }
      const path = resolve(base, target.split("#")[0].split("?")[0]);
      const file = target.endsWith("/") || path === docs ? join(path, "index.html") : path;
      assert.ok(existsSync(file), `${page}: link ${target} -> ${file} does not exist`);
    }
  });
}

test("the privacy policy covers the required sections and has the contact and no placeholders", () => {
  const html = readFileSync(join(docs, "privacy/index.html"), "utf8");
  for (const id of ["who", "local", "leaves", "third", "keep", "choices", "children", "changes", "contact"]) {
    assert.ok(html.includes(`id="${id}"`), `section #${id}`);
  }
  assert.ok(html.includes("JPL Church"), "the responsible organization is named");
  assert.ok(html.includes("https://github.com/tage-ilot/stagepilot/issues"), "the issues link");
  // Placeholders for the owner. They may be filled in later; report what is still open.
  assert.ok(html.includes("mailto:jplmediaarts@gmail.com"), "the contact email");
  assert.ok(!/TODO/.test(html), "no TODO marker is left in the policy");
});

test("the policy says what the app really does: the check-in runs whenever the app runs", () => {
  const html = readFileSync(join(docs, "privacy/index.html"), "utf8");
  const text = html.replace(/<[^>]+>/g, " ").replace(/&[a-z]+;/g, " ").replace(/\s+/g, " ");
  assert.match(text, /Whenever the app is running[^.]*about every 6 hours/i);
  assert.match(text, /even if Remote Access is off|Whether or not Remote Access is on/i);
  assert.match(text, /internet \(IP\) address/);
  assert.match(text, /not use(d)? (it )?to track|never used to track/i);
  // Planning Center's sign-in is not described as a data item of ours.
  assert.doesNotMatch(text, /sign-in (step )?passes through our server|codes and tokens/i);
  assert.doesNotMatch(text, /only while (you have )?Remote Access (is )?(switched )?on[^.]*check-in/i);
  // The answers file and the manifest tell the same story.
  const answers = readFileSync(join(docs, "mac-app-store-privacy.md"), "utf8");
  assert.match(answers, /Do not choose "Data Not Collected"/);
  assert.doesNotMatch(answers, /Planning Center[^\n|]*\| \*\*Yes/);
});

test("the checker itself rejects what it must", () => {
  const page = (inner, head = "") => `<!DOCTYPE html><html lang="en"><head><title>t</title>${head}</head><body><main>${inner}</main></body></html>`;
  noRemoteRequests(page('<p>ok <a href="https://example.com/">link</a></p><img src="img/a.png" alt="a">'), "good");
  const bad = {
    script: page('<script src="https://example.com/a.js"></script>'),
    inlineScript: page("<script>alert(1)</script>"),
    stylesheet: page("", '<link rel="stylesheet" href="https://fonts.example.com/a.css">'),
    image: page('<img src="https://example.com/a.png" alt="a">'),
    protocolRelative: page('<img src="//example.com/a.png" alt="a">'),
    srcset: page('<img srcset="a.png 1x, https://example.com/b.png 2x" alt="a">'),
    importRule: page("", "<style>@import url(https://example.com/a.css);</style>"),
    cssUrl: page("", "<style>body { background: url(https://example.com/a.png); }</style>"),
    frame: page('<iframe src="x.html"></iframe>'),
    handler: page('<p onclick="x()">t</p>'),
  };
  for (const [name, html] of Object.entries(bad)) assert.throws(() => noRemoteRequests(html, name), undefined, name);
  assert.throws(() => parse("<html><body><p>open</body></html>", "x"), /closes|unclosed/);
});
