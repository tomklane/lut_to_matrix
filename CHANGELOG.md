# Changelog

All notable changes to this project are documented here.
The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the
project uses [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.28.1] - 2027-01-01

### Fixed
- **Day-for-night LUTs can be matched** (DECISIONS D75). Batch took their very dark 18% gray for
  a mismatch and skipped them; now they are fitted, marked *dark*. And the fit could not put
  gray below 3 nits, so such LUTs matched badly (mean ΔE2000 4–9 instead of about 1).
- Batch says why when nothing was fitted, and how many LUTs were skipped or failed.

## [0.28.0] - 2027-01-02

### Added
- **Refit** on the Presets tab (DECISIONS D74): fits saved presets again with the current version,
  from the LUTs they were made from, and shows the old and new matches side by side. Then replace
  the old presets (names and menu positions stay, and the old ones are backed up), save the new
  fits beside them, or discard. Presets now remember where their LUTs are; for older ones, or
  LUTs that have moved, add your LUT folders once. Also `lutmatrix opendrt refit`.
- **The fit settings open inside the Batch tab**, and can be changed on OpenDRT Match without a LUT
  open. They are the same settings in all three places.
- Batch: the spaces a LUT is read with can be corrected (click them); All / None and *Remove all*
  for every list; a *saved* mark on results already in the library.
- OpenDRT Match: the LUT's spaces can be changed there.

### Changed
- *Open LUT…* (Ctrl+O / ⌘O) adds LUTs on the Batch tab. A LUT dropped on Chart or Presets opens in
  OpenDRT Match, and a preset file dropped on Presets is imported.
- Small grey text is easier to read, and error messages stay longer and can be dismissed.
- Exported presets don't contain the folder their LUT is in.

### Fixed
- Presets: Escape now cancels renaming, and the ticks for the DCTL are kept when you switch
  tabs or restart. Removing presets warns that the ones after them move up in the DCTL's menus.
- OpenDRT Match and Chart: the typed preset name and the running time are kept when you switch
  tabs, a new still no longer keeps the last one's name, and a result made with other settings than
  those on screen says so.
- Batch: *Stop* shows that it is stopping and what was left undone, *Fit mismatched LUTs* is
  remembered, and starting again asks first if fitted results aren't saved.
- A running match or refit shows in the sidebar from every tab.

## [0.27.1] - 2027-01-01

### Changed
- **Every fit is now checked in HDR** (DECISIONS D73): folds (neighbouring colours swapping order)
  are looked for, and fitted away, at 1000 nits as well as on the LUT's own display, and as far as
  possible on Rec.709. The report shows each.

### Fixed
- Matches to Rec.2020 HDR LUTs are closer and faster. The fold check took colours that are simply
  clipped to P3, and rounding near peak white, for folds, and the fit bent other colours to get rid of them. Presets fitted to
  such LUTs before should be fitted again; presets from SDR LUTs are fine as they are, in HDR too.
- LUTs with a log output get Film Layers again. 0.27.0 rejected them for folds under brighter
  tonescales; now the match is kept and the report names the tonescales to avoid.

## [0.27.0] - 2027-01-01

### Changed
- **Look, tonescale and tint are now interchangeable** in the built DCTL (DECISIONS D72). A LUT
  Match look always runs with the tonescale it was fitted with; choosing another Tonescale Preset,
  or moving Display Grey Luminance, changes only the brightness and keeps the look's hue and
  saturation at every brightness. Before, OpenDRT's saturation moved with the tonescale.
- Works with presets you already have: build the DCTL again. With *USE LOOK PRESET* they look
  exactly as before. OpenDRT's own looks are unchanged, with any tonescale.
- A Tone Tint used with another look sits at the brightness it has in its own LUT.
- Hue Shaping belongs to its look: the DCTL's menu is *USE LOOK PRESET* or *Off*, and no longer
  offers other presets' shaping. A node that had one chosen uses the look's own after the rebuild.
- Matching is faster and closer to the LUT: it no longer has to make the look hold under the 13
  stock tonescales as well.

