import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";

test("direct Mac packaging stages the correct architecture and notices, or no helper before source lands", { skip: process.platform === "win32" }, (t) => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "stage-lyrics-build-"));
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const put = (relative, text) => {
    const target = path.join(root, relative);
    fs.mkdirSync(path.dirname(target), { recursive: true });
    fs.writeFileSync(target, text, { mode: 0o700 });
  };
  put("scripts/stage_macos_lyrics.sh", fs.readFileSync(new URL("stage_macos_lyrics.sh", import.meta.url)));
  put("bin/uname", '#!/bin/sh\ncase "$1" in -s) echo "$MOCK_OS" ;; -m) echo "$MOCK_ARCH" ;; esac\n');
  put("bin/lipo", '#!/bin/sh\n[ "$1" = -archs ] && cat "$2"\n');
  put("bin/codesign", '#!/bin/sh\nprintf "%s\\n" "$@" > "$SIGN_ARGS"\n');
  put("desktop/node_modules/.bin/tauri", '#!/bin/sh\nprintf "%s\\n" "$@"\n');
  const signArgs = path.join(root, "sign");
  const run = (arch, system = "Darwin") => spawnSync("bash", [path.join(root, "scripts/stage_macos_lyrics.sh"), "--bundle", "mac.json"], {
    encoding: "utf8", env: { ...process.env, PATH: `${root}/bin:${process.env.PATH}`, MOCK_OS: system, MOCK_ARCH: arch, SIGN_ARGS: signArgs },
  });
  const absent = run("arm64");
  assert.equal(absent.status, 0, absent.stderr);
  assert.equal(absent.stdout, "build\n--config\nmac.json\n");
  assert.equal(run("x86_64", "Linux").status, 1);
  put("desktop/macos/stage-lyrics/build.sh", '#!/bin/bash\nprintf "%s\\n" "$2" > "$1"\nchmod 700 "$1"\n');
  assert.notEqual(run("arm64").status, 0, "shipping without the upstream notice is an error");
  put("desktop/macos/stage-lyrics/Syphon.LICENSE", "Test notice, not the upstream license\n");
  for (const arch of ["arm64", "x86_64"]) {
    const result = run(arch);
    assert.equal(result.status, 0, result.stderr);
    const resource = "desktop/src-tauri/resources/gliding-lyrics/";
    assert.equal(fs.readFileSync(path.join(root, resource, "stagepilot-stage"), "utf8").trim(), arch);
    assert.equal(fs.readFileSync(path.join(root, resource, "Syphon.LICENSE"), "utf8"), "Test notice, not the upstream license\n");
    assert.match(fs.readFileSync(signArgs, "utf8"), /--options\nruntime\n--identifier\norg\.stagepilot\.helper\.stagepilot-stage/);
    const args = result.stdout.trim().split("\n");
    assert.deepEqual(args.slice(0, 4), ["build", "--config", "mac.json", "--config"]);
    assert.deepEqual(JSON.parse(args[4]).bundle.resources, {
      "resources/gliding-lyrics/stagepilot-stage": "stagepilot-stage",
      "resources/gliding-lyrics/Syphon.LICENSE": "ThirdPartyNotices/Syphon.LICENSE",
    });
  }
});
