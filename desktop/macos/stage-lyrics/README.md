# Stage lyrics helper

`stagepilot-stage` draws the lyric boxes of a person's own ProPresenter stage layout as a transparent
Syphon video source and moves every word from the "next" box to the "current" box. ProPresenter draws
everything else of the layout. StagePilot starts it, feeds it and watches it.

`build.sh OUT_PATH [x86_64|arm64]` builds it. It needs only the Xcode command line tools (macOS 12 or later).

## Use

- `stagepilot-stage --state DIR` runs until its input ends. `DIR` keeps the source's identity and the list of
  connected clients, so that ProPresenter's connection goes on after a restart of the helper.
- `stagepilot-stage --render IN.json OUT.png` draws one still without Syphon. `IN.json` has `scene`,
  `state` (the song as in the input below) and `pos` (the place on the strip, for example `0.5` in the middle of
  the first move).

## Several at once

One helper draws one layout. For a second layout StagePilot starts a second helper with another `--name` (the name
of its video source) and another `--state` folder.

## Input: one JSON object per line

| Key | Meaning |
| --- | --- |
| `back` | Addresses that put the person's layout back. Send at least every 0.8 seconds: this is also the sign of life. |
| `scene` | The canvas, the 16:9 frame and the lyric boxes with their text style, in ProPresenter's units. |
| `seconds` | The length of a move, 0.5 to 5. A move is never longer than the time since the last change. |
| `song`, `at`, `dark`, `lines` | The song as a strip of lines, the line being sung, and whether the slide layer is cleared. |

A line has `id`, `text` and `chords` (`[position in the text, name]`, ready to draw).

## Output

`watched 0|1 at N SONG` five times a second: whether a Syphon client is connected and pictures keep coming, and
the line of the last picture that was published. A connected client does not prove that a particular screen shows the picture.

## The way back

When the input ends, `back` stops coming, or the helper is asked to stop, it first asks for every address in
`back`, and again for those ProPresenter did not accept. Only the stage layout addresses of a ProPresenter on
this Mac are used (`http://127.0.0.1` or `[::1]`), without redirects or a proxy. A helper that is killed cannot do that; StagePilot does it then.

## Syphon

`vendor/Syphon` is a part of the [Syphon framework](https://github.com/Syphon/Syphon-Framework)
(`Syphon.LICENSE`). Changed for StagePilot: `SyphonServerBase.m` takes a fixed identity
(`StagePilotIdentity`), and `SyphonServerConnectionManager.m` keeps the connected clients in a file.
