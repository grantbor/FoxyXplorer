$ErrorActionPreference = 'Stop'
# The MSI references the production binary from build/, keeping dist/
# reserved for the single artifact that record() verifies.
New-Item -ItemType Directory -Force build | Out-Null
Copy-Item target/release/foxyxplorer.exe build/foxyxplorer.exe
New-Item -ItemType Directory -Force dist | Out-Null
wix build packaging/desktop/FoxyXplorer.wxs `
    -d "ProductVersion=$env:FOXY_VERSION" `
    -arch x64 `
    -o "dist/FoxyXplorer-$env:FOXY_VERSION-x64.msi"