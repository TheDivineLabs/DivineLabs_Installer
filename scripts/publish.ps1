param(
 [Parameter(Mandatory)][ValidateSet('win-x64','win-arm64','osx-x64','osx-arm64','linux-x64','linux-arm64')][string]$Runtime,
 [string]$Output = '',
 [string]$Cargo = 'cargo'
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$hosts = @{
 'win-x64'='x86_64-pc-windows-msvc'; 'win-arm64'='aarch64-pc-windows-msvc'
 'osx-x64'='x86_64-apple-darwin'; 'osx-arm64'='aarch64-apple-darwin'
 'linux-x64'='x86_64-unknown-linux-gnu'; 'linux-arm64'='aarch64-unknown-linux-gnu'
}
$triple = $hosts[$Runtime]
$manifest = Join-Path $root 'Cargo.toml'
$toolchain = (& $Cargo +stable -vV | Select-String '^host:' | Select-Object -First 1).Line
if ($toolchain -ne "host: $triple") { throw "Use the native $triple toolchain for $Runtime." }
if (-not $Output) { $Output = Join-Path $root "artifacts/sdk-$Runtime" }
$Output = [IO.Path]::GetFullPath($Output)
if ((Test-Path -LiteralPath $Output) -and (Get-ChildItem -LiteralPath $Output -Force)) { throw 'Choose an empty SDK output directory.' }
& $Cargo +stable build --locked --manifest-path $manifest --release --bins
if ($LASTEXITCODE -ne 0) { throw 'Rust SDK build failed.' }
$metadata = (& $Cargo +stable metadata --locked --manifest-path $manifest --format-version 1 --filter-platform $triple) | ConvertFrom-Json
if ($LASTEXITCODE -ne 0) { throw 'Cannot read Rust SDK dependency metadata.' }
$package = $metadata.packages | Where-Object name -eq 'divinelabs-installer' | Select-Object -First 1
$compiled = Join-Path $metadata.target_directory 'release'
$windows = $Runtime.StartsWith('win-')
$suffix = if ($windows) { '.exe' } else { '' }
$cliName = "divinelabs-pack$suffix"
$entryPoint = "DivineLabs.Installer$suffix"
$runtimeOutput = Join-Path $Output 'runtime'
$licenses = Join-Path $runtimeOutput 'licenses'
New-Item -ItemType Directory -Force -Path $licenses | Out-Null
$cli = Join-Path $Output $cliName
Copy-Item -LiteralPath (Join-Path $compiled $cliName) -Destination $cli
# Keep the filename used by existing SDK consumers.
Copy-Item -LiteralPath $cli -Destination (Join-Path $Output "divinepack$suffix")
Copy-Item -LiteralPath (Join-Path $compiled "divinelabs-installer$suffix") -Destination (Join-Path $runtimeOutput $entryPoint)
& $cli runtime-metadata --runtime $Runtime --output $runtimeOutput
if ($LASTEXITCODE -ne 0) { throw 'Cannot write Rust runtime metadata.' }
Copy-Item -LiteralPath "$root/LICENSE","$root/NOTICE.md" -Destination $Output
Copy-Item -LiteralPath "$root/schemas" -Destination $Output -Recurse
Copy-Item -LiteralPath "$root/assets/licenses/Inter-OFL.txt" -Destination $licenses
$notices = [Text.StringBuilder]::new()
foreach ($dependency in ($metadata.packages | Where-Object source | Sort-Object name, version)) {
 [void]$notices.AppendLine("$($dependency.name) $($dependency.version) ($($dependency.license))")
 $crate = Split-Path -Parent $dependency.manifest_path
 if ($dependency.license_file) {
  $licensePath = Join-Path $crate $dependency.license_file
  if (Test-Path -LiteralPath $licensePath -PathType Leaf) {
   [void]$notices.AppendLine([IO.File]::ReadAllText($licensePath))
  }
 }
 foreach ($file in (Get-ChildItem -LiteralPath $crate -File | Where-Object Name -Match '^(license|copying|notice)([._-]|$)' | Sort-Object Name)) {
  [void]$notices.AppendLine("$($file.Name)")
  [void]$notices.AppendLine([IO.File]::ReadAllText($file.FullName))
 }
 [void]$notices.AppendLine()
}
[IO.File]::WriteAllText((Join-Path $licenses 'THIRD-PARTY-NOTICES.txt'),$notices.ToString(),[Text.UTF8Encoding]::new($false))
$commit = (& git -C $root rev-parse HEAD 2>$null)
@{version=$package.version;runtime=$Runtime;implementation='rust';sourceCommit=$commit;builtAt=[DateTime]::UtcNow.ToString('O')} | ConvertTo-Json | Set-Content -LiteralPath "$Output/build.json" -Encoding utf8
Get-ChildItem -LiteralPath $Output -File -Recurse | Sort-Object FullName | ForEach-Object {
 $relative=[IO.Path]::GetRelativePath($Output,$_.FullName).Replace('\','/')
 "$((Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256).Hash)  $relative"
} | Set-Content -LiteralPath "$Output/SHA256SUMS.txt" -Encoding utf8
Write-Output "SDK: $Output"
