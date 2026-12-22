# FramePulse

A read-only performance checker for Windows gaming PCs, written in Rust.

- Hardware and Windows settings scan, with plain-language findings
- Live CPU, GPU, memory and disk graphs
- Automatic game detection (no hooks, no injection, no handles to the game process)
- Session analysis with a timeline of heat, memory and processor limits
- Frame timing and stutter detection through [PresentMon](https://github.com/GameTechDev/PresentMon) (admin mode)
- BIOS update checklist
- Upgrade suggestions by part (PSU, graphics card, processor, motherboard, RAM), each comparable with yours
- Published per-card frame rates for several games, a power supply check, and light and dark themes
- Live US graphics card and RAM prices on request
  (prices: [TechFuel HQ](https://techfuelhq.com/data/gpu-price-index/), CC BY 4.0; flags: [flagcdn.com](https://flagcdn.com);
  game figures are quoted from the outlets named on screen)
- Reports, saved only when you click **SAVE REPORT**

FramePulse does not change your PC's settings and uploads none of your data. It goes online only when you click
**CHECK UPDATES** (to ask GitHub for the newest release), **INSTALL UPDATE** and **GET LATEST PRICES** (to GitHub and techfuelhq.com). The price
and benchmark buttons open a search in your browser, with the part, game and country in it. It saves your
"mark as intentional" choices in `%LOCALAPPDATA%\FramePulse`, and reports in `Documents\FramePulse Reports`.

Live GPU data and throttle detection need an NVIDIA card.

## Download

From the [releases page](https://github.com/m1yamotomus4shi/FramePulse/releases), take either:

- **Portable:** `FramePulse-Portable-<version>.zip`. Unzip it and run `FramePulse.exe`. Keep the folders next to it.
- **Installer:** `FramePulse-Setup-<version>.exe`. Adds a Start menu entry and can update itself.

Both keep settings and reports in your user folders, as described above.

## Build

1. Install [Rust](https://rustup.rs) (MSVC toolchain).
2. Download `PresentMon-2.6.1-x64.exe` from the
   [PresentMon 2.6.1 release](https://github.com/GameTechDev/PresentMon/releases/tag/v2.6.1) into `tools\`.
3. Run `cargo run`.

To build the installer, install [Inno Setup 6](https://jrsoftware.org/isinfo.php) for the current user
and run `package.cmd`. The installer appears in `dist\`.

To publish an update: raise `version` in `Cargo.toml`, run `package.cmd`, and attach the installer to a GitHub
release tagged `v<version>` that is not marked as a pre-release. Keep two-factor authentication on: whoever can
publish a release can update every install.

Releases are not code-signed, so Windows may warn about an unknown publisher.

## License

FramePulse is free software under the GNU General Public License, version 3 or (at your option) any later
version. It comes with no warranty. See [LICENSE](LICENSE).

The speed **estimates** for cards without benchmarks (`assets/data/estimates.tsv`) are
[FrameScope's](https://frame-scope.com/en/gpu-hierarchy) editorial figures. FrameScope states no reuse terms;
the file is not covered by FramePulse's licence.

**Exception:** the part database in `assets/opendb` (shipped as the `opendb` folder) is adapted from
[BuildCores OpenDB](https://github.com/buildcores/buildcores-open-db) and is under
[CC BY-NC-SA 4.0](assets/opendb/LICENSE.txt): no commercial use without BuildCores' permission.

## Third-party software

Licence texts are in [`licenses/`](licenses). After changing dependencies, run `python scripts/licenses.py`.
