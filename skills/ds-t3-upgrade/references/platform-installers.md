# Platform Installers & Release Verification

Reference for `ds-t3-upgrade`. All paths are resolved dynamically at runtime — never hardcode user home directories.

## 1. Release Discovery (`pingdotgg/t3code`)

Each T3 Code installation stores its update channel in `app-update.yml`:
- **macOS:** `/Applications/T3 Code (Nightly).app/Contents/Resources/app-update.yml` (or `/Applications/T3 Code.app/...` for stable)
- **Windows:** `$env:LOCALAPPDATA\Programs\t3code\resources\app-update.yml`

Fields to read: `owner` (`pingdotgg`), `repo` (`t3code`), `channel` (`nightly` or `latest`), `releaseType` (`prerelease` or `release`).

### Fetching latest release metadata

Query the GitHub Releases API:
```sh
curl -fsSL "https://api.github.com/repos/pingdotgg/t3code/releases?per_page=10"
```
Select the newest release matching the installed channel:
- **Nightly:** first release where `prerelease == true` and `tag_name` contains `-nightly.` (version = `tag_name` stripped of leading `v`).
- **Stable:** first release where `prerelease == false` and `draft == false`.

Always download `SHA256SUMS` from the same release and verify the chosen asset's SHA-256 digest before touching the installed app.

### Asset naming by OS & architecture

For version `<VER>` (e.g. `0.1.19-nightly.20261230.7005`):
- **macOS Apple Silicon (`arm64`):** `T3-Code-<VER>-arm64.zip`
- **macOS Intel (`x86_64`):** `T3-Code-<VER>-x64.zip`
- **Windows x64 (`AMD64`):** `T3-Code-<VER>-x64.exe`
- **Windows ARM64 (`ARM64`):** `T3-Code-<VER>-arm64.exe`
- **Linux x64 / arm64:** `T3-Code-Nightly-x86_64.AppImage` / `T3-Code-Nightly-arm64.AppImage` (or `.deb` if installed via apt/dpkg)

## 2. macOS Upgrade Procedure

### Read installed version
```sh
defaults read "/Applications/T3 Code (Nightly).app/Contents/Info.plist" CFBundleShortVersionString
```
(Substitute `/Applications/T3 Code.app` when channel is stable.)

### Detached swap + rollback
After downloading `T3-Code-<VER>-<arch>.zip` and `SHA256SUMS` into a temp folder and passing Gate 2, run `scripts/upgrade-macos.sh` detached:
```sh
nohup sh "<skill-dir>/scripts/upgrade-macos.sh" \
  --zip "<tmp>/T3-Code-<VER>-<arch>.zip" \
  --sha256 "<expected-sha256>" \
  --app "/Applications/T3 Code (Nightly).app" \
  --delay 4 \
  </dev/null >/tmp/ds-t3-upgrade.log 2>&1 &
```

What `upgrade-macos.sh` guarantees:
1. Verifies SHA-256 of the ZIP before touching `/Applications`.
2. Extracts into a temp staging directory and validates the extracted `.app` bundle exists and has a valid `Info.plist`.
3. Sleeps `--delay` seconds so the calling agent turn finishes cleanly.
4. Gracefully quits the running app (`osascript`), waits up to 15s for exit (falls back to `pkill -TERM`).
5. Moves the existing `.app` to a timestamped backup in `/tmp`, moves the new `.app` into place, strips quarantine (`xattr -dr com.apple.quarantine`), and launches via `open -a`.
6. Verifies the process is running within 15s; if not, restores the backup `.app` and relaunches it.

## 3. Windows Upgrade Procedure (Per-User NSIS)

### Read installed version and install type
```powershell
$exe = Join-Path $env:LOCALAPPDATA "Programs\t3code\T3 Code (Nightly).exe"
$ver = (Get-Item $exe).VersionInfo.ProductVersion
$arch = if ($env:PROCESSOR_ARCHITECTURE -eq "ARM64") { "arm64" } else { "x64" }
```
Check exact package version from `package.json` inside resources or the uninstall registry key under `HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\*` (`DisplayName -like "T3 Code*"`) to get the full nightly string (e.g. `0.1.19-nightly.20261229.6965`), because PE `ProductVersion` truncates the `-nightly.*` suffix.

Confirm it is a per-user install (`HKCU\...` uninstall key, installed under `%LOCALAPPDATA%\Programs\t3code`). If it is a per-machine install under `Program Files` requiring UAC elevation, do not attempt silent elevation — report that interactive admin approval is required.

### Detached silent NSIS install + relaunch
After downloading `T3-Code-<VER>-<arch>.exe`, verifying its SHA-256 against `SHA256SUMS` via `Get-FileHash -Algorithm SHA256`, and passing Gate 2, write a detached PowerShell runner to `$env:TEMP\ds-t3-upgrade-run.ps1` and launch it hidden:

```powershell
$script = @"
Start-Sleep -Seconds 4
`$log = Join-Path `$env:TEMP 'ds-t3-upgrade.log'
"=== `$(Get-Date -Format o) starting upgrade to <VER> ===" | Out-File `$log -Append
`$p = Start-Process -FilePath '<DOWNLOADED_EXE>' -ArgumentList '/S' -Wait -PassThru
"installer exit: `$(`$p.ExitCode)" | Out-File `$log -Append
Start-Sleep -Seconds 3
`$exe = Join-Path `$env:LOCALAPPDATA 'Programs\t3code\T3 Code (Nightly).exe'
if (-not (Get-Process -Name 'T3 Code (Nightly)' -ErrorAction SilentlyContinue)) {
  Start-Process -FilePath `$exe
  "relaunched `$exe" | Out-File `$log -Append
}
Remove-Item -Force '<DOWNLOADED_EXE>' -ErrorAction SilentlyContinue
"@
$runner = Join-Path $env:TEMP "ds-t3-upgrade-run.ps1"
Set-Content -Path $runner -Value $script -Encoding UTF8
Start-Process powershell.exe -ArgumentList "-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File `"$runner`"" -WindowStyle Hidden
```

Notes:
- Electron-builder per-user NSIS installers (`/S`) cleanly close the running app, replace files under `%LOCALAPPDATA%\Programs\t3code`, and relaunch automatically; the fallback `Get-Process` check ensures T3 Code is running even if the installer skips auto-launch.
- After launching the detached runner on a remote Windows machine, wait from the coordinator machine until `t3_environment_links` shows the machine back `reachable` (up to 120s), then verify the new version.

## 4. Linux Upgrade Procedure

- **AppImage:** verify SHA-256, back up current AppImage to `<path>.bak`, atomically replace with `mv` + `chmod +x`, restart via the user's systemd user unit or detached `nohup`, restore `.bak` if launch fails.
- **`.deb`:** requires `sudo`; if `sudo -n true` fails, abort rather than hanging on a password prompt.
