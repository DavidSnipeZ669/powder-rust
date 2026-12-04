# Rewind 1.0.5

- Batches: the full test run only happens on the last video; each video only saves its pictures and the models are trained once at the end.
- Already-used videos are skipped (same YouTube ID, or a file of the same size).
- Fight pictures are kept to check by eye: `datasets/<ID>/fight-pictures/{fighting,calm}`.
- CoD MW4: Death is back ("KILLED BY"), the junk `ace` detector is removed, Nuke is added.
- CoD MW4: the ammo counter is read from fixed screen coordinates (no more searching, so no more timer mix-ups). Other games can pin theirs with `"manual": true` and an `ammo` box in `fight.json`.
- Add Game / Model Creation: a training counter with a percentage while the models train at the end of a batch (and on "Re-check... and retrain").
- New: sidebar → **Recorder**. Choose Powder Recorder (default, unchanged) or **Rewind Recorder (BETA)**:
  - game window / any program's window / whole screen, encoded on NVIDIA/AMD/Intel in H.264/HEVC/AV1;
  - sound follows what you record, plus extra programs (e.g. Spotify), Discord and your mic; a mixed track plus one track per source;
  - replay buffer (Ctrl+F9 saves the last seconds);
  - live highlights while recording, with a per-event live-ready test;
  - HEVC/AV1 recordings work with Powder's analyser and montages (an H.264 copy is made for them).
- New setting: what Add Game / Model Creation / training do while you record a game (keep going, slow down, pause).
- Model Creation: you can now train a Rewind model for games Rewind already supports. It makes "<Game> (Rewind)", a copy with the official events plus a model trained on your videos; the official game stays as it is.
  Powder's own model for that game teaches the new one: it analyses each video first and its detections become training pictures (no decrypting).
- New: **Areas** button on videos (or Ctrl+Shift+A): see where a game's text is read and drag/resize/redraw the boxes, then save (based on OverlayOCR.js).
