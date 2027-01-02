# VISE Studio

VISE Studio **1.4.0** is a Tauri v2 desktop workbench for GTA VI build **1.0.2.1**. Select the game folder to index RPF9 archives and texture pools. Use the Runner selector in the top bar to choose the VISE installation that receives staged packages, diagnostics, `vise.log` streaming, and DevBridge commands.

## Workspaces

| Workspace | What you can do |
| --- | --- |
| Home | Open a workspace, jump to a featured model or a texture pool, or open a local `.glb` or `.obj`. |
| Models | Browse named weapons and peds or raw drawables. Inspect materials and bones, preview PNG texture replacements, export GLB, and stage model replacements. |
| Vehicles | Find vehicles by name and class, preview attached parts and bone sockets, edit linked configs, and fit a replacement mesh against its donor with Ghost-Fit. Open this workbench from Home, Models, or the command palette. |
| Animations | Explore MoVE v19 state machines and ZCD clips, simulate transitions, and author keyframed poses in the 3D FK Pose Studio. Export Luau or stage non-replacing `.mrf` and `.zcd` add-ons. |
| Textures | Browse `.ttpf` pools by key or DXGI format, inspect mip levels and channels, export PNGs, and stage DGTEX replacements. |
| Archives | Drill into nested RPF9 archives with cached indexed search (multi-token & 64-bit hash queries), live category counts, column sorting, keyboard navigation (`/` search, arrows, `Enter`, `Backspace`), quick VFS path copy, texture dictionary viewer, Visual/XML config editor, Hex viewer, and interactive `.zmap` placement map. |
| Add-ons | Author custom weapons, body props (`.like`/`.needs`), TimeCycle presets, **VISE 1.4 `.modshop.json` kits & `items[]` catalogue clones** with raw JSON validator, **per-language `labels/<language>.json` text labels** (all 13 GTA VI languages, live JOAAT32 & byte-cap checks), and **VFS Override Path Helper** (stream, `.dgtex`, audio `.awc`/`.rel`, virtual mounts, byte ranges). |
| Staged Mod | Edit package metadata (`name`, `version`, `author`, `load_order`), inspect the live **VISE 1.4 Pre-Flight Validator** (512 MiB core / 2 GiB asset tier / 512 scripts / 64 KiB manifest / 64 modshop caps + sidecar & label cross-checks), preview `vise.mod.json`, install to the selected Runner, export a validated mod ZIP, or validate installed Runner packages. |

## Packaging, Diagnostics, and DevBridge

**Install & Push Live** validates and writes a VISE package to `<runner>/packages/<id>/` with its generated `vise.mod.json` manifest (including explicit `modshop` entries and `load_order`) and staged assets, labels, or scripts. When DevBridge is live, Studio also requests a script reload. **Export Mod ZIP** writes the same validated package layout under `<id>/` in a ZIP.

The top-bar **DevBridge** button checks the selected Runner's connection (`127.0.0.1:19660` default). Open **Console** for:
- **Studio Log** — desktop workbench activity log.
- **`vise.log`** — real-time on-disk log viewer with level/subsystem/text filtering, error & warning counters, live auto-tail, and one-click file reveal.
- **Diagnostics** — pre-launch runner checks (`vise.ini` DevBridge config, `vise-vfs.asi` / `vise-textures.asi` / `texswap.asi` conflict detection, installed package validation, total scripts vs 512 cap, and recent `vise.log` health).
- **Game Logs, Perf, Luau REPL, and Hot-Reload & VFS Rescan** — live DevBridge companion tools.

## Shortcuts and viewport controls

| Input | Action |
| --- | --- |
| Ctrl+K | Open or close the command palette. Use arrow keys to select a result, Enter to run it, or Esc to dismiss. |
| `/` or `Ctrl+F` in Archives | Focus archive search (supports multi-token and `0x` 64-bit hash queries). `ArrowUp`/`ArrowDown` move rows, `Enter` opens, `Backspace` goes to parent archive. |
| F in the focused model viewport | Frame the model or isolated part. |
| Left drag, right drag or Shift+drag, wheel | Orbit, pan, and zoom in the model viewport. |
| Delete or Backspace in the MoVE graph | Delete the current graph selection. |

## Build and preview

The desktop window defaults to 1440×860 with a 1280×720 minimum. The Tauri build copies the frontend from `web/` into its embedded assets directory. Serve `web/` over HTTP and open `/?demo=1` to use synthetic browser fixtures. Preview actions simulate staging and packaging.

```powershell
$env:CHROME_PATH = 'C:\Program Files\Google\Chrome\Application\chrome.exe'
node tools/vise-studio/web/boot-smoke.mjs
$env:CARGO_TARGET_DIR = 'D:\Temp\vise-studio-target'
cargo test --manifest-path tools/vise-studio/Cargo.toml --workspace
cargo build --manifest-path tools/vise-studio/Cargo.toml -p vise-studio --release
& "$env:CARGO_TARGET_DIR\release\VISE-Studio.exe" --version
& "$env:CARGO_TARGET_DIR\release\VISE-Studio.exe" --self-test
```

The browser smoke suite captures screenshots at 1280×720 and 1600×900 under `web/artifacts/`. The desktop self-test exercises native worker round trips without starting the GUI.
