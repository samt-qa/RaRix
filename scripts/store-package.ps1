# Builds RaRix for the Microsoft Store: target/store/RaRix.msix, unsigned (the Store signs it), and
# target/store/layout, the same files loose. Needs the Windows SDK, and Node for Tauri's CLI.
param([switch]$NoBuild)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
function Invoke-Tool([scriptblock]$run) { & $run; if ($LASTEXITCODE) { throw "failed ($LASTEXITCODE): $run" } }

$kits = "${env:ProgramFiles(x86)}\Windows Kits\10\bin"
$sdk = Get-ChildItem $kits -Directory -Filter '10.*' | Where-Object { Test-Path "$($_.FullName)\x64\makeappx.exe" } |
    Sort-Object { [version]$_.Name } | Select-Object -Last 1
if (-not $sdk) { throw 'the Windows SDK (makeappx.exe) is not installed' }
$sdk = "$($sdk.FullName)\x64"

if (-not $NoBuild) {
    Push-Location "$root\app"
    try { Invoke-Tool { npx --yes '@tauri-apps/cli@2' build --no-bundle -- --locked } } finally { Pop-Location }
}

$out = "$root\target\store"
$layout = "$out\layout"
if (Test-Path $out) { Remove-Item -Recurse -Force $out }
New-Item -ItemType Directory "$layout\licenses", "$layout\assets" | Out-Null
Copy-Item "$root\target\release\rarix.exe", "$root\target\release\rarix_shell.dll", "$root\app\windows\store\AppxManifest.xml" $layout
Copy-Item "$root\app\windows\store\assets\*.png" "$layout\assets"
Copy-Item "$root\LICENSE" "$layout\licenses\RaRix.txt"
Copy-Item "$root\src\LICENSE" "$layout\licenses\engine.txt"
Copy-Item "$root\app\windows\libraries.txt" "$layout\licenses\libraries.txt"

foreach ($f in 'rarix.exe', 'rarix_shell.dll') {
    if ([Text.Encoding]::ASCII.GetString([IO.File]::ReadAllBytes("$layout\$f")) -match 'vcruntime140') { throw "$f needs VCRUNTIME140.dll, which Windows does not have (.cargo/config.toml)" }
}

# the index that lets Windows find the icon of each size; one for all, not one per scale
$config = "$out\priconfig.xml"
Invoke-Tool { & "$sdk\makepri.exe" createconfig /cf $config /dq en-US /o | Out-Null }
$xml = [xml](Get-Content $config -Raw)
$split = $xml.resources.SelectSingleNode('packaging')
if ($split) { [void]$xml.resources.RemoveChild($split) }
$xml.Save($config)
Invoke-Tool { & "$sdk\makepri.exe" new /pr $layout /cf $config /mn "$layout\AppxManifest.xml" /of "$layout\resources.pri" /o | Out-Null }

Invoke-Tool { & "$sdk\makeappx.exe" pack /d $layout /p "$out\RaRix.msix" /o | Out-Null }
Get-Item "$out\RaRix.msix" | Select-Object FullName, Length | Format-List