### Fixed
- Some presets saved before 0.23.0 could not be built into a DCTL ("too close to folding to rule it
  out") although they are fine: the no-fold proof had been given less time than when they were
  fitted.

### Removed
- *Hold with any tonescale*: every look does now. `--own-tonescale-only` does nothing and is kept
  for older scripts.

## [0.26.0] - 2026-12-31

### Changed
- **The look now starts from one fixed place** too, the average of OpenDRT's nine looks, and is held
  lightly to it (DECISIONS D71). Nearly identical LUTs get more similar look settings, and their
  saturation stays more alike when you change the tonescale. How closely LUTs are matched is
  the same on average, and matching is a little faster.
- *Smoothing* in OpenDRT Match now makes a difference: it holds the look closer to that start, so
  fewer sliders end at their limits, for a little less match.
- Presets fitted before are unchanged; fit again for the new result.

## [0.25.0] - 2026-12-31

### Changed
- **OpenDRT matches fit the tonescale first** (DECISIONS D70), to the LUT's grays, bringing in its
  controls in a fixed order and always from the same start: middle gray, Contrast and Shoulder
  Clip; Toe and Offset; Contrast Low; Contrast High. The look is fitted on top and can only nudge
  it. Nearly identical LUTs now get nearly identical tonescale settings, where they could end at
  opposite ends of a slider. How closely LUTs are matched is the same on average.
- "Best preset" in the result is always the stock preset closest to the LUT.
- Presets fitted before are unchanged; fit again for the new result.

## [0.24.0] - 2026-12-31

### Added
- **Hold with any tonescale** (on by default; DECISIONS D69): the look is also fitted under
  OpenDRT's 13 stock tonescales, so choosing another Tonescale Preset in Resolve keeps the LUT's
  saturation and hue. `--own-tonescale-only` turns it off in the command line.
- The result shows how closely the look holds under those tonescales.

### Fixed
- Presets of nearly identical LUTs could differ a lot in saturation once another tonescale was
  chosen. Fit such presets again; saved ones don't change.
- Film Layers fits no longer fail for a fold at a Hue Shaping Amount of 0.25 or 0.75: the fit now
  works against folds there too, not only checks for them.

### Changed
- With *Hold with any tonescale* on, some LUTs match a little less closely with their own
  tonescale, and matching takes longer. Turn it off for the closest match.

## [0.23.0] - 2026-12-31

### Added
- **OpenDRT matches are about two to five times as fast**: OpenDRT's math runs on eight colours
  at once (DECISIONS D66), all cores are kept busy, and no check is done twice (D65).
- **Trying settings is quicker still**: matching the same LUT again redoes only the steps the
  changed setting affects, and going back to earlier settings is immediate. The result
  says how long it took and how many steps were reused.
- **P3-D60** as an output display (DECISIONS D67).
- The **white of the LUT and of the preset** in OpenDRT Match, reports and the command line, with
  a note when a LUT's name says one white and it measures another.

### Fixed
- LUTs made for a P3-D60 display were read as P3-DCI, which gave them a greenish white. LUTs
  named sRGB are read as Rec.709 primaries with confidence, and P3 with a D55 white gets a note.
- Colours just under white were sometimes taken for folds, which cost match or a whole Film
  Layers fit (DECISIONS D68).

### Changed
- Film Layers fits are closer on most LUTs, and single dark colours no longer get far more noise
  than the LUT gives them (D68). Presets fitted before are unchanged; fit again for the new result.

## [0.22.0] - 2026-12-25

### Added
- **Batch: prints can run without negatives** (DECISIONS D63). With no negative ticked, each
  ticked print is matched on its own. *Prints expect* sets the film log they are fed: Automatic
  (from the LUT's text, its name or its folder's name, else Cineon), FilmLog (Deluxe), Cineon or
  ADX10. In the command line: `lutmatrix batch --print …`, `--print-input`, `--cineon-gamut`.
- Batch results, reports and `batch.csv` (new last column) say what a print was fed.

### Fixed
- Text cut off in the app: long descriptions now wrap instead of running out of their box and
  pushing the switch next to them out of view (Hue Shaping, Film Layers and TPS3D in OpenDRT
  Match). LUT and preset names wrap instead of ending in "…", and menus are as wide as their text.
- Batch in a narrow window: fewer list columns, and results put the name on its own line.

## [0.21.0] - 2026-12-24

### Added
- **Cineon Film Log** and **ACES ADX10** as LUT inputs (DECISIONS D61). Cineon has no
  primaries of its own, so the app shows a *Primaries* menu for it: Rec.709 (default), P3-D65,
  Rec.2020, DaVinci WG or ARRI WG3; `--cineon-gamut` in the command line.
- **Input and output are read from the text inside the LUT** (DECISIONS D62): header lines such
  as `Input: Cineon Log` or `Display: DCI-P3, Gamma 2.6` count for their own side and
  for more than the file name.
- Names of the form "X to Y" put X on the input side and Y on the output side, so
  `ARRILogC_to_Log3G10` is no longer read as a RED input.
- A note when a LUT's output is a log space, or its input a display space.
- `.dat` LUTs that start with a `3DLUTSIZE` line.

### Fixed
- Detection: "LF LogC" (ARRI large format) was taken for Fujifilm F-Log; `PQP3D65` and
  `HDR_150-1000` in a name now give PQ and its peak.
- Batch: a print LUT with a Cineon or ADX10 input stays a print, not a full LUT.

## [0.20.0] - 2026-12-23

### Added
- **Noise result on the OpenDRT Match tab** (DECISIONS D58): how noisy the match is compared
  with the LUT, for brightness and for colour: the typical colour, the level 95% of colours
  stay below, the noisiest colour and its exposure, and a chart by exposure. Stock OpenDRT is
  given for reference.
- Noise in the Batch results (a sortable column, details per LUT, three CSV columns) and in
  the preset library.

### Fixed
- OpenDRT Match: for a LUT whose first fit folds colours, the fold guard could give up more
  accuracy than needed, depending on tiny rounding differences (DECISIONS D60). It now tries
  two more routes and keeps the closest fold-free one. Such fits take a little longer.

### Changed
- The noise safety check now says what it tests: 95% of colours stay below ×1.30 the LUT's
  brightness noise. It was worded "No noisier than the LUT".
- Batch's time estimate before a run counts film layers and noise caps.
- Releases are also tested on an Intel Mac (DECISIONS D59); Apple Silicon is tested before
  every merge, as before.

## [0.19.0] - 2026-12-23

### Added
- **Film Layers in Hue Shaping** (DECISIONS D57), on by default: two layers that mix colour
  channels as a print film's dyes do, then low-order polynomials over exposure. They follow
  hue warping that changes with exposure and saturation, as TPS3D did in 0.18.0, with about
  a tenth of its arithmetic per pixel. On a print LUT, held-out colours from −3.5 to +6.5
  stops: mean ΔE2000 1.04 (TPS3D 1.24, neither 2.80), mean hue error 1.8° (2.2°, 5.8°).
- The new stages can't fold colours, by proof instead of by scanning: over every colour,
  exposure and Hue Shaping Amount. The DCTL writer repeats the proof and refuses a preset
  that fails it.
- The fit also holds folds to none with each of the 13 stock tonescales, not only the
  preset's own.
- App: a Film Layers toggle. CLI: `--no-layers`.

### Changed
- **TPS3D is off by default**, as an extra pass on top (app toggle, `--tps`; was on, with
  `--no-tps`). With both, the print LUT's mean ΔE2000 falls further.
- The look parameters are refitted together with the new stages, so with the Hue Shaping
  menu at Off (or its amount low) such a preset follows its LUT less closely than before
  (5.2 against 4.1 on that LUT, held out).
- Fits take about twice as long (about 110 s on two cores for that LUT; 4–6 minutes with a
  noise cap). Presets fitted before this version are unchanged until refitted.
- One DCTL's limit on Hue Shaping is now total table size: 128 presets with film layers, 73
  with TPS3D alone, 46 with both.

## [0.18.0] - 2026-12-23

### Added
- **TPS3D in Hue Shaping** (DECISIONS D56), on by default: a thin-plate spline on OpenDRT's
  colour ratios and scene level that follows a LUT's hue warping where it changes with
  exposure and saturation. On a print LUT: mean ΔE2000 0.78 (1.57 without), mean hue error
  on held-out colours 2.2° (5.8° without), brightness noise 1.10× the LUT's (1.17×), no
  folds, no luminance reversals. Grays never move. The fit limits folds (with any
  tonescale), sharp transitions, luminance reversals and noise, and the finished spline is
  weakened or left out if a check gets worse.
- The noise caps cost far less with it: *At most +20%* / *+10%* / *No more than the LUT*
  give mean ΔE2000 0.92 / 1.08 / 1.52 on that LUT (1.80 / 2.17 / 3.08 before).
- The built OpenDRT DCTL carries each preset's TPS3D under its Hue Shaping menu and amount
  slider, bit-identical to the app's OpenDRT. One DCTL holds up to 72 such presets.
- App: a TPS3D toggle under Hue Shaping. CLI: `--no-tps`.

### Changed
- Fits take longer (about 50 s instead of 35 s on two cores). Presets fitted before this
  version are unchanged until refitted.

## [0.17.0] - 2026-12-21

### Added
- **Remove several presets at once** in the Preset Library: *Select…* turns on a selection
  mode: click presets to select them, shift-click to select a range, filter by name or LUT
  and *Select all* (or *Select shown*), then *Remove* them with one confirmation.

## [0.16.0] - 2026-12-20

### Added
- **Noise caps** (DECISIONS D55): the OpenDRT match's Noise setting gets *At most +20%*,
  *At most +10%* and *No more than the LUT*: no colour of the noise check (3,000
  low-chroma colours, −6 to +2 stops) gets more brightness noise than that against the
  LUT. On a print LUT: worst brightness noise 1.20× / 1.10× / 1.00× of the LUT's for mean
  ΔE2000 1.80 / 2.17 / 3.08 (1.57 with the default). They work with Hue Shaping off too;
  fits take one to three minutes. If a cap can't be met without folding colours, the fit
  keeps the closest and says so. CLI: `--noise-cap 1.2|1.1|1.0`.

### Changed
- Noise levels renamed in the app: Normal → **Balanced**, Strict → **Quieter**; the control
  is now a menu with a description of each level.
- The OpenDRT Match tab (and `opendrt fit`) **names presets like the batch** names a full
  LUT: your stock names (e.g. `FilmLog_2393v2`), else the LUT's file name. Was "LUT Match
  <file name>".

## [0.15.0] - 2026-12-20

### Added
- The built OpenDRT DCTL lists **each LUT Match preset's tonescale in the Tonescale Preset
  menu**, after OpenDRT's own, under the preset's name (DECISIONS D54). Choosing it sets
  that preset's tonescale (contrast, shoulder, toe, offset, high and low contrast) and its
  middle-gray level on whichever look is chosen, so a LUT's tone curve can go on a stock
  look or another LUT's look, and a LUT's look on any tonescale. Bit-identical to the app's
  OpenDRT (3250 cases).

## [0.14.1] - 2026-12-20

### Fixed
- **Hue Shaping made footage noisier**: in slightly coloured shadows and midtones a
  pixel's hue and chroma jitter with camera noise, and the shaping's fade towards neutral
  and its brightness-by-hue turned that jitter into brightness noise: up to 2.6× the LUT's
  (95th percentile, 3.9× worst) on a print LUT. The fade towards neutral is now gentler
  (half on at chroma 0.35, was 0.15) and the fit holds the noise near the LUT's (D53):
  brightness 1.17× (worst 1.52×, about what the fit without Hue Shaping gives), colour
  1.20×, for mean ΔE2000 1.57 (1.54 before, 2.15 without Hue Shaping). Refit presets made
  with 0.14.0.

### Added
- **Noise limit** for Hue Shaping (Off / Normal / Strict; CLI `--hue-shape-noise`).
- Noise check in the OpenDRT match report: the fit's brightness and colour noise against
  the LUT's on low-chroma colours, with a note above 1.3×.

## [0.14.0] - 2026-12-20

### Added
- **Hue Shaping** for OpenDRT LUT Match presets (DECISIONS D52), on by default: follows the
  LUT's saturation and hue per hue where OpenDRT's own controls can't. Chroma, hue and
  brightness are adjusted by smooth curves around the hue circle (order-3 Fourier series),
  faded out towards neutral (grays untouched), with one set for shadows and one for
  highlights, on OpenDRT's RGB ratios so the tonescale, purity limits and path to white
  still act on the result. Its limits guarantee it never folds colours, never reverses hue
  or chroma order and never makes a colour darker as exposure rises. On a print LUT
  (LogC3 → P3-D65 2.6): mean ΔE2000 1.54 vs 2.15 without, worst 8.6 vs 14.0, gray 0.31
  vs 0.36, no folds, smoother than the stock looks.
- The built OpenDRT DCTL gets a **Hue Shaping** menu (USE LOOK PRESET, Off, every preset's
  shaping) and a **Hue Shaping Amount** slider, bit-identical to the app's OpenDRT. Presets
  store their shaping; the batch CSV has a `hue_shape` column. CLI: `--no-hue-shape`.

### Changed
- The fold guard runs up to ten rounds (was four), doubling its penalty after the fourth,
  and keeps the result with the fewest folds; a shaped fit that still folds falls back to
  the plain fit when that has fewer (D52).

## [0.13.1] - 2026-12-20

### Fixed
- OpenDRT LUT Match could set **Purity Compress Low** (`ptl_c/m/y`) to 0, which turns
  OpenDRT's soft roll-off into a hard clip at zero: saturated colours leaving the display
  gamut got a sharp edge in gradients (transitions up to 1.4× sharper than any stock
  look). Fits now keep at least 0.05, the softest stock value (DECISIONS D51).
- OpenDRT LUT Match could leave **folds** in bright saturated colours, places where
  neighbouring colours swap order (seen in a real print-LUT fit: 433 points in saturated
  reds and oranges at +2 to +6 stops, from uneven brilliance). The fit now scans 117,000
  colours (180 hues × 50 chroma steps to the camera gamut's edge × −6…+6 stops) and refits
  any folds away (D51). CLI: `--no-fold-guard`.

### Added
- Safety check "neighbouring colours never swap order": the fit's folds against the
  fewest for a stock look, in the OpenDRT match report, the chart's OpenDRT preset, the
  CLI and the app.

## [0.13.0] - 2026-12-19

### Added
- **Tone Tint** for OpenDRT LUT Match presets (DECISIONS D50): the LUT's gray tint at
  every level (a print's warm highlights and cool shadows, any white) is fitted and
  carried as a level-dependent white balance right after Creative White. The built
  OpenDRT DCTL gets a **Tone Tint** menu (USE LOOK PRESET, Off, every preset's tint) and a
  **Tone Tint Amount** slider, so a LUT's tint can be put on any look and tonescale, or
  taken off. On by default; creative white then stays D65. CLI: `--no-tone-tint`.
- The OpenDRT match report shows the fitted OpenDRT's gray axis next to the LUT's.

### Removed
- **Neutralize Gray** (Off / Middle gray / Every level / White gain, and its amount and
  white level): the LUT is now always matched as it is, its gray tint going into the
  Tone Tint. CLI: `--neutral-gray`, `--neutral-amount`, `--white-stops`. Saved reports
  and presets from earlier versions still load.

## [0.12.0] - 2026-11-07

### Added
- **Gamut compression** after the chart correction (DECISIONS D49), on by default: colours
  the correction pushes outside the gamut (a channel below 0, for example dark, noisy
  water under a strong underwater correction) are pulled back smoothly instead of
  clipping, with the ACES Reference Gamut Compression. It starts just above the chart's
  most saturated colour, so the chart match is unchanged, and its limits come from the
  chart still's own pixels. In the DCTL ("Gamut Compress Off", "Gamut Threshold") and the
  preview; the app shows how much of the still is pushed outside, with and without it.
  CLI: `--no-gamut-compress`, `--gamut-threshold`.

### Fixed
- The Gain + Mixer DCTL's header described the old Saturation formula (Rec. 709 on
  linear values); it now describes the one it uses (D47).

## [0.11.0] - 2026-11-05

### Added
- **Noise-aware fitting** for the chart (DECISIONS D48): the noise in the still is measured
  on the chart's patches, and *Noise-aware* (Off / Light / Medium / Strong) trades some
  chart accuracy for less noise at mid gray. *Colour noise counts* (Low / Half / Fully)
  sets how much colour noise matters against brightness noise: Low keeps the noise out of
  brightness, for chroma-only noise reduction afterwards. Every model with a matrix or
  mixer; not TPS3D alone. CLI: `--noise`, `--noise-colour`.
- Every chart fit shows its noise at mid gray (brightness, colour, red), times the
  still's, next to what a plain white balance would give.

## [0.10.1] - 2026-11-05

### Fixed
- **Gain + Mixer**: Saturation now works as Resolve's does in a linear node (measured
  from Resolve stills, DECISIONS D47): on the square roots of the linear values, so the
  fitted Saturation value carries over to Resolve. Before, it was modelled directly on
  the linear values, and a fitted Saturation could look different in Resolve.

## [0.10.0] - 2026-11-05

### Added
- **Gain + Mixer** chart model (DECISIONS D47): your two Resolve nodes, fitted together.
  Node 1 (colour space gamma set to linear): Gain R, G, B and Saturation; node 2: the
  RGB Mixer on DI values (Preserve Luminance optional). The app shows the values to
  type into each node; Copy Values copies them; the DCTL does both. CLI: `--model nodes`.

### Changed
- The model buttons are laid out in a grid, so all six fit.

## [0.9.0] - 2026-11-05

### Added
- **RGB Mixer** chart model (DECISIONS D46): fits values for Resolve's RGB Mixer, laid
  out like its Red / Green / Blue Output sliders, with *Preserve Luminance* (each
  output's sliders add up to 1) and the node working on DI log or linear values. Copy
  Values, or export it as a DCTL. CLI: `--model mixer`, `--mixer-free`, `--mixer-linear`.
- **Adjust the chart placement** after detection: drag the four blue corner handles and
  the patches follow.

### Fixed
- The chart image can be dragged around (pan) and patches clicked to skip them again.
- Selected buttons in segmented controls are now clearly highlighted.
- Preserve neutrals no longer affects models without a matrix.
- Shorter, plainer explanations throughout the Chart view and its notes.

## [0.8.0] - 2026-10-31

### Added
- **Matrix + TPS3D** chart model (DECISIONS D45): the 3×3 matrix, then TPS3D on what it
  leaves. On the underwater chart it predicts colours between the patches better than
  the matrix alone (cross-check 6.2 vs 7.3 ΔE2000). CLI: `--model matrix-tps`.

### Changed
- **TPS3D changes colour only** (D45): its gray curve now only balances the channels,
  and the spline keeps every pixel's level, so exposure and contrast stay as shot (TPS3D
  alone always keeps the still's exposure). Grays come out exactly neutral.

## [0.7.0] - 2026-10-31

### Added
- **TPS3D model** for chart corrections (DECISIONS D44), like TPS3D Fast in the Python
  matrix app, with no colour matrix: a per-channel curve through the grays, then a
  thin-plate spline through the patches (all colours, or the 6 primaries) with TPS3D
  Fast's anchors and gray correction, so the spline never moves the neutral axis.
  Smoothing *Exact* (default), *Light* or *Normal*. The app shows a cross-check for
  TPS3D and for the matrix (each patch predicted by a fit that never saw it), so you can
  see which one does better between the patches. Exported as its own DCTL. CLI:
  `--model tps`, `--tps-primaries`, `--tps-smoothing`.

## [0.6.0] - 2026-10-30

### Added
- **Before and after in the chart view** (DECISIONS D43): *Before*, *After* or *Split*
  (drag the line) under the image. *After* is the correction exactly as the exported
  DCTL applies it, with the white balance and highlight protection settings. Show it as
  plain Rec.709 or through OpenDRT with the look chosen for the preset. *Other Still…*
  shows the correction on another still from the same camera, no chart needed (e.g. a
  shot with the sun in it).

### Fixed
- **Chart DCTL white balance** (DECISIONS D42): the 0.5.0 *White Balance* checkbox
  could come in unticked when Resolve updated the DCTL in an existing node, so the
  colour cast was no longer corrected. It is now *WB Done In Raw*, unticked by default:
  an unticked box gives the full correction, as in 0.4.0. If you use a 0.5.0 DCTL, tick
  its *White Balance* box, or export it again.

## [0.5.0] - 2026-10-29

### Added
- **White balance in the chart DCTL** (DECISIONS D42): the correction is now a white
  balance (per-channel gains in linear DWG) followed by the matrix, with a *White
  Balance* checkbox in the DCTL. On, it is the same correction as before; off, only the
  matrix runs, for footage white-balanced in the raw decode. The app shows the gains.
- **Preserve neutrals** for chart corrections (D42): the matrix after the white balance
  keeps equal R, G, B equal, like an RGB mixer whose rows sum to 1, so with the white
  balance off clipped white stays white. Costs almost nothing in accuracy. The fit shows
  the camera's gray and what equal R, G, B becomes with the white balance on and off.
- **Highlight protection** in the chart DCTL (D42): clipped channels are rebuilt towards
  the camera's own white, so a clipped sun comes out white instead of red or magenta,
  without touching bright colours that aren't clipped. The clip level is measured from
  the still (or set by hand); strength, clip level and softness are sliders in the DCTL.
  CLI: `--preserve-neutrals`, `--protect-highlights`, `--clip-di`,
  `--highlight-softness`, `--no-white-balance`.

## [0.4.0] - 2026-10-29

### Added
- **In-app updates** (DECISIONS D41): the app looks for a newer published release a few
  seconds after launch and offers *Install and Relaunch*; the download is checked against
  the app's signing key before it installs. *About → Check for Updates* checks by hand;
  the launch check can be turned off there. Releases carry the signed update files and a
  `latest.json` manifest when the signing key is set up (README, Releasing).
- **Chart matching** (DECISIONS D38–D40): find a ColorChecker Classic in a still (TIFF,
  OpenEXR, PNG, JPEG or DPX, as exported from Resolve), in any orientation and with
  perspective, sample its 24 patches, and fit a correction from the camera's chart to
  the published values (2014 or earlier edition) or to another camera's chart. Exported
  as a DWG/DI DCTL (3×3 matrix in XYZ, optionally with a per-channel tone curve) or fitted
  as an OpenDRT look preset (after the matrix by default) saved to the preset library.
  - The still's encoding is detected: linear vs log from how the neutral row follows the
    light, the gamut from the EXR header or the file name, else the gamut that goes with
    the curve; every part can be overridden.
  - Patches with a clipped channel (at the file's bottom or top code, or at a flat
    maximum) or out of order along the gray row are left out and reported; you can leave
    out more by hand, or place the chart by clicking its corner patches.
  - Exposure: matched to the target (default) or kept. Neutral locked by default.
    Restraint pulls the matrix towards a plain white balance, for footage where the
    camera barely recorded a channel.
  - CLI: `lutmatrix chart <still> [--curve … --gamut …] [--model tone] [--target hero.tif]
    [--dctl out.dctl] [--opendrt --save NAME]`.
- App: **Chart** section (⌘3). Drop or open a still; the chart is shown with every sampled
  patch numbered and marked (used, clipped, left out), zoomable with the scroll wheel;
  click patches to leave them out, or *Place by hand…* by clicking four corner patches.
  Swatches show camera · corrected · target for each patch with its error. Pop-ups for
  orientation, curve, gamut and chart edition; *Another camera* picks a hero still as the
  target. Export DCTL, Copy Matrix, and fit / save an OpenDRT preset. Dropping a still
  anywhere opens it here; chart presets show in the library with their errors.

### Changed
- Minimum Rust version 1.88 (needed by the image decoders).
- Docs, examples, tests and the dev mock no longer name the user's own LUTs or test
  stills; they use generic names (the code is unchanged).

## [0.3.0] - 2026-10-27

### Added
- Negative × print batches (DECISIONS D36): `lutmatrix batch --negative … --print …`
  stacks every negative LUT with every print LUT (as two LUT nodes in Resolve), checks
  each pairing (where 18% gray lands, clipping between the stages), matches OpenDRT to
  each pair with the usual settings, and writes `batch.csv` plus a report per pair;
  `--save` puts the fits in your preset library. Pairs are named `negative_print` from
  film stocks: the negative's stock number and pull/push from its file name, the print's
  from your `stock-names.json`.
- `.dat` LUTs (headerless tables, blue fastest) can be opened.
- App: **Batch** section. Drop or add negative, print and full LUTs (each is measured and
  sorted into its list; move or rename any), tick prints by variant, edit the stock-names table,
  check the pairs or match them all with the OpenDRT Match settings, with progress and
  Stop. Results are sortable (fitted error, gray axis, stock error, grey level, checks),
  expand to show the pair check and fit notes, save to the library in one go, and export
  as CSV. Each run is also written to `batches/` in the data folder and reloaded next
  time the app opens.
- OpenDRT Match, Neutralize gray: **White gain** mode balances the LUT's white (diffuse
  white by default, or +3 / +5 stops) to D65 with one linear gain after the LUT, like a
  Gain node, leaving the rest of the look relative to that white (DECISIONS D34). The
  result shows the gain both in linear light and as a Gain-control setting. CLI:
  `--neutral-gray white-gain [--white-stops 3]`.
- White gain never takes the signal above 1: if the gain would push any LUT output past
  1 in any channel, all three channels are scaled down together until the brightest
  reaches 1 exactly (DECISIONS D35). The result says how much, or that none was needed.
- The OpenDRT Match gray-axis chart can show the LUT as it is or after the correction
  (what the fit actually matched); the report keeps both.
- Batches take **full LUTs** (camera log → display, like `LogC34_<print>…`) too: they are
  matched on their own after the pairs, not stacked with a negative. CLI: `--full`.
- Every LUT added to a batch is **measured** to decide whether it is a negative, a print
  or a full LUT (how fast its output rises per stop through the mid-tones; DECISIONS
  D37), instead of guessing from its name. The app shows what each LUT measured as and
  warns if you move it to another list; `lutmatrix batch` takes LUTs without `-n`/`-p`/`-f`
  and sorts them the same way, and `lutmatrix inspect` prints the measured stage.
- Names that would repeat get a lowercase letter each (`FilmLoga`, `FilmLogb`) instead of
  stopping the batch.
- Naming: FilmLog 33/34 negatives are named `FilmLog`; `LogC33_`/`LogC34_` full LUTs
  `FilmLog_` + the print name; a `D55toD58` white move in a print's name adds `_D58`; a
  `negatives` table in `stock-names.json` names negatives without a stock number.
  A look code run straight into "Profile" (`<look>Profile_To_…`) is recognised.

## [0.2.0] - 2026-10-26

### Added
- Built OpenDRT DCTLs (app *Build OpenDRT DCTL…* and `lutmatrix opendrt build`) have a
  *DCI - 2.6 Power / P3-D65* Display Encoding Preset (P3-D65, 2.6 power, dark surround),
  appended after the stock ones so existing grades keep their setting. The OpenDRT port
  resolves it too (`Presets::display_encoding` 9); checked against the compiled DCTL.
- OpenDRT Match: **Neutralize gray** (Off / Middle gray / Every level, with an amount)
  removes the LUT's gray-axis cast before matching, since OpenDRT's gray is always
  neutral (DECISIONS D33). CLI: `lutmatrix opendrt fit --neutral-gray every-level
  [--neutral-amount 0.75]`.
- OpenDRT Match reports the LUT's gray axis (cast from D65 at each stop, with its
  direction), notes a visible cast, and shows a gray-axis-only error for each score. The
  app draws the cast per stop.

## [0.1.0] - 2026-10-17

### Changed
- The macOS app is ad-hoc signed (`signingIdentity: "-"`), so Apple Silicon Macs offer
  *Open Anyway* instead of reporting the app as damaged.
- The Windows NSIS installer installs per user (no admin rights).
- License: GPL-3.0-or-later (was unlicensed), to include a port of OpenDRT (GPLv3).
- D65 is now the default white mode (CLI `--white` defaults to `d65`).
- Analysis JSON writes matrices as row-major nested arrays.

### Added
- Release workflow (`.github/workflows/release.yml`, replaces `Bundle`): runs the full
  test suite; builds the universal macOS .dmg, the Windows NSIS (per-user) and MSI
  installers and the command-line tools for both; checks the .dmg contents (version,
  architectures, signature) and installs/uninstalls both Windows installers; publishes
  everything with `SHA256SUMS.txt` to a draft GitHub Release with notes from this file.
  `tools/release_notes.py` extracts the notes and checks the changelog before a release.
- README: Install (first launch of unsigned builds on macOS 15+ and Windows), building
  each installer, and Releasing.
- Desktop app (Tauri v2 + Svelte 5, `app/`): drag-and-drop or open a LUT; detected input
  and output spaces with confidence, reasons and overrides (ARRI EI, PQ peak); fit
  settings (white mode, anchor, bracket, metric, fit through a display transform,
  advanced options); live matrix, error statistics, reference comparison, before/after
  swatches per sample and exposure level, report; Export DCTL… and Copy Matrix; OpenDRT
  Match with safety checks and Save to Library; preset library (rename, export, import,
  remove, build OpenDRT DCTL); About; remembered settings; light/dark mode;
  macOS-style overlay title bar. LUT path accepted on the command line.
- CI and `tools/check.sh` type-check and build the front end; Linux CI installs WebKitGTK.
- Cargo workspace with `lutmatrix-core` (library) and `lutmatrix-cli` crates; version
  defined once in the root `Cargo.toml`.
- Project docs: `CLAUDE.md`, `DECISIONS.md`, `README.md`, the original brief.
- Colour math (f64): primaries → XYZ matrices, Bradford/CAT02 chromatic adaptation.
- Camera log spaces with published constants: ARRI LogC3 (EI 160–1600) / AWG3,
  ARRI LogC4 / AWG4, Sony S-Log3 / S-Gamut3 and S-Gamut3.Cine, RED Log3G10 / RWG,
  Canon Log 2 and Log 3 / Cinema Gamut, Panasonic V-Log / V-Gamut, Blackmagic Film
  Gen 5 / BMD WG, Fujifilm F-Log and F-Log2 / F-Gamut, DaVinci Intermediate / DWG,
  ACEScct / AP1.
- Display spaces: Rec.709, P3-D65, P3-DCI, Rec.2020 with gamma 2.2/2.4/2.6 or PQ.
- BT.2408-8 middle-gray defaults (26 cd/m² PQ; 26/203 of peak for SDR).
- colour-science fixture generator (`tools/gen_fixtures.py`) and reference tests for
  every curve, gamut matrix, CAT, PQ and DWG round trips.
- LUT reading: `.cube` (1D, 3D, Resolve shaper+3D, DOMAIN_MIN/MAX, LUT_*_INPUT_RANGE,
  TITLE, comments) and `.3dl` (Lustre/Flame, 10–16-bit). Tetrahedral (default) and
  trilinear interpolation. `.cube` writer for synthetic LUTs.
- Input/output space detection from filename, TITLE and comments with confidence
  levels and reasons; ARRI EI and PQ peak from names; gray probe (where 18% gray
  lands vs display middle gray); PQ inference from output range; diffuse-white hint
  ("DW100") for display middle gray.
- `lutmatrix inspect` CLI command (text or `--json`).
- CIELAB, CIEDE2000, ICtCp (BT.2100 PQ) and ΔE ITP (BT.2124), checked against
  colour-science and Sharma et al. (2005) test data.
- ALEXA LF / Mini LF detection keywords (LogC3 / AWG3).
- Sampling: CIELAB hue ring at middle-gray luminance (36 hues × 4 saturations by
  default) bounded by camera ∩ display gamut, optional ±N-stop bracket, anchor A
  (scene 0.18) or B (exposure where the LUT hits display middle gray), skipping of
  out-of-gamut / out-of-domain / clipped samples, exposure normalisation.
- Fitting: weighted least squares, neutral-constrained least squares, and
  Levenberg–Marquardt refinement on ΔE2000 (SDR) or ΔE ITP (HDR); preserve-LUT-white
  and D65 white modes (Bradford/CAT02 + exact neutral constraint); optional neutral lock.
- Fit report: mean/RMS/p95/max error, neutral error and Δu′v′, worst hues, exposure
  placement, contrast at gray, LUT white, and warnings for exposure-dependent colour,
  neutral drift, poor fit, many skipped samples; sRGB swatches per sample.
- `lutmatrix fit` CLI command with overrides for spaces, white mode, anchor, bracket,
  metric and neutral lock.
- Synthetic tests: matrix recovery across 10 camera/display pairs (exact and 65³),
  identity LUT → identity, P3-DCI white preserved/removed, tone-curve normalisation,
  anchor B, bracket, neutral lock, sample skipping.
- DCTL export: DaVinci Intermediate → linear DWG → `DWG_TO_XYZ` → `M_XYZ` (blended by a
  "Matrix Amount" slider) → `XYZ_TO_DWG` → DaVinci Intermediate, with a header stating
  source LUT, input/output spaces, white mode, middle gray, fit error, version and date.
- JSON and plain-text exports of M_XYZ, DWG↔XYZ, the least-squares matrix and the
  equivalent single linear-DWG matrix.
- `lutmatrix export` CLI command (writes .dctl, .json, .txt).
- DCTL tests: float32 emulation vs f64, golden file, C99/C++ compile-and-run check.
- Fit through a reference display transform (`--through <LUT>`): the matrix is fitted
  so that the DRT that follows the DCTL (a CST, OpenDRT, … exported from Resolve as a
  LUT) reproduces the source LUT, exposure matched, with a report of the gain over the
  DRT alone; the DCTL header names the reference.
- GitHub Actions CI: tests and clippy on macOS, Windows and Linux.
- OpenDRT LUT matching in Rust (`lutmatrix_core::opendrt_match`, CLI `lutmatrix opendrt
  fit`): fits every OpenDRT look parameter plus grey to a LUT, with safety checks (range,
  exposure-sweep luminance reversals with automatic brilliance freeze, smoothness vs stock
  looks).
- Local OpenDRT preset library (`lutmatrix_core::preset_store`; CLI `lutmatrix opendrt
  presets list|show|remove|import|export|path`): fits are saved per user on this machine;
  no LUT Match presets ship with the app or live in the repo.
- CI requires a C++ compiler on macOS and Linux so the OpenDRT parity test cannot skip.
- `lutmatrix opendrt build`: writes the bundled OpenDRT DCTL with presets from the local
  library as LUT Match look presets (per-preset grey only with Tonescale Preset = USE LOOK
  PRESET). The written DCTL is compiled and checked against the port in tests.
- ACES2065-1 (linear AP0) input space (`aces2065_ap0`), with detection; "709G24"-style
  names detected as gamma 2.4 / 2.2.
- `lutmatrix-opendrt` crate: a Rust port of OpenDRT v1.1.0 (Jed Smith, GPLv3) as used in
  Resolve (`OpenDRT_v1.1.0.1.dctl`, bundled): all look, tonescale, creative white and
  display encoding presets, every input gamut and transfer function, stickshift
  parameters. Bit-identical to the compiled DCTL in tests (479 configurations), plus a
  committed reference fixture for platforms without a C++ compiler.

[Unreleased]: https://github.com/tomklane/lut_to_matrix/compare/v0.10.0...HEAD
[0.10.0]: https://github.com/tomklane/lut_to_matrix/compare/v0.9.0...v0.10.0
[0.9.0]: https://github.com/tomklane/lut_to_matrix/compare/v0.8.0...v0.9.0
[0.8.0]: https://github.com/tomklane/lut_to_matrix/compare/v0.7.0...v0.8.0
[0.7.0]: https://github.com/tomklane/lut_to_matrix/compare/v0.6.0...v0.7.0
[0.6.0]: https://github.com/tomklane/lut_to_matrix/compare/v0.5.0...v0.6.0
[0.5.0]: https://github.com/tomklane/lut_to_matrix/compare/v0.4.0...v0.5.0
[0.4.0]: https://github.com/tomklane/lut_to_matrix/compare/v0.3.0...v0.4.0
[0.3.0]: https://github.com/tomklane/lut_to_matrix/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/tomklane/lut_to_matrix/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/tomklane/lut_to_matrix/releases/tag/v0.1.0
