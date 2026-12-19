$ErrorActionPreference = 'Stop'
New-Item -ItemType Directory -Force dist | Out-Null
$exe = Join-Path $PWD 'dist/foxyxplorer.exe'
Copy-Item target/release/foxyxplorer.exe $exe
$info = (Get-Item $exe).VersionInfo
if ($info.ProductName -ne 'FoxyXplorer' -or $info.ProductVersion -ne $env:FOXY_VERSION -or
    $info.OriginalFilename -cne 'foxyxplorer.exe') { throw 'Incorrect product metadata' }

# Check both the AMD64 machine type and the GUI subsystem in the PE header.
$stream = [System.IO.BinaryReader]::new([System.IO.File]::OpenRead($exe))
try {
    $stream.BaseStream.Position = 0x3c
    $offset = $stream.ReadInt32()
    $stream.BaseStream.Position = $offset
    if ($stream.ReadUInt32() -ne 0x4550 -or $stream.ReadUInt16() -ne 0x8664) { throw 'Expected PE x64' }
    $stream.BaseStream.Position = $offset + 24 + 68
    if ($stream.ReadUInt16() -ne 2) { throw 'Expected Windows GUI subsystem' }
} finally { $stream.Dispose() }
Add-Type -AssemblyName System.Drawing
$icon = [System.Drawing.Icon]::ExtractAssociatedIcon($exe)
if ($null -eq $icon) { throw 'Missing executable icon' }
$icon.Dispose()
