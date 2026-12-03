<div align="center">
<img src="assets/DivineLabs.svg" width="72" height="72" alt="DivineLabs">
<h1>DivineLabs Installer</h1>
<p><strong>Your app. Your branding. One config.</strong></p>
<p>An installation engine, reusable UI and ready-made templates.<br>Rust + egui · Open source · MIT</p>

[![Build](https://github.com/TheDivineLabs/DivineLabs_Installer/actions/workflows/build.yml/badge.svg)](https://github.com/TheDivineLabs/DivineLabs_Installer/actions/workflows/build.yml)
[![Version](https://img.shields.io/github/v/release/TheDivineLabs/DivineLabs_Installer?include_prereleases&color=6658e8)](https://github.com/TheDivineLabs/DivineLabs_Installer/releases)
[![License: MIT](https://img.shields.io/badge/license-MIT-6658e8)](LICENSE)

[Website](https://thedivinelabs.github.io/installer/) · [Rust SDK builds](https://github.com/TheDivineLabs/DivineLabs_Installer/actions/workflows/build.yml) · [Configuration](docs/configuration.md) · [GitHub Action](docs/github-actions.md) · [Issues](https://github.com/TheDivineLabs/DivineLabs_Installer/issues/new/choose)

**English** · [Русский](README.ru.md) · [Deutsch](docs/i18n/README.de.md) · [Español](docs/i18n/README.es.md) · [简体中文](docs/i18n/README.zh-CN.md)
</div>

![Installer welcome, rendered from the application](docs/images/welcome.png)

<details><summary>Dark theme</summary>

![Installer dark theme](docs/images/welcome-dark.png)

</details>

Package your existing application without integrating another SDK into its code.
Change name, payload, entry point, cover, icon and license in JSON; the same UI handles setup,
updates and removal. The interface follows DivineLabs Idle Slayer's maintenance design.
No game artwork is bundled.

- **Six SDK targets:** Windows, macOS and Linux on x64 and ARM64. Each Rust target is verified by its native build and smoke job.
- **No .NET or WebView installation** on destination machines. Native OS/graphics dependencies still apply.
- **Owned-file transactions:** SHA-256 checks, rollback, interrupted-process recovery and retained user data.
- **Developer tools:** native CLI, editor schema, runnable example and GitHub Action without a .NET toolchain.
- **Interface:** English/Russian, light/dark themes, matching setup and uninstall pages.

Documentation is available in five languages; the interface currently supports **English and Russian**.
The 0.3 SDK branch uses Rust for the CLI, desktop wizard and installation engine. Published 0.2.x builds and Avalonia embedding retain their original release links.

## Choose your integration

| Use case | Start here |
|---|---|
| Build an installer from JSON | [Native SDK and three-command quick start](#download) |
| Integrate installation into another Rust application | Native library with default features disabled. See the interface in rust/transaction.rs. |
| Maintain an existing Avalonia host | [0.2.x embedding guide](docs/embedding.md) and [released .nupkg libraries](https://github.com/TheDivineLabs/DivineLabs_Installer/releases/tag/v0.2.5) |

The Rust SDK exposes package validation, extraction and transactions independently of the desktop UI.

## Download

Download the build artifact for your platform and extract the SDK with `runtime/` next to **DivineLabs Pack** (`divinelabs-pack`). The Rust SDK also ships `divinepack` as a compatibility alias. [Rust SDK builds](https://github.com/TheDivineLabs/DivineLabs_Installer/actions/workflows/build.yml)

The published 0.2.x SDKs use `divinepack` for the same commands.

| Platform | x64 | ARM64 |
|---|---|---|
| Windows | [SDK ZIP](https://github.com/TheDivineLabs/DivineLabs_Installer/releases/download/v0.2.1/DivineLabs-Installer-win-x64.zip) | [SDK ZIP](https://github.com/TheDivineLabs/DivineLabs_Installer/releases/download/v0.2.1/DivineLabs-Installer-win-arm64.zip) |
| macOS | [SDK TAR.GZ](https://github.com/TheDivineLabs/DivineLabs_Installer/releases/download/v0.2.1/DivineLabs-Installer-osx-x64.tar.gz) | [SDK TAR.GZ](https://github.com/TheDivineLabs/DivineLabs_Installer/releases/download/v0.2.1/DivineLabs-Installer-osx-arm64.tar.gz) |
| Linux | [SDK TAR.GZ](https://github.com/TheDivineLabs/DivineLabs_Installer/releases/download/v0.2.1/DivineLabs-Installer-linux-x64.tar.gz) | [SDK TAR.GZ](https://github.com/TheDivineLabs/DivineLabs_Installer/releases/download/v0.2.1/DivineLabs-Installer-linux-arm64.tar.gz) |

[Release notes and SHA256SUMS.txt](https://github.com/TheDivineLabs/DivineLabs_Installer/releases/tag/v0.2.1).
SDK archives contain the builder; generated installer archives are separate output.

## First installer in three commands

```sh
./divinelabs-pack init --dir my-installer
./divinelabs-pack validate --config my-installer/installer.json
./divinelabs-pack build --config my-installer/installer.json --runtime linux-x64 --output my-output
```

This creates a working demo. In PowerShell use `.\divinelabs-pack.exe` and `--runtime win-x64`;
on macOS choose `osx-arm64` or `osx-x64`. Then replace demo files in `application/` and edit
`installer.json`. Config-only packaging needs no C#, Avalonia or .NET SDK. In-process embedding uses .NET 10 libraries.

[Runnable example](examples/hello/installer.json) · [Config reference](docs/configuration.md) · [Troubleshooting](docs/troubleshooting.md)

## Ship from GitHub Actions

```yaml
- uses: TheDivineLabs/DivineLabs_Installer@main
  id: installer
  with:
    config: installer.json
    runtime: win-x64
    sdk-version: v0.2.1
- uses: actions/upload-artifact@v4
  with:
    name: installer
    path: ${{ steps.installer.outputs.archive }}
```

Run after your application's build on a matching runner. Downloads are checked against release checksums.
For reproducible production workflows pin actions to reviewed commit SHAs.
[Copyable workflow](examples/github-actions/build-installer.yml) · [Inputs and runner matrix](docs/github-actions.md)

## Output and integration

| Platform | Output | Default installed location |
|---|---|---|
| Windows | ZIP: native setup EXE, libraries and `.dlpack` payload | `%LOCALAPPDATA%/Programs/<publisher>/<name>` |
| macOS | ZIP containing installer `.app` | `~/Applications/<publisher>/<name>` |
| Linux | TAR.GZ: native setup, libraries and payload | `$XDG_DATA_HOME/<publisher>/<name>` or `~/.local/share/<publisher>/<name>` |

Extract the archive before launching. Keep the native libraries next to the executable.
This version creates **native installer bundles**, not single self-extracting EXEs, MSI,
signed PKG, DEB or RPM packages. Per-product PE resources/macOS bundle icons are not yet
generated; the executable retains DivineLabs identity and UI branding comes from config.

Windows: Installed Apps registration and optional desktop/Start-menu shortcuts. Shortcuts
use the Windows Shell API. Linux: applications-menu entry,
uninstall action and optional desktop launcher (desktop environments may require user trust).
macOS: user Applications installation; no Dock/desktop shortcut generation in this version.

Maintenance runtime: `.divinelabs-installer/runtime/DivineLabs.Installer` (`.exe` on Windows).
Run it with `--uninstall --dir PATH`. It relocates itself before removing its installed files.
The application payload is **not** duplicated into the maintenance runtime.

## Automation

```sh
divinelabs-pack pack --config installer.json --runtime linux-x64 --output application.dlpack
divinelabs-pack inspect --package application.dlpack
divinelabs-pack install --package application.dlpack --dir ./test-app --no-integrations
divinelabs-pack uninstall --dir ./test-app
divinelabs-pack uninstall --dir ./test-app --remove-data
```

For GUI maintenance after CLI installation, supply `--runtime-dir` on `install`.
Native setup supports `--silent --dir PATH --no-integrations` and `--uninstall --silent --dir PATH`.
Exit codes: **0** completed, **2** failed, **3** cancelled where cancellation is exposed.
Integration failures are warnings after the file transaction. Silent mode never launches the app.

## Engine behavior

- Streaming archives, SHA-256 and size checks before application-file replacement.
- Stable ownership, refusal to replace foreign files, removal of obsolete owned files on update.
- Journaled file changes, rollback on failure/cancellation, restart recovery after process interruption.
- User data retained by default; retained ownership supports reinstalling later.
- Traversal, duplicate paths, reserved state and symlink/reparse targets are rejected.
- Per-user installation without elevation; no service, driver or system-package installation.

Checksums detect corruption; they **do not authenticate publishers**. Distributors sign their
own platform artifacts. This release has no trusted online update feed or automatic update
delivery. Packages containing symlinks, including some macOS framework bundles, are rejected.
Process-interruption recovery is tested; power-loss durability and hostile concurrent filesystem
mutation are not claimed. The toolkit is a starting release, not production acceptance for
arbitrary applications or every Linux distribution.

## Build and verify

Use stable Rust 1.89 or newer and the native linker for the target platform. The desktop
wizard uses the platform's graphics stack. Linux additionally needs GL, X11 or Wayland
and a desktop file-picker portal.

```sh
cargo +stable test --locked --no-default-features --lib
pwsh ./scripts/publish.ps1 -Runtime linux-x64 -Output ./artifacts/sdk-linux-x64
pwsh ./scripts/smoke-native.ps1 -Sdk ./artifacts/sdk-linux-x64
```

The Rust developer tools accept the portable package and receipt schema used by released
0.2.x installers. SDK metadata distinguishes the native Rust runtime from Native AOT.

CI covers six OS/CPU targets: contracts, Native AOT SDK publication, configuration-driven
bundle construction, installation and the **installed** uninstaller, including data retention.
Windows renders setup and uninstall pages in both themes/languages without opening a desktop window.

`Core` exposes the public engine; `Platforms` provides OS integration; `Components` supplies reusable UI;
`Templates.Classic` provides the complete design; `Desktop` and `Cli` are hosts.
See [CONTRIBUTING.md](CONTRIBUTING.md), [NOTICE.md](NOTICE.md) and the [roadmap](docs/ROADMAP.md).

### Product-owned generated files

`fullRemovalPaths` declares relative files or directories generated inside the application's private runtime area. They are removed only when the user explicitly selects full removal. These paths may overlap packaged application files, so they do not change the `dataDirectories` update contract. Existing manifests default to an empty list. Never declare a shared folder or the installation root.

For example, `"fullRemovalPaths": ["App/Runtime", "debug.log"]` removes generated runtime logs left outside the package inventory. Normal uninstall retains these generated paths. If full removal fails, the application inventory and receipt are restored so uninstall can be retried; already removed user data is not backed up.
