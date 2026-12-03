param([Parameter(Mandatory)][string]$Sdk,[string]$Work='')
$ErrorActionPreference='Stop'
$Sdk=(Resolve-Path -LiteralPath $Sdk).Path
if(-not $Work){$Work=Join-Path ([IO.Path]::GetTempPath()) ('DivineLabs-native-smoke-'+[Guid]::NewGuid().ToString('N'))}
$Work=[IO.Path]::GetFullPath($Work)
New-Item -ItemType Directory -Force $Work | Out-Null
$rid=([IO.File]::ReadAllText((Join-Path $Sdk 'runtime/runtime.json')) | ConvertFrom-Json).runtime
$debug=@(Get-ChildItem -LiteralPath $Sdk -Recurse -Force | Where-Object { $_.Extension -in '.pdb','.dbg','.dSYM' })
if($debug.Count){throw 'SDK contains unwanted debugging artifacts.'}
$extension=if($IsWindows){'.exe'}else{''}
$cli=Join-Path $Sdk "divinelabs-pack$extension"
function Run([string]$Executable,[string[]]$Arguments,[string]$WorkingDirectory){
 $start=[Diagnostics.ProcessStartInfo]::new($Executable)
 if($WorkingDirectory){$start.WorkingDirectory=$WorkingDirectory}
 $start.UseShellExecute=$false;$start.CreateNoWindow=$true;$start.RedirectStandardOutput=$true;$start.RedirectStandardError=$true
 foreach($argument in $Arguments){$start.ArgumentList.Add($argument)}
 $process=[Diagnostics.Process]::Start($start)
 $stdout=$process.StandardOutput.ReadToEndAsync();$stderr=$process.StandardError.ReadToEndAsync()
 if(-not $process.WaitForExit(180000)){throw "Native process timed out: $Executable"}
 $text=$stdout.GetAwaiter().GetResult();$errors=$stderr.GetAwaiter().GetResult()
 if($process.ExitCode -ne 0){throw "Native process failed ($($process.ExitCode)): $errors $text"}
 if($text){Write-Output $text.Trim()}
}
$sample=Join-Path $Work 'sample'
Run $cli @('init','--dir',$sample)
Run $cli @('validate','--config',"$sample/installer.json")
# The build uses omitted defaults, not init's fully populated JSON. This checks omitted fields in the portable config contract.
$full=Get-Content -LiteralPath "$sample/installer.json" -Raw | ConvertFrom-Json
$app=$full.applications.PSObject.Properties[$rid].Value
$minimal=@{id=$full.id;name=$full.name;publisher=$full.publisher;version=$full.version;branding=@{};applications=@{}}
$minimal.applications[$rid]=@{source=$app.source;entryPoint=$app.entryPoint}
$minimal | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath "$sample/minimal.json" -Encoding utf8
Run $cli @('validate','--config',"$sample/minimal.json")
$built=Join-Path $Work 'built'
Run $cli @('build','--config',"$sample/minimal.json",'--runtime',$rid,'--output',$built)
$runtimeName="DivineLabs.Installer$extension"
$gui=Get-ChildItem -LiteralPath $built -Recurse -File | Where-Object Name -eq $runtimeName | Select-Object -First 1
if(-not $gui){throw 'Native installer is missing.'}
if(@(Get-ChildItem -LiteralPath $built -Recurse -Force | Where-Object { $_.Extension -in '.pdb','.dbg','.dSYM' }).Count){throw 'Built installer contains debugging artifacts.'}
$target=Join-Path $Work 'application'
Run $gui.FullName @('--silent','--no-integrations','--dir',$target)
$receiptFile=Join-Path $target '.divinelabs-installer/receipt.json'
if(-not(Test-Path -LiteralPath $receiptFile)){throw 'Installer did not write receipt.'}
$receipt=Get-Content -LiteralPath $receiptFile -Raw | ConvertFrom-Json
if(-not(Test-Path -LiteralPath (Join-Path $target $receipt.entryPoint))){throw 'Installed application is missing.'}
if($receipt.product.template -ne 'divinelabs-classic' -or $receipt.product.schemaVersion -ne 1 -or $receipt.product.language -ne 'en' -or
   -not $receipt.product.branding.showFrameworkBranding -or $receipt.product.branding.accent -ne '#6658E8' -or
   ($receipt.product.dataDirectories -join ',') -ne 'data,logs'){throw 'Omitted configuration defaults were not preserved.'}

New-Item -ItemType Directory -Force "$target/data" | Out-Null
[IO.File]::WriteAllText("$target/data/settings.json",'retained sentinel')
$uninstaller=Join-Path $target ".divinelabs-installer/runtime/$runtimeName"
Run $uninstaller @('--uninstall','--silent','--dir',$target)
$deadline=(Get-Date).AddSeconds(90)
while((Test-Path -LiteralPath $receiptFile)-and (Get-Date)-lt $deadline){Start-Sleep -Milliseconds 200}
if(Test-Path -LiteralPath $receiptFile){throw 'Installed native uninstaller did not complete.'}
if(Test-Path -LiteralPath (Join-Path $target $receipt.entryPoint)){throw 'Uninstaller left owned app executable.'}
if([IO.File]::ReadAllText("$target/data/settings.json") -ne 'retained sentinel'){throw 'Uninstaller lost user settings.'}
# Reinstall, then remove from an installed host launched with the target as its cwd.
# The relocated worker must not inherit that cwd and keep an empty application folder locked on Windows.
Run $gui.FullName @('--silent','--no-integrations','--dir',$target)
Run $uninstaller @('--uninstall','--silent','--remove-data','--dir',$target) $target
$deadline=(Get-Date).AddSeconds(30)
while((Test-Path -LiteralPath $target)-and (Get-Date)-lt $deadline){Start-Sleep -Milliseconds 200}
if(Test-Path -LiteralPath $target){throw 'Full native uninstaller left the owned installation root when launched from it.'}
@{success=$true;runtime=$rid;implementation='rust';configBuild=$true;configDefaults=$true;installedUninstaller=$true;settingsPreserved=$true;fullRemovalFromInstallWorkingDirectory=$true;ownedRootRemoved=$true;integrations=$false;applicationLaunched=$false} | ConvertTo-Json | Set-Content -LiteralPath "$Work/result.json" -Encoding utf8
Write-Output "Native smoke passed: $rid; $Work/result.json"
