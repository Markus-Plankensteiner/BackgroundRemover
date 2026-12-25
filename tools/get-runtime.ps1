# Gets the libraries that become part of the program: ONNX Runtime and DirectML from nuget.org, and the C++ runtime
# from the Visual Studio C++ build tools. Run it once before the first build.
param([string]$Out = (Join-Path $PSScriptRoot '..\runtime'))
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

$packages = @(
    @{ Id = 'microsoft.ml.onnxruntime.directml'; Version = '1.24.4'; File = 'runtimes/win-x64/native/onnxruntime.dll'
       Hash = '57e9f11b73437bef7a309496135d4c1f96b1a8e9ddba60013fa27bfc1d788681' },
    @{ Id = 'microsoft.ai.directml'; Version = '1.15.4'; File = 'bin/x64-win/DirectML.dll'
       Hash = '4e7cb7ddce8cf837a7a75dc029209b520ca0101470fcdf275c1f49736a3615b9' }
)

New-Item -ItemType Directory -Force $Out | Out-Null
$Out = (Resolve-Path $Out).Path
Add-Type -AssemblyName System.IO.Compression.FileSystem
foreach ($p in $packages) {
    $name = "$($p.Id).$($p.Version).nupkg"
    $tmp = Join-Path ([IO.Path]::GetTempPath()) "br-$PID-$name"
    Write-Host "Downloading $name"
    try {
        Invoke-WebRequest -UseBasicParsing "https://api.nuget.org/v3-flatcontainer/$($p.Id)/$($p.Version)/$name" -OutFile $tmp
        if ((Get-FileHash $tmp -Algorithm SHA256).Hash -ne $p.Hash) { throw "$name has an unexpected checksum" }
        $zip = [IO.Compression.ZipFile]::OpenRead($tmp)
        try {
            $entry = $zip.GetEntry($p.File)
            if (-not $entry) { throw "$($p.File) is missing in $name" }
            [IO.Compression.ZipFileExtensions]::ExtractToFile($entry, (Join-Path $Out (Split-Path $p.File -Leaf)), $true)
        } finally { $zip.Dispose() }
    } finally { if (Test-Path $tmp) { Remove-Item $tmp } }
}

# Microsoft allows passing on these files, but only from the "Redist" folder.
$where = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
if (-not (Test-Path $where)) { throw 'The Visual Studio C++ build tools are missing.' }
$crt = & $where -products * -find 'VC\Redist\MSVC\*\x64\Microsoft.VC*.CRT' | Sort-Object | Select-Object -Last 1
if (-not $crt) { throw 'The Visual Studio C++ build tools do not contain the C++ runtime.' }
foreach ($f in 'vcruntime140.dll', 'vcruntime140_1.dll', 'msvcp140.dll', 'msvcp140_1.dll') { Copy-Item (Join-Path $crt $f) $Out -Force }

Get-ChildItem $Out -Filter *.dll | ForEach-Object { '{0,-20} {1,12:N0} bytes  {2}' -f $_.Name, $_.Length, $_.VersionInfo.FileVersion }
