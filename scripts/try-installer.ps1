# Installs RaRix for the current user, uses it as File Explorer does, and uninstalls it.
# For a clean test machine: it replaces, and then removes, an installed RaRix.
param([Parameter(Mandatory)][string]$Setup)
$ErrorActionPreference = 'Stop'
function Check($ok, $what) { if (-not $ok) { throw "failed: $what" }; Write-Host "ok  $what" }
function Wait-Until($what, [scriptblock]$is) {
    foreach ($i in 1..120) { if (& $is) { Write-Host "ok  $what"; return }; Start-Sleep -Milliseconds 500 }
    throw "failed: $what"
}

$run = Start-Process $Setup '/S' -Wait -PassThru
Check ($run.ExitCode -eq 0) 'installs'
$key = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\RaRix'
$dir = (Get-ItemProperty $key).InstallLocation.Trim('"')
foreach ($f in 'rarix.exe', 'rarix_shell.dll', 'uninstall.exe', 'shell\AppxManifest.xml', 'licenses\RaRix.txt', 'licenses\engine.txt', 'licenses\libraries.txt') {
    Check (Test-Path "$dir\$f") "has $f"
}
# not in Windows itself, though test machines have it
foreach ($f in 'rarix.exe', 'rarix_shell.dll') {
    Check ([Text.Encoding]::ASCII.GetString([IO.File]::ReadAllBytes("$dir\$f")) -notmatch 'vcruntime140') "$f runs without VCRUNTIME140.dll"
}
$compress = 'HKCU:\Software\Classes\AllFilesystemObjects\shell\RaRix.Compress'
$short = [bool](Get-AppxPackage RaRix.ShellMenu)
Check ($short -xor (Test-Path $compress)) "commands in one menu (short: $short)"
Check (Test-Path 'HKCU:\Software\Classes\RaRix.Archive') 'offered for archives'

$work = Join-Path ([IO.Path]::GetTempPath()) "rarix try $(Get-Random)"
New-Item -ItemType Directory "$work\some files" | Out-Null
$file = "$work\some files\$([char]0x0645)$([char]0x0644)$([char]0x0641).txt"
Set-Content -LiteralPath $file ('line ' * 50000)
$app = Start-Process "$dir\rarix.exe" "--compress `"$work\some files`"" -PassThru
Wait-Until 'compresses' { Test-Path "$work\some files.zip" }
Stop-Process $app
$hash = (Get-FileHash -LiteralPath $file).Hash
Rename-Item "$work\some files" 'before'
$app = Start-Process "$dir\rarix.exe" "--extract `"$work\some files.zip`"" -PassThru
Wait-Until 'extracts the same file' {
    $out = Get-ChildItem "$work\some files" -Recurse -File -Filter *.txt -ErrorAction SilentlyContinue
    $out -and $out.Name -eq (Split-Path $file -Leaf) -and (Get-FileHash -LiteralPath $out.FullName).Hash -eq $hash
}
Stop-Process $app
$app = Start-Process "$dir\rarix.exe" -PassThru
Start-Sleep 5
Check (-not $app.HasExited) 'the full window stays open'
Stop-Process $app

Start-Process "$dir\uninstall.exe" '/S' -Wait
Wait-Until 'uninstalls' { -not (Test-Path "$dir\rarix.exe") -and -not (Test-Path $key) }
Start-Sleep 5
# what is left, if anything
Get-ChildItem $dir -Recurse -Force -ErrorAction SilentlyContinue | ForEach-Object { Write-Host "left $($_.FullName)" }
Wait-Until 'leaves no folder' { -not (Test-Path $dir) }
Check (-not (Test-Path $compress)) 'leaves no command'
Check (-not (Test-Path 'HKCU:\Software\Classes\RaRix.Archive')) 'leaves no file type'
Check (-not (Get-AppxPackage RaRix.ShellMenu)) 'leaves no package'
