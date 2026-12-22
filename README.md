# Neon

Neon sets up mpv for Windows, Linux and macOS. It pairs signs with captions for dubbed anime, adjusts rendering to the hardware and retries interrupted direct streams.

**Windows x64** includes the player and playback tools. **Linux x64** and **macOS** use your installed mpv 0.42+ and FFmpeg.

## Install

### Windows (PowerShell)

```powershell
irm https://raw.githubusercontent.com/EithonX/mpv-neon/main/scripts/install.ps1 | iex
```

For the beta channel:

```powershell
$env:NEON_CHANNEL = "beta"; irm https://raw.githubusercontent.com/EithonX/mpv-neon/main/scripts/install.ps1 | iex
```

### Linux and macOS

```bash
curl -fsSL https://raw.githubusercontent.com/EithonX/mpv-neon/main/scripts/install.sh | bash
```

On Unix, install mpv 0.42+ and FFmpeg first. Install yt-dlp and Deno for online playback. The Windows installer adds the installation directory to your user `PATH` automatically, and the Unix installer places `neon` in `~/.local/bin`.

Press **Enter** for the recommended setup, **L** for local chapters or **C** to choose languages, dual subtitles, history and controls. Use **Q** to cancel before installation. Set `NEON_REDUCED_MOTION=1` for plain progress output. Unix beta installation needs Python 3.

The installer checks the downloaded archive against the release checksum. Running the bootstrap script trusts the repository and publisher. A checksum from the same release detects corruption but cannot establish publisher identity independently.

Neon starts with a hardware estimate. Run `neon calibrate` for a visible GPU test, or set `NEON_CALIBRATE=1` before installation to request that test during setup. Keep the test window visible. Cancel with Esc to keep the previous tier.

The Windows runtime source must publish a SHA-256 digest for each selected binary. On Unix these programs remain under your system package manager. Subtitle extraction accepts up to 8 MiB and has a 45-second FFmpeg deadline. Clip exports have a 180-second deadline and refuse to overwrite existing files.

## Updates and support

Run `neon check` to check the active channel and `neon update` to install. For installs with a recorded release digest, opening Neon without media starts a background check when its 24-hour cache expires. A later launch shows an available update on the idle screen. Private and safe mode skip checks. Set `NEON_UPDATE_CHECK=0`, `NEON_OFFLINE=1` or `NEON_METERED=1` to suppress automatic checks. The offline flag also hides online subtitle search.

Use `neon doctor --share` for an issue report. It prints a local JSON summary with check names, outcomes, platform and basic hardware information. It sends nothing. Review ordinary doctor output before sharing it because it includes paths and diagnostic text.

Set `NEON_LANGUAGE` to `es` (Spanish), `bn` (Bengali) or `hi` (Hindi) for translated menus, skip prompts and signal labels. English remains the fallback. This choice is independent of audio and subtitle languages.

## Playback

Right-click to open the player menu. **Tools > Session** shows requested and applied modes, filter status and failed writes. A timed pass indicates that the renderer reported work for the selected shader.

Use `neon config preview` to inspect active settings and `neon config undo` to review your last CLI edit. Disk buffering and online previews are experimental and require opt-in.

## Documentation

- [Player guide](docs/guide.md) for shortcuts, subtitles, configuration and calibration.
- [DESIGN.md](DESIGN.md): Palette, typography, and overlay behavior.
- [ARCHITECTURE.md](ARCHITECTURE.md): Crate layout, mpv C-plugin ABI, governor state machine, and CI workflows.
- [CONTRIBUTING.md](CONTRIBUTING.md): Local checks and coding standards.
- [SECURITY.md](SECURITY.md): Asset verification and vulnerability reporting.

## License

GNU General Public License v3.0. See [LICENSE](LICENSE).
