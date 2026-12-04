# Builds the .msi. Needs Rust, LLVM, WiX 5 and JDK 17 as JAVA_HOME, plus an x64 one as X64_JAVA_HOME on ARM.
param([string]$Version = (Select-String -Path "$PSScriptRoot\..\app\Cargo.toml" -Pattern '^version = "(.+)"').Matches[0].Groups[1].Value)
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path "$PSScriptRoot\..").Path
Set-Location $root

# Asked of the CPU, since an x64 PowerShell on ARM reports AMD64
$arm = (Get-CimInstance Win32_Processor).Architecture -eq 12
$target = if ($arm) { 'aarch64-pc-windows-msvc' } else { 'x86_64-pc-windows-msvc' }
$name = if ($arm) { 'windows-arm64' } else { 'windows-x64' }
$version = $Version.TrimStart('v') -replace '[-+].*', ''
function Run($cmd) { & $cmd @args; if ($LASTEXITCODE) { throw "$cmd failed ($LASTEXITCODE)" } }

$env:NANO_VERSION = "v$version"
Run cargo build --release --target $target --manifest-path app\Cargo.toml
Push-Location host
# Leftover daemons would hold a redirected build log open
Run .\gradlew.bat installDist --no-daemon '-Pkotlin.compiler.execution.strategy=in-process'
Pop-Location

Remove-Item -Recurse -Force dist -ErrorAction SilentlyContinue
$nano = "$root\dist\nano"
New-Item -ItemType Directory $nano | Out-Null
Copy-Item "app\target\$target\release\nano-reader.exe" $nano
Copy-Item -Recurse host\build\install\yomi-host "$nano\host"
# QuickJS has no Windows ARM64 library, so ARM ships an x64 runtime
$runtime = if ($arm) { $env:X64_JAVA_HOME } else { $env:JAVA_HOME }
if (-not (Test-Path "$runtime\jmods")) { throw 'Set X64_JAVA_HOME to an x64 JDK 17' }
Run "$env:JAVA_HOME\bin\jlink.exe" --module-path "$runtime\jmods" `
    --add-modules 'java.base,java.desktop,java.instrument,java.logging,java.xml,jdk.unsupported,jdk.crypto.ec,jdk.charsets,java.sql,jdk.localedata' `
    '--include-locales=en,ja,ko,zh,es,pt,fr,de,it,ru,id,vi,th,tr,ar,pl,uk' `
    --strip-debug --no-man-pages --no-header-files --compress=2 --output "$nano\host\jre"

Run wix build packaging\nano.wxs -arch $(if ($arm) { 'arm64' } else { 'x64' }) `
    -d Version=$version -d Source=$nano -d Icon="$root\packaging\nano.ico" -o "$root\nano-$name.msi"
Write-Host "Built $root\nano-$name.msi"
