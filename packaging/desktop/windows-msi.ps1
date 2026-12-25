$ErrorActionPreference = 'Stop'
# The MSI references the production binary from build/, keeping dist/
# reserved for the single artifact that record() verifies.
New-Item -ItemType Directory -Force build | Out-Null
Copy-Item target/release/foxyxplorer.exe build/foxyxplorer.exe
# Substitute the version into a copy of the template. The wix preprocessor
# did not resolve -d variables through !(wix.X) in CI (WIX0197), so the
# version is baked into the source instead of passed as a bind variable.
(Get-Content packaging/desktop/FoxyXplorer.wxs -Raw) `
    -replace '__VERSION__', $env:FOXY_VERSION |
    Set-Content build/FoxyXplorer.wxs -Encoding utf8
New-Item -ItemType Directory -Force dist | Out-Null
# Splatted arguments keep -arch/-o intact across shells.
$msi = "dist/FoxyXplorer-$env:FOXY_VERSION-x64.msi"
wix build @(
    'build/FoxyXplorer.wxs',
    '-arch', 'x64',
    '-o', $msi
)
# Native exit codes do not stop PowerShell; fail here instead of letting
# record() discover an empty dist/ later.
if ($LASTEXITCODE -ne 0) { throw "wix build failed with exit code $LASTEXITCODE" }
# wix also writes installer debug symbols next to the MSI; record()
# accepts exactly one file in dist/.
Get-ChildItem dist -Filter *.wixpdb | Remove-Item
Get-ChildItem dist