# Song timeline

The **Song timeline** card on the dashboard shows where the song is: its sections, the Playback waveform when one is available, when the slides change, and where the lights are busiest. The line below the ruler tells you how long until the next slide and the next big light change. This card never starts a song or changes a slide or light.

- The card is at the top of the dashboard unless you move it. The arrow in its top right corner folds it to one line with the song, its section and the clock; press it again to open the card. StagePilot remembers this on each device.
- The card follows the playing song. When nothing is playing, it shows the song StagePilot is on: the one started last, at the place it was stopped, or the one you picked with **Previous**. Before the first song it shows **Up next**. Use **Song to view** to inspect another song in the service plan. Choose **Back to live** to follow again, or wait for the next song to start.
- Hover, tap, or focus the timeline and use the arrow keys to look along the song. Shift and an arrow moves ten seconds; Home and End take you to the ends. The readout names the section, current slide and light activity at that point.
- Each orange fade starts at a slide change that Auto-Presenter has worked out, including the cuts in the Playback arrangement. They are shown with Auto-Presenter off too; it then changes no slide. When a song has none to show, the card says so. With Auto-Presenter on, it says why.
- The pink strip shows more activity where more lights change. A slow fade is spread over the time it takes, and a repeating effect shows as motion rather than thousands of messages. Brightness is relative to the song. MIDI cues count too. With no saved lights to show, there is a short note instead of a strip.
- Press **Slides** or **Lights** to hide that strip. **Edit layout** lets you move or resize the card, or hide it altogether. Your other cards stay where you put them.

The dashboard reads only a small summary for the selected song (`GET /api/v1/song-timeline?song_id=…`), not its cue map or any lyric text. The same read works over Remote Access. An AI with read access can ask `get_lights_cue_map` for a plan song with `timeline: true` to read the same summary, without gaining any new permission.
