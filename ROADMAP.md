# Rewind roadmap

Rewind is Powder (discontinued) rebuilt in Rust: the original interface, plus custom games, Model Creation, and more. The long-term goal is for Rewind to do everything OBS does, and the highlight things OBS can't.

Last updated: 28 Nov 2026, after v1.0.4.

## Principle: customers first
Rewind is built for its users first, in the spirit of Steam:
- **Free core, honest paid extras:** recording, highlights, montages and custom games stay free. Money comes from optional extras that cost us to run or add on top (see Monetisation), never from locking basics or selling data. Clear notes on what each update changes.
- **Nothing taken away without warning:** old options (like Powder Recorder) stay until users say the new way is better.
- **Best support we can give:** listen on Discord, fix reported bugs first, and make logs easy to send.
- **Safe defaults:** new features are opt-in or marked BETA until they've been tested by many people.
- **Lightweight, always:**
  - Rewind must use as little CPU, GPU, memory and disk as possible, especially while a game is running.
  - **Recording:** encode on the graphics card, and never copy frames through the processor when the graphics card can handle them directly.
  - **Heavy work** (scanning, training, analysis) is paused or slowed while a game is running, unless the user chooses otherwise.
  - **Live highlights** run on the built-in graphics, not the main graphics card.
  - **Background work** (recording, analysis, training) runs as it should, but as light as possible.
  - **Low priority by default:** the game always gets the PC first.
  - **Setting "While recording a game":** analysis and training can keep going (default), slow down, or pause and resume when the game closes.
  - Every new feature is checked for its resource cost before release.

---

## Now: priority stages

### Stage 1: Rust recorder (core): built, untested on a real PC
- [x] **Capture:** the game (the window in front when recording starts), a chosen program's window, or the whole screen (Powder's screen number). ffmpeg 8's `gfxcapture` (Windows Graphics Capture); frames stay on the GPU. ffmpeg is downloaded once into `engine\ffmpeg` when Rewind Recorder is chosen.
- [x] **Audio follows what you capture:** a game or program → only its sound (process loopback, children included); the whole screen → everything you hear.
- [x] **Extra sound sources:** pick other programs (e.g. Spotify) in Recorder settings; Discord and the microphone follow Powder's audio settings.
- [x] **Hardware encoding:** AMD AMF, NVIDIA NVENC, Intel QSV, CPU fallback; H.264 / HEVC / AV1; low/medium/high. Each encoder is tested with a short real capture.
- [x] **Reading HEVC/AV1:** Rewind's own tools use the modern ffmpeg once it's downloaded. Powder's analyser and montage maker get an H.264 copy made once on the GPU (`%LOCALAPPDATA%\Powder\h264-copies`).
- [ ] Still open: the editor preview plays HEVC/AV1 only if Windows has the HEVC/AV1 video extensions; export with a codec choice.
- [x] Selectable next to Powder's recorder (sidebar → **Recorder**). Log: `%LOCALAPPDATA%\Powder\rewind-recorder.log`.

