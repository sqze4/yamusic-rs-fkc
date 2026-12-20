# Run in a VS Developer PowerShell with the Rust MSVC toolchain installed.
$ErrorActionPreference = 'Stop'
Set-Location $PSScriptRoot
$target = 'x86_64-pc-windows-msvc'
cargo build --locked --profile fast --target $target -p yamusic-rs --bin yamusic-rs
if ($LASTEXITCODE -ne 0) { throw 'Windows build failed' }
$out = Join-Path $PSScriptRoot 'target/windows-x64'
New-Item -ItemType Directory -Force -Path $out | Out-Null
$exe = Join-Path $out 'yamusic-rs-fkc.exe'
Copy-Item "target/$target/fast/yamusic-rs.exe" $exe
Copy-Item LICENSE (Join-Path $out 'LICENSE.txt')
Copy-Item README.md (Join-Path $out "README.md")
$hash = (Get-FileHash -Algorithm SHA256 $exe).Hash.ToLowerInvariant()
"$hash  yamusic-rs-fkc.exe" | Set-Content -Encoding ASCII (Join-Path $out 'SHA256SUMS.txt')
Compress-Archive -Path @($exe, "$out/LICENSE.txt", "$out/README.md", "$out/SHA256SUMS.txt") -DestinationPath 'target/yamusic-rs-fkc-windows-x64.zip' -Force
Write-Output $exe
