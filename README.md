# LUT Matrix

Extract the colour transform of a camera-log → display LUT as a 3x3 matrix in linear
CIE XYZ, and export it as a DaVinci Resolve DCTL (DaVinci Wide Gamut / DaVinci
Intermediate in and out).

It also fits OpenDRT's look parameters to a LUT and keeps the results as presets on your
computer.

Version 0.1.0 · macOS 11+ (Apple Silicon and Intel) and Windows 10/11 (x64).

## Install

Download the latest release from the repository's
[Releases](https://github.com/tomklane/lut_to_matrix/releases) page:

| | File |
|---|---|
| macOS | `LUT-Matrix_<version>_macOS_universal.dmg`: open it and drag *LUT Matrix* to *Applications* |
| Windows | `LUT-Matrix_<version>_Windows_x64-setup.exe`: installs for your user account, no admin rights needed |
| Windows (machine-wide) | `LUT-Matrix_<version>_Windows_x64.msi`: installs to Program Files for all users (needs admin) |
| Command line | `lutmatrix-cli_<version>_macOS_universal.tar.gz` / `…_Windows_x64.zip` |

`SHA256SUMS.txt` on the release lists each file's checksum.

The builds aren't signed with an Apple Developer ID or a Windows code-signing certificate,
so each system asks once before the first launch:

- **macOS 15 and later:** open the app; when macOS says it can't verify it, click *Done*.
  Open *System Settings → Privacy & Security*, scroll down, click *Open Anyway* next to
  "LUT Matrix" and confirm. **macOS 14 and earlier:** right-click the app → *Open* → *Open*.
- **Windows:** if SmartScreen says "Windows protected your PC", click *More info* → *Run
  anyway*. WebView2, which the app needs, is part of Windows 10 and 11; the installer
  downloads it if it's missing.

After that the app opens normally. **Updates:** from version 0.4.0 the app updates
itself: a few seconds after launch it looks for a newer release and offers *Install and
Relaunch* (or use *About LUT Matrix → Check for Updates*). Updates are signed, and the
app checks the signature before installing. Older versions: install the new version over
the old one once. Your settings and preset library are kept either way (they live in
your user data folder, not in the app). To uninstall: drag the app to the Trash on macOS; *Settings → Apps* on Windows.

## The app

Drop a LUT on the window (or *Open LUT…*). The detected camera input and display output
appear with how sure the detection is (from the text inside the LUT if it has any, such as
`Input: Cineon Log`, its name, and where it puts gray); change them with the pop-up menus.
Cineon film log also has a *Primaries* menu: it has none of its own, and Rec.709 is what
Resolve's film looks normally get. The matrix,
its error statistics and before/after swatches of every sample update as you change
anything. *Export DCTL…* writes the DCTL plus .json and .txt matrix files; *Copy Matrix*
puts the 3×3 on the clipboard. *OpenDRT Match* fits OpenDRT to the LUT and saves the
result to your local preset library; *Batch* matches many LUTs, with the same fit settings (*Change…*
opens them there); *Presets* builds an OpenDRT DCTL from the library (and
*Select…* there removes or refits several presets at once: click, shift-click, or filter and
select all). *Refit…* fits saved presets again with a newer version of the app: see
[Refit](#refit-saved-presets). Settings
are remembered between sessions. Light and dark mode follow the system.

*Chart* matches cameras with a colour chart. Drop a still with a ColorChecker Classic
(TIFF, OpenEXR, DPX, PNG or JPEG exported from Resolve): the chart is found in any
orientation, its patches are sampled, and the still's curve and gamut are detected
(change them with the pop-ups if the still was exported in something else). Patches
with a clipped channel are left out and marked; click a patch to leave it out too, or
*Place by hand…* if the chart isn't found. The correction to the published chart, or to
another camera's chart (*Another camera*), updates as you change anything: *Export
DCTL…* writes it as a DWG/DI DCTL, and *Fit Preset* fits an OpenDRT look preset (after
the matrix by default) that you can save to the library. If clipped highlights turn a
colour (a red or magenta sun under water), turn on *Highlight protection* for the DCTL.
Tick *WB Done In Raw* in the DCTL to turn the white balance part of the correction off
for footage white-balanced in the raw decode; *Preserve neutrals* keeps the rest of the
correction from tinting white. *TPS3D* replaces the matrix with a colour-only gray
balance and thin-plate spline (exposure and contrast stay as shot); *Matrix + TPS3D* runs
it after the matrix. Compare the cross-check with the matrix's before trusting either.
*RGB Mixer* gives values to type into Resolve's RGB Mixer; *Gain + Mixer* gives Gain
and Saturation for a linear node and the RGB Mixer for the next one. Each fit shows how
much noise it adds at mid gray, measured on the chart; *Noise-aware* trades some chart
accuracy for less (set *Colour noise counts* to Low to keep the noise out of brightness,
then remove the colour noise with chroma-only noise reduction). *Gamut compression* (on by default) pulls
colours the correction pushes out of gamut back in instead of letting them clip. Drag the blue corner handles
to fine-tune where the patches are sampled. Under the
image, *Before / After / Split* shows the
correction as the DCTL applies it (plain or through OpenDRT), and *Other Still…* shows
it on another still from the same camera. Export stills as half-float
EXR when you can: 16-bit integer files can't hold the negative values that saturated
colours often have.


## Build

Requirements: Rust (stable, 1.80+), Node.js 20+. On Linux also the WebKitGTK packages
(`libwebkit2gtk-4.1-dev libgtk-3-dev librsvg2-dev libayatana-appindicator3-dev libxdo-dev`).

```sh
cd app && npm ci && cd ..
tools/check.sh                      # type-check + build the front end, clippy, all tests
cd app && npx tauri dev             # run the app with live reload
cd app && npx tauri build           # see below
cargo build --release -p lutmatrix-cli   # the command-line tool only
```

Installers, built on the platform they're for (paths are relative to the repo root):

- **macOS:** `rustup target add aarch64-apple-darwin x86_64-apple-darwin`, then
  `cd app && npx tauri build --target universal-apple-darwin --bundles app,dmg` →
  `target/universal-apple-darwin/release/bundle/dmg/LUT Matrix_<version>_universal.dmg`.
  Drop `--target …` for a build for your Mac's own architecture only. The app is ad-hoc
  signed (`signingIdentity: "-"` in `app/src-tauri/tauri.conf.json`); Xcode's command line
  tools (`xcode-select --install`) provide `codesign`.
- **Windows:** `cd app && npx tauri build --bundles nsis,msi` →
  `target\release\bundle\nsis\LUT Matrix_<version>_x64-setup.exe` and
  `target\release\bundle\msi\LUT Matrix_<version>_x64_en-US.msi`. Needs the Visual Studio
  C++ build tools; Tauri downloads NSIS and WiX itself.

## Releasing

The version lives only in the root `Cargo.toml` (`[workspace.package] version`).

1. Set the new version in `Cargo.toml`, run `cargo check` (updates `Cargo.lock`), and in
   `CHANGELOG.md` rename *Unreleased* to `## [<version>] - <date>` above a fresh, empty
   *Unreleased*. Run `tools/check.sh`, commit and push to `main`.
2. On GitHub: *Actions → Release → Run workflow*, tick *draft release*. (Or push a tag
   `v<version>`; it must match `Cargo.toml`.) The workflow runs the full test suite on
   macOS, Windows and Linux; builds the universal .dmg, the NSIS and MSI installers and
   the command-line tools; opens the .dmg and checks the app's version, architectures
   and signature; installs and uninstalls both Windows installers; and attaches
   everything with `SHA256SUMS.txt` to a **draft** release, with notes taken from the
   changelog.
3. Download and try the files from the draft (*Releases* page). Then *Edit → Publish
   release*, which creates the `v<version>` tag. Nothing is public before that, and
   installed apps are only offered the newest **published, non-pre-release** release.

**In-app updates** need the update signing key as two repository secrets (*Settings →
Secrets and variables → Actions → New repository secret*): `TAURI_SIGNING_PRIVATE_KEY`
(the whole contents of the private key file) and `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`.
The matching public key is in `app/src-tauri/tauri.conf.json` (`plugins.updater.pubkey`).
With the secrets set, the workflow also attaches the signed update files (the macOS
`.app.tar.gz`, the Windows installers' `.sig`) and `latest.json`; without them it warns
and builds as before, and installed apps won't see that release as an update. Keep the
private key safe: losing it means existing installs can't update until reinstalled by
hand, and anyone holding it could sign updates. A new key pair: `npx tauri signer
generate -w lutmatrix-updater.key` in `app/` (then put the new public key in the config).

Without the tick, the workflow only builds and checks, leaving the files as workflow
artifacts: use that for test builds. A version with a pre-release part (`0.2.0-beta.1`) is
marked as a pre-release and gets no MSI (WiX accepts only numeric pre-release versions).

`npm run dev` in `app/` runs the interface in a browser against a development mock of the
backend (fixtures in `app/dev-fixtures/`, not committed).

## Usage (CLI)

```sh
cargo run --release -p lutmatrix-cli -- inspect "path/to/My LUT.cube" [more.cube ...]
cargo run --release -p lutmatrix-cli -- inspect --json "path/to/My LUT.cube"
```

`inspect` reports the LUT format, the detected camera input and display output
(with confidence and reasons), and where 18% gray lands on the display.

```sh
lutmatrix fit "My LUT.cube"                       # detected spaces, D65 white (default)
lutmatrix fit --white preserve "My LUT.cube"      # keep the LUT's white cast in the matrix
lutmatrix fit --white preserve --lock-neutral "My LUT.cube"  # …with gray exactly the LUT's white
lutmatrix fit --input arri_log_c3_awg3 --ei 1280 --gamut rec709 --transfer 2.4 "x.cube"
lutmatrix fit --anchor display --mid-gray-nits 12.8 --bracket 0.5 "x.cube"
lutmatrix fit --json "My LUT.cube"                # full analysis incl. per-sample swatches
```

`fit` prints the least-squares and perceptually refined matrices (linear XYZ, D65),
mean/RMS/p95/max error (ΔE2000 for SDR, ΔE ITP for PQ), neutral-axis error, the
worst hues, and warnings about the LUT's tone curve.

### Fit through your display transform (recommended)

If a display transform follows the DCTL in your grade (a CST to Rec.709, OpenDRT, ACES…),
fit **through** it, otherwise the DCTL and the DRT both add rendering and the result
over-shoots. In Resolve, right-click the node(s) that follow the DCTL (on a DWG /
DaVinci Intermediate timeline) → *Generate LUT* → 65 Point Cube, then:

```sh
lutmatrix export --through "dwgdi_to_rec709G24_opendrt.cube" "My LUT.cube"
```

The report shows the error of the DRT alone vs with the matrix. Use the resulting DCTL
directly before that same transform. Options: `--through-input` (default
`da_vinci_intermediate_dwg`), `--through-gamut`, `--through-transfer` (default: the LUT's
own output).

### Match OpenDRT to a LUT

```sh
lutmatrix opendrt fit --name "LUT Match My Look" "MyLook.cube"   # fit and save to your preset library
lutmatrix opendrt fit --input arri_log_c3_awg3 --freeze brl "x.cube"
lutmatrix opendrt fit --no-tone-tint "print.cube"           # no Tone Tint: grays only get a creative white
lutmatrix opendrt presets list                               # also: show, remove, import, export, path
lutmatrix opendrt build -o OpenDRT_LUTmatch.dctl            # OpenDRT + every preset in your library
lutmatrix opendrt build --preset "LUT Match My Look" -o MyLook.dctl
```

### Match a camera to a chart

```sh
lutmatrix chart still.tif                                   # find the chart, detect the encoding, report the fit
lutmatrix chart still.tif --dctl Camera_Chart.dctl          # write the correction (DWG/DI in and out)
lutmatrix chart still.exr --curve linear --gamut xyz        # say what the still was exported in
lutmatrix chart still.tif --model tone --restraint 0.25     # add a per-channel tone curve; gentler matrix
lutmatrix chart still.tif --noise 0.8 --noise-colour 0.15   # noise-aware: less noise, mostly kept out of brightness
lutmatrix chart b_cam.tif --target a_cam.tif --dctl b_to_a.dctl   # match camera B to camera A's chart
lutmatrix chart still.tif --opendrt --save "Chart Cam B"    # also fit an OpenDRT preset (after the matrix)
lutmatrix chart still.tif --protect-highlights --dctl c.dctl # clipped areas go to white (clip measured, or --clip-di 0.68)
lutmatrix chart still.tif --preserve-neutrals --dctl c.dctl  # matrix after the white balance keeps equal RGB equal
lutmatrix chart still.tif --model tps --dctl c.dctl          # TPS3D: colour-only gray balance + thin-plate spline, no matrix
lutmatrix chart still.tif --model matrix-tps --dctl c.dctl   # the matrix, then TPS3D (colour only)
lutmatrix chart still.tif --model mixer                      # values for Resolve's RGB Mixer (Preserve Luminance)
lutmatrix chart still.tif --model nodes                      # linear node Gain + Saturation, then the RGB Mixer on DI
```

### Batch: every negative × every print, plus full LUTs

```sh
lutmatrix batch luts/* --check-only          # measure and sort each LUT, name and check the pairs
lutmatrix batch --negative negs/*.cube --print prints/*.dat --full full/*.dat --save
lutmatrix batch --print prints/*.dat          # no negatives: each print on its own
```

**Prints on their own.** Without negatives (none ticked in the app) each print is matched on
its own. It is fed the film log it expects: Cineon or ADX10 if its text or name says so, Deluxe
FilmLog if its text, name or folder says "FilmLog", else Cineon. Set it for all prints with
*Prints expect* or `--print-input cineon|adx10|film_log`, and Cineon's primaries with
`--cineon-gamut`.

Each LUT is measured to tell a negative (camera log → film log), a print (film log →
display) and a full LUT (camera log → display) apart; `-n`/`-p`/`-f` set the list
yourself. Each pair is the negative LUT followed by the print LUT; full LUTs are matched
on their own. Names come from film stocks: the negative's stock number and pull/push from
its file name (or `FilmLog`), the print's from `stock-names.json` in your data folder
(`{"looks": {"Look4": "2383v1"}, "variants": {"N": "D60"}, "flags": {"gn":
"Neutralized"}, "negatives": {"MyNeg": "5219custom"}}`). Names that would repeat get
a, b, c….

`fit` adjusts every OpenDRT v1.1.0 look parameter and the Display Grey Luminance so that
OpenDRT (DaVinci Wide Gamut / Intermediate in, the LUT's display out) reproduces the LUT. The
LUT's gray tint (warm highlights, cool shadows, a print's split tone…) is carried by the
preset's **Tone Tint**: a white balance that follows the displayed level, applied right
after Creative White. The built DCTL has a Tone Tint menu (USE LOOK PRESET, Off, every
preset's tint) and a Tone Tint Amount slider, so a LUT's tint can go on any look and
tonescale, or come off. A tint follows the displayed brightness, so it stays where the LUT has it.
**Hue Shaping** (on by default, `--no-hue-shape` to skip) follows the LUT's saturation
and hue per hue where OpenDRT's own controls can't: chroma, hue and brightness adjusted
by smooth curves around the hue circle, faded out towards neutral, for shadows and
highlights. Its limits are chosen so it can never fold colours (swap their order), reverse
hue or chroma order, or make a colour darker as exposure rises. The DCTL gets a Hue
Shaping menu (USE LOOK PRESET, Off) and an amount slider: it is fitted together with its look,
so the two are one part and it can't go on another look.
The **tonescale is fitted first**, to the LUT's grays alone: its controls come in one group at a
time, always from the same start, and are held lightly to simple settings. The look is then
fitted on top, from the average of OpenDRT's nine looks and held lightly to it, and can only
nudge the tonescale. So LUTs that nearly match get similar settings. *Smoothing* (`--reg`)
holds the look closer to that start.
**Look, tonescale and tint are interchangeable.** A LUT Match look always runs with the tonescale
it was fitted with. Another one from the Tonescale Preset menu only changes brightness: each
pixel is moved to the exposure where the look's own tonescale gives the brightness the other one
gives there, so the look keeps its hue and saturation at every brightness. The report gives the
mean error under each of the 13 stock tonescales, against what the LUT shows at that brightness.
**Film Layers** (on by default, `--no-layers` to skip) follow hue warping that changes with
exposure and saturation, which curves around the hue circle can't. Two film layers mix the
colour channels in a scale that is linear in the shadows and logarithmic above, as a print
film's dyes do; then low-order polynomials, blended smoothly over exposure, move what is
left. Grays never move. These stages can't fold colours: each film layer is one-to-one by
construction, and the polynomials are only used once a proof (interval arithmetic over every
colour, exposure and slider amount, not samples) rules folds out; the DCTL writer runs the
proof again. The whole OpenDRT is then scanned for folds with every stock tonescale, for
edges sharper than the stock looks have, for colours that darken as exposure rises, and for
noise. The look parameters are refitted with them, so a preset with Hue Shaping set to Off
follows its LUT less closely than one fitted with `--no-hue-shape`.
**TPS3D** (off by default, `--tps` to add) is a thin-plate spline on top: closer still, but
heavy to render, and its folds are ruled out by scanning, not by proof. Try it when a match
isn't close enough. All parts share the DCTL's Hue Shaping menu and amount slider. One DCTL
holds up to 128 presets with film layers, or 46 with film layers and TPS3D.

The **Noise** setting compares how much camera noise the fit and the LUT each give every
low-chroma colour (3,000 colours, −6 to +2 stops), and the report shows the result:
- *Off*: closest match.
- *Balanced* (default) and *Quieter*: keep Hue Shaping from adding noise; typical noise
  about the LUT's, or a little under (`--hue-shape-noise 1` / `2`).
- *At most +20%*, *At most +10%*, *No more than the LUT*: no colour gets more brightness
  noise than that, against the LUT (`--noise-cap 1.2` / `1.1` / `1.0`). These cost match
  (on a print LUT: mean ΔE2000 0.92 / 1.08 / 1.52 against 0.78) and take two to three times as long;
  they work with Hue Shaping off too.

Presets are named as the batch names a full LUT (your stock names, e.g.
`FilmLog_2393v2`), else after the LUT file; the name can be changed before saving.
The report compares the stock Standard look, the best unmodified preset and the fit, and
runs safety checks (output range, luminance never falling as exposure rises, smoothness,
no folds, on the LUT's own display and in HDR at 1000 nits; Rec.709 is checked too). Presets
fitted to SDR LUTs can be used in HDR and the other way round. A **fold** is a place where neighbouring colours swap order, which shows as an
edge in a smooth gradient; any the fit leaves are refitted away (`--no-fold-guard` to skip).

**The LUT's white is kept.** A LUT whose white is D60 (or D55, or anything else) gives a preset
with that white; nothing is normalized to D65. The report shows both whites, and warns when a
LUT named for one white measures as another, which usually means the output display is set
wrong. Outputs are Rec.709, P3-D65, P3-D60, P3-DCI and Rec.2020.

**Trying settings.** Matching the same LUT again with another setting only redoes the steps that
setting changes: another noise level keeps the look values, adding TPS3D keeps everything
else, and going back to settings already tried is immediate. This lasts until the app closes.

**Presets are yours and stay on your machine.** The app ships no LUT Match presets; each
fit is saved as a JSON file in your preset library (`lutmatrix opendrt presets path`):
`~/Library/Application Support/LUT Matrix/opendrt-presets/` on macOS,
`%APPDATA%\LUT Matrix\opendrt-presets\` on Windows (`--store DIR` or the
`LUTMATRIX_DATA_DIR` environment variable to use another folder). `presets import` /
`export` move them between machines.

`build` writes the bundled OpenDRT v1.1.0.1 with the stock presets unchanged and your
presets appended to the Look Preset menu. Each LUT Match preset carries its own
middle-gray level, used only with *Tonescale Preset = USE LOOK PRESET*; with any stock
tonescale every look has the exposure of the *Display Grey Luminance* slider. Each
preset's tonescale is also appended to the *Tonescale Preset* menu, under the preset's
name, with its middle-gray level: a LUT's tone curve can go on any look (stock or
another LUT's), and a LUT's look on any tonescale. OpenDRT's own looks work exactly as in
stock OpenDRT, where the tonescale does affect colour. It also adds
a *DCI - 2.6 Power / P3-D65* Display Encoding Preset (P3-D65 primaries and white, 2.6
power, dark surround) at the end of that menu. Install it like any DCTL; use DaVinci
Wide Gamut / Intermediate in.

#### Refit saved presets

```sh
lutmatrix opendrt refit --folder ~/LUTs             # compare old and new; nothing is saved
lutmatrix opendrt refit --folder ~/LUTs --replace   # or --copy to keep both
```

Fits presets again from the LUTs they were made from, and measures the old and the new fit the same
way. Presets remember where their LUTs are; for older ones, or LUTs that have moved, the folders
you give are searched by file name, and the LUT's grays are compared with the preset's report
to be sure it is the same one. Replacing keeps the preset's name and its place in the DCTL's
menus (grades store the position), and keeps the old preset in `opendrt-presets-replaced` beside the library.
In the app: *Presets → Refit…*.

### Export a DCTL

```sh
lutmatrix export "My LUT.cube"                 # writes My_LUT_MXYZ.dctl/.json/.txt next to the LUT
lutmatrix export -o ~/Desktop --white preserve "My LUT.cube"
```

The `.dctl` takes **DaVinci Wide Gamut / DaVinci Intermediate** in and out:
DI → linear DWG → XYZ (`DWG_TO_XYZ`) → `M_XYZ` → linear DWG (`XYZ_TO_DWG`) → DI.
A **Matrix Amount** slider (0–1) blends between no change and the full matrix, in XYZ.
The `.json` and `.txt` files hold the same matrices (plus the least-squares matrix and
the equivalent single linear-DWG matrix) for other tools.

**Install in Resolve:** Project Settings → Color Management → Lookup Tables →
*Open LUT Folder*, copy the `.dctl` there, then *Update Lists*. Apply it with the
**DCTL** ResolveFX (or as a node LUT) on a node where the image is DWG / DaVinci
Intermediate, before your output transform. Works with CUDA, OpenCL and Metal.

Input ids: `arri_log_c3_awg3`, `arri_log_c4_awg4`, `sony_s_log3_s_gamut3`,
`sony_s_log3_s_gamut3_cine`, `red_log3_g10_rwg`, `canon_log2_cinema_gamut`,
`canon_log3_cinema_gamut`, `panasonic_v_log_v_gamut`, `bmd_film_gen5`,
`fuji_f_log_f_gamut`, `fuji_f_log2_f_gamut`, `da_vinci_intermediate_dwg`, `aces_cct_ap1`,
`aces2065_ap0` (linear ACES2065-1), `cineon_film_log` (with `--cineon-gamut rec709`, `p3_d65`,
`rec2020`, `da_vinci_wide_gamut` or `arri_wide_gamut3`), `adx10`.

## Tests

```sh
cargo test --workspace
# also parse a folder of your own LUTs (they are never committed):
LUTMATRIX_SAMPLE_LUTS="/path/to/luts" cargo test --workspace
```

Reference values come from colour-science; regenerate with
`python3 tools/gen_fixtures.py` (requires `pip install colour-science`).

## License

GPL-3.0-or-later (see `LICENSE` and `NOTICE`). The app includes a Rust port of
[OpenDRT](https://github.com/jedypod/open-display-transform) by Jed Smith (GPLv3).