### Stage 2: Rust recorder (audio, tracks, buffer): built, untested
- [x] Per-program sound via Windows 10 2004+ process loopback. A source that can't be opened records silence and is logged.
- [x] **Microphone** (Powder's chosen input device).
- [ ] A volume for each source.
- [x] **Separate audio tracks:** track 1 = everything mixed, then one track per source, named (on by default).
- [x] **Replay buffer:** keeps the last 10–1200 s in 1-second pieces; the bookmark hotkey (Ctrl+F9) saves them as a clip (joined without re-encoding, low priority); the record hotkey starts/stops the buffer.
- [x] **Smooth saving:** fragmented MP4 is written as it goes, so stopping only closes the file; nothing is re-encoded.
- Audio is kept in step by locking every feed to the clock (silence fills gaps, overruns are trimmed). A small fixed offset at the start is possible: check it on the first tests.

### Stage 3: Rewind's recorder replaces Powder's + live highlights: built, untested
- [x] Same states, hotkeys, bookmarks, project entry and live game choice as Powder's recorder.
- [x] Both recorders stay; Powder Recorder is the default and is **not being removed**.
- [x] If Rewind Recorder fails to start, the message says how to switch back to Powder Recorder.
- [x] **Live highlights:** while recording, the growing file is analysed in 30-second pieces (5 s overlap) at low priority with the engine's analysis; highlights are in the project when the recording ends.
- [x] **Live-ready test per event** (Recorder → "Live highlights: test a game"): a video is analysed whole and the live way. An event goes live at 99%+ correct and 95%+ caught over 50+ examples; tests add up; a worse video switches it off. Saved as `live.json` in the game's folder.
- [x] **"While recording a game"** setting for Add Game / Model Creation / training: keep going (default), slow (lowest priority) or pause until the recording ends (applies from the next step).
- [ ] Not yet: spotting which game is running for auto start/stop; thumbnails/game tag on Rewind recordings; running live checks on the processor's graphics; fight-start logic in live clips; live-test scores shown in Model Creation; testing the model (.rwdmdl) events live.

### Stage 8: Scripting
- [ ] User scripts (Lua, which Rewind already uses for game rules).
- [ ] Hooks for events, recording start/stop, highlights, montages and overlays.
- [ ] Shareable like community games.

### Stage 9: AI features
- [ ] Motion detection; automatic camera framing.
- [ ] **Eye tracking.**
- [ ] Built on the same picture models as Model Creation (DINOv2 + small trained heads).
- [ ] Hitmarker detection (dropped for now in favour of the "fighting" model; could come back here).

## Later stages
- **Stage 4:** saving videos **with and without music** (separate tracks or an automatic music-free copy).
- **Stage 5:** **camera** as its own track or overlay; built-in **overlays** such as speedrun timers (toggleable and customisable).
- **Stage 6:** scenes and sources (layouts, transitions, filters): the OBS part.
- **Stage 7:** **streaming** (Twitch / YouTube / Kick).

---

## Built in v1.0.4: needs testing on a real PC
- [ ] Auto-montage for custom games:
  - one clip per highlight;
  - events at the same moment (within 2 s) make one clip;
  - multi-kills run from the first kill to the last.
- [ ] **Fight starts:**
  - From the ammo counter, with reloads counting as the same fight, plus the "fighting" model with the HUD blacked out.
  - Lead-up of 2–10 s; the clip ends using "ms after".
  - *The first run picked the match timer as the ammo counter.* That's fixed in the next build (v2 detection; old data is thrown away automatically).
- [ ] **Event editor:**
  - ms before / after and importance (shown as a % share);
  - templates (Powder's text-reading games such as BO6, and games added with Rewind);
  - the Add Game template option.
- [ ] **Batches** of videos and YouTube links; one-at-a-time / parallel-scan option.
- [ ] **Model Creation checks:**
  - look-based checks no longer override text-backed pictures;
  - each video's screen layout is judged separately;
  - review is re-checked on retrain.
- [ ] **Fixes:**
  - montage crash at the video's end and with no clips;
  - editor freeze;
  - saved edits keep their area positions;
  - scrolling pop-ups.
- [ ] Still unconfirmed from earlier: YouTube H.264 download fix, faster scanning, A–Z game order.
- [ ] Next build also adds `%LOCALAPPDATA%\Powder\add-game.log`, a full log of Add Game / Model Creation runs. Before, the dialog only kept the last 400 lines and nothing was saved.

## Known issues / to fix
1. ✅ *(partly, next build)* In batches the test analysis only runs on the last video, and the ammo counter is read on every frame. The base scan (about 0.86 s per frame) is still to speed up. **Scanning is slow:** about 0.86 s per frame, about 1½–2 h per video in total, so a 7-video batch takes 10+ hours. Look at batching crops, a lower scan rate on long videos, and skipping the test analysis in batches.
2. ✅ *(next build)* Batches now save each video's pictures, then check and train once at the end. **The model retrains after every video in a batch.** Train once at the end instead.
3. ✅ *(next build)* YouTube IDs are remembered per game, and files matching an earlier video's size are skipped. **Skip videos already used:** the same YouTube video under a different link or file name gets processed again and adds duplicate pictures. Detect it by video ID or by file size and length.
4. **Some videos give few event pictures:** one gave about 70 events against 766 "nothing". Find out whether text is being missed in the known-areas scans.
5. **Some runs saved no pictures at all:** the earlier second YouTube video (`e3e2aed4`), and one batch video (`1c4c5db4`) that had no scan saved. Find out why from the new log.
6. **Ammo counter search:** videos added to an existing game read the whole screen only every 10th frame, so the search now accepts readings up to 6 s apart and rejects clock-like counters. If it still fails, always read the bottom-right area, or let the user mark the counter once.
7. **Fight starts only come from "Run AI analysis".** Videos marked analysed by Add Game or Model Creation don't get them until they're re-analysed.
8. **`fightStartMs` is passed to Powder's montage maker.** It's probably ignored; strip it if montages break.
9. **Fight model tuning:** 2 s gap, 0.6 confidence, HUD mask threshold (text in 10% of frames). It needs varied weapons, scopes and players. Hardcore-only players can't train it, because there's no ammo counter for labels.
10. ✅ *(next build)* Saved in `datasets/<ID>/fight-pictures/fighting` and `/calm`. **Option to save fight / calm pictures as images,** to check them by eye (now stored only as picture data).
11. ✅ Death is back ("KILLED BY", anywhere on screen, importance 1), `ace` is removed and Nuke is added. **CoD MW4:**
    - The Death event was lost (its area disappeared).
    - The `ace` detector reads the compass, so it's probably junk.
    - The Nuke event (phone "NUKE" / "NUCLEAR PROTOCOL", 20 s after) was added; check it.
12. **Clip time defaults:** new events start at 1000 ms, while existing MW4 events are at 3000 ms. Review.
13. **Template parsing** was only tested on BO6's Lua. Check other Powder games.
14. **MW3 test:** analyse an MW4 clip as MW3. If kills and deaths come out right, MW3's AI could be used for MW4's kills and deaths.
15. **Wrong-area MW4 analyses:** re-analyse old MW4 videos after the game fix.

## Monetisation (to decide)
- **Before charging anything:** Rewind ships parts of Powder (its interface, recorder and analysis engine). Get written permission from Powder's owners for commercial use, or replace those parts first. Redistribution permission is not the same as permission to sell.
- **Ideas that fit "customers first":**
  - Supporter tier (monthly): cloud backup of recordings and models, cloud training (no PC load), early BETA access, a supporter badge, priority support.
  - Donations: GitHub Sponsors / Ko-fi / Patreon, from day one.
  - Optional paid packs: extra music, overlays and montage styles.
  - **One-time purchases:** buy a feature once and keep it forever (e.g. a "Pro" unlock), as well as a subscription for ongoing cloud costs.
- **Only Rewind's own work is paid:** features Rewind wrote itself (Rust recorder, Model Creation, live highlights, cloud features…), never Powder's own parts.
  - Careful with "rewritten from Powder": code translated from Powder's code (e.g. the Rust versions of Powder's app parts) can still count legally as based on Powder. Changed code isn't automatically new. Features designed and written from scratch are clearly Rewind's.
  - Hosting for community games and models: free to use, with paid perks for heavy users.

## Recorder options for Powder Recorder
- Powder Recorder is Powder's closed program, so it can only do what it already supports. Check which capture and audio options it accepts (monitor, window, audio devices…) and show all of them in Settings. Anything it can't do stays a Rewind Recorder feature.

## Housekeeping
- Community game sharing is inactive until `games/config.json` is set (no reviewers, by choice).
- GitHub Actions are unavailable (account locked), so builds are manual with `build-app.bat`.
- Both source folders (`Powder_Rust` and `Rewind_githubofficial`) must stay identical.
- Your PC (not a Rewind bug): CoD + recording + scanning maxes out the CPU and GPU. Thermal paste and cleaning are planned. Recording is now 1440p60.
