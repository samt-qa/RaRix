# Installs the Store package on a clean test machine, uses it as File Explorer does, and removes it.
# Needs Windows PowerShell and administrator rights: it makes this machine trust a throwaway certificate.
param([Parameter(Mandatory)][string]$Package)
$ErrorActionPreference = 'Stop'
function Check($ok, $what) { if (-not $ok) { throw "failed: $what" }; Write-Host "ok  $what" }
function Wait-Until($what, [scriptblock]$is) {
    foreach ($i in 1..60) { if (& $is) { Write-Host "ok  $what"; return }; Start-Sleep -Milliseconds 500 }
    throw "failed: $what"
}
function Stop-RaRix { Get-Process rarix -ErrorAction SilentlyContinue | Stop-Process -Force; Start-Sleep 1 }
if (Get-Process rarix -ErrorAction SilentlyContinue) { throw 'RaRix is running: this is for a clean test machine' }

# File Explorer's side of the menu
Add-Type @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
[ComImport, Guid("a08ce4d0-fa25-44ab-b57c-c7b1c323e0b9"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
interface IExplorerCommand {
    [return: MarshalAs(UnmanagedType.LPWStr)] string GetTitle(IntPtr items);
    [return: MarshalAs(UnmanagedType.LPWStr)] string GetIcon(IntPtr items);
    [return: MarshalAs(UnmanagedType.LPWStr)] string GetToolTip(IntPtr items);
    Guid GetCanonicalName();
    uint GetState(IntPtr items, [MarshalAs(UnmanagedType.Bool)] bool slow);
    void Invoke(IntPtr items, IntPtr context);
    uint GetFlags();
    IEnumExplorerCommand EnumSubCommands();
}
[ComImport, Guid("a88826f8-186f-4987-aade-ea0cef8fbfe8"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
interface IEnumExplorerCommand {
    [PreserveSig] int Next(uint count, out IExplorerCommand one, out uint fetched);
}
public static class Menu {
    [DllImport("shell32", CharSet = CharSet.Unicode, PreserveSig = false)]
    static extern void SHCreateItemFromParsingName(string path, IntPtr context, ref Guid iid, out IntPtr item);
    [DllImport("shell32", PreserveSig = false)]
    static extern void SHCreateShellItemArrayFromShellItem(IntPtr item, ref Guid iid, out IntPtr items);
    [DllImport("ole32", PreserveSig = false)]
    static extern void CoCreateInstance(ref Guid clsid, IntPtr outer, uint context, ref Guid iid, out IExplorerCommand made);
    static IntPtr Select(string path) {
        Guid one = new Guid("43826d1e-e718-42ee-bc55-a1e261c37bfe"), many = new Guid("b63ea76d-1f85-456f-a19c-48159efa858b");
        IntPtr item, items;
        SHCreateItemFromParsingName(path, IntPtr.Zero, ref one, out item);
        SHCreateShellItemArrayFromShellItem(item, ref many, out items);
        return items;
    }
    // The commands shown for a file; and does the one asked for, if any.
    public static string[] Use(string path, string run) {
        Guid clsid = new Guid("fb8fcbe8-e99e-4e85-8f2e-f56c90983cbb"), iid = typeof(IExplorerCommand).GUID;
        IExplorerCommand menu, one;
        CoCreateInstance(ref clsid, IntPtr.Zero, 4, ref iid, out menu); // a local server: the package's own process
        IntPtr items = Select(path);
        var shown = new List<string>();
        if (menu.GetState(items, true) != 0) return shown.ToArray();
        var verbs = menu.EnumSubCommands();
        uint n;
        while (verbs.Next(1, out one, out n) == 0) {
            if (one.GetState(items, true) != 0) continue;
            var title = one.GetTitle(items);
            shown.Add(title);
            if (title == run) one.Invoke(items, IntPtr.Zero);
        }
        return shown.ToArray();
    }
}
'@

$sdk = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin" -Directory -Filter '10.*' |
    Where-Object { Test-Path "$($_.FullName)\x64\signtool.exe" } | Sort-Object { [version]$_.Name } | Select-Object -Last 1
$work = Join-Path $env:USERPROFILE "rarix try $(Get-Random)"
New-Item -ItemType Directory "$work\some files" | Out-Null
$signed = "$work\RaRix.msix"
Copy-Item $Package $signed

$publisher = 'CN=8E4CFA04-1EF6-4663-AA86-19A6D514B850'
$cert = New-SelfSignedCertificate -Type Custom -Subject $publisher -KeyUsage DigitalSignature -CertStoreLocation Cert:\CurrentUser\My `
    -TextExtension '2.5.29.37={text}1.3.6.1.5.5.7.3.3', '2.5.29.19={text}'
Export-Certificate -Cert $cert -FilePath "$work\test.cer" | Out-Null
Import-Certificate -FilePath "$work\test.cer" -CertStoreLocation Cert:\LocalMachine\TrustedPeople | Out-Null
& "$($sdk.FullName)\x64\signtool.exe" sign /fd SHA256 /sha1 $cert.Thumbprint $signed | Out-Null
Check ($LASTEXITCODE -eq 0) 'signs a copy for the test'

Write-Host "Windows $([Environment]::OSVersion.Version)"
Add-AppxPackage $signed
$app = Get-AppxPackage SamtSoftware.RaRix
Check $app 'installs'
Check ($app.PackageFamilyName -eq 'SamtSoftware.RaRix_w4gvyrej5ggb0') 'has the identity the Store gave it'

$text = "$work\some files\$([char]0x0645)$([char]0x0644)$([char]0x0641).txt"
Set-Content -LiteralPath $text ('line ' * 50000)
$hash = (Get-FileHash -LiteralPath $text).Hash
$shown = [Menu]::Use("$work\some files", 'Compress to ZIP')
Check (($shown -join '|') -eq 'Compress to ZIP') 'a folder can be compressed'
Wait-Until 'compresses, where other apps see it' { Test-Path "$work\some files.zip" }
Start-Sleep 1; Stop-RaRix
Rename-Item "$work\some files" 'before'
$shown = [Menu]::Use("$work\some files.zip", 'Extract to its own folder')
Check (($shown -join '|') -eq 'Extract to its own folder|Extract here|Compress to ZIP') 'an archive has all three commands'
Wait-Until 'extracts the same file, where other apps see it' {
    $out = Get-ChildItem "$work\some files" -Recurse -File -Filter *.txt -ErrorAction SilentlyContinue
    $out -and $out.Name -eq (Split-Path $text -Leaf) -and (Get-FileHash -LiteralPath $out.FullName).Hash -eq $hash
}
Stop-RaRix

# under AppData only RaRix would see the files: it says so, and writes nothing
$hidden = "$env:LOCALAPPDATA\rarix try $(Get-Random)"
New-Item -ItemType Directory "$hidden\some files" | Out-Null
Copy-Item -LiteralPath $text.Replace('some files', 'before') "$hidden\some files"
[void][Menu]::Use("$hidden\some files", 'Compress to ZIP')
Wait-Until 'answers under AppData' { Get-Process rarix -ErrorAction SilentlyContinue | Where-Object MainWindowHandle }
Start-Sleep 5
$private = "$env:LOCALAPPDATA\Packages\$($app.PackageFamilyName)\LocalCache"
Check (-not (Get-ChildItem $hidden, $private -Recurse -Filter 'some files.zip' -ErrorAction SilentlyContinue)) 'makes no ZIP that only it would see'
Stop-RaRix
Remove-Item -Recurse -Force $hidden

# the settings go to the private copy too, where the menu must still find the language
Set-Content "$work\settings.json" '{"language":"ar","theme":"light"}' -Encoding Ascii
$to = "$env:LOCALAPPDATA\qa.samt.rarix"
Invoke-CommandInDesktopPackage -PackageFamilyName $app.PackageFamilyName -AppId RaRix -Command cmd.exe -Args "/d /c mkdir `"$to`" & copy /y `"$work\settings.json`" `"$to`""
Wait-Until 'settings are kept with the app' { Test-Path "$private\Local\qa.samt.rarix\settings.json" }
Check (-not (Test-Path "$to\settings.json")) 'and only there'
$shown = [Menu]::Use("$work\before", '')
Check ($shown.Count -eq 1 -and $shown[0] -match '[\u0600-\u06ff]') 'the menu follows the language of the app'

$offered = Get-ChildItem 'HKCU:\Software\Classes' -ErrorAction SilentlyContinue | Where-Object PSChildName -Like 'AppX*' |
    Where-Object { (Get-ItemProperty "$($_.PSPath)\Application" -ErrorAction SilentlyContinue).AppUserModelID -eq "$($app.PackageFamilyName)!RaRix" }
Check $offered 'offered for archives'
foreach ($type in 'rar', 'zip', '7z', 'zst') {
    $ids = (Get-Item "HKCU:\Software\Classes\.$type\OpenWithProgids" -ErrorAction SilentlyContinue).Property
    Check ($ids | Where-Object { $_ -in $offered.PSChildName }) "offered for .$type"
}

Start-Process explorer.exe "shell:AppsFolder\$($app.PackageFamilyName)!RaRix"
Wait-Until 'starts from the Start menu' { Get-Process rarix -ErrorAction SilentlyContinue | Where-Object MainWindowHandle }
Start-Sleep 5
$window = Get-Process rarix -ErrorAction SilentlyContinue
Check ($window.MainWindowTitle -eq 'RaRix') 'the full window stays open'
Check (Get-Process msedgewebview2 -ErrorAction SilentlyContinue) 'and its web view runs'
Stop-RaRix

Remove-AppxPackage $app.PackageFullName
Check (-not (Get-AppxPackage SamtSoftware.RaRix)) 'uninstalls'
Remove-Item "Cert:\CurrentUser\My\$($cert.Thumbprint)", "Cert:\LocalMachine\TrustedPeople\$($cert.Thumbprint)"
Remove-Item -Recurse -Force $work -ErrorAction SilentlyContinue
