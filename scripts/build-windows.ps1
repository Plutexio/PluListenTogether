<#
.SYNOPSIS
Builds PluListenTogether on Windows: the package CI makes, or a quick run.

.DESCRIPTION
Needs, once:
  - Visual Studio 2022 Build Tools with "Desktop development with C++"
  - Rust from rustup.rs (the default stable-x86_64-pc-windows-msvc toolchain)
  - Qt 6.8 for MSVC 2022 64-bit with Qt Shader Tools, for example:
        pip install aqtinstall
        aqt install-qt windows desktop 6.8.3 win64_msvc2022_64 -m qtshadertools -O C:\Qt

Then, from the repository:
    powershell -ExecutionPolicy Bypass -File scripts\build-windows.ps1
        builds and packages into dist\PluListenTogether (what CI uploads)
    powershell -ExecutionPolicy Bypass -File scripts\build-windows.ps1 -Run
        builds and starts the app from target\release, without packaging

CI runs this script too, so it is the one place that says how the Windows
package is made.

.PARAMETER QtDir
Qt's MSVC folder (the one with bin\qmake.exe). Default: $env:QT_ROOT_DIR, then
the newest C:\Qt\6.x.y\msvc2022_64.

.PARAMETER Out
Where the package goes. Default: dist\PluListenTogether in the repository.
An existing folder there is replaced, but only if it holds an earlier package.

.PARAMETER Run
Build and start the app instead of packaging it.
#>
[CmdletBinding()]
param(
    [string]$QtDir,
    [string]$Out,
    [switch]$Run
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
# Windows PowerShell's progress bar makes Invoke-WebRequest crawl.
$ProgressPreference = 'SilentlyContinue'

function Say([string]$Message) { Write-Host ":: $Message" -ForegroundColor Cyan }
function Die([string]$Message) { Write-Host "!! $Message" -ForegroundColor Red; exit 1 }

# Runs a program and stops the script if it fails.
function Invoke-Native([string]$Exe, [string[]]$Arguments) {
    & $Exe @Arguments
    if ($LASTEXITCODE -ne 0) { Die "$(Split-Path -Leaf $Exe) failed (exit code $LASTEXITCODE)" }
}

# The two typefaces, pinned to a commit and a checksum, with their licences.
$Fonts = @(
    @{ File = 'GoogleSansFlex.ttf'; Sha = 'c31a482fbecbf2e07e6890134d20078723aadf732c9b9c6c9a44f86f8265b6fe';
       Url = 'https://raw.githubusercontent.com/google/fonts/a0e3dbcdc3a3ecfafff3f071159ae0221628922d/ofl/googlesansflex/GoogleSansFlex%5BGRAD,ROND,opsz,slnt,wdth,wght%5D.ttf' },
    @{ File = 'MaterialSymbolsRounded.ttf'; Sha = '95b24392bb49efd1bc3e92cff4e2452ad094461bab7c97e7d8723fab97e330ca';
       Url = 'https://raw.githubusercontent.com/google/material-design-icons/737e3324305806514d7909874fa1818ae1808232/variablefont/MaterialSymbolsRounded%5BFILL,GRAD,opsz,wght%5D.ttf' }
)
$FontLicenses = @(
    @{ File = 'OFL.txt';
       Url = 'https://raw.githubusercontent.com/google/fonts/a0e3dbcdc3a3ecfafff3f071159ae0221628922d/ofl/googlesansflex/OFL.txt' },
    @{ File = 'LICENSE-MaterialSymbols.txt';
       Url = 'https://raw.githubusercontent.com/google/material-design-icons/737e3324305806514d7909874fa1818ae1808232/LICENSE' }
)

function Get-Sha256([string]$Path) { (Get-FileHash -Path $Path -Algorithm SHA256).Hash.ToLower() }

# Puts the fonts into $Dir, downloading only what is missing or wrong.
function Install-Fonts([string]$Dir) {
    New-Item -ItemType Directory -Force -Path $Dir | Out-Null
    foreach ($font in $Fonts) {
        $path = Join-Path $Dir $font.File
        if ((Test-Path $path) -and (Get-Sha256 $path) -eq $font.Sha) { continue }
        Say "downloading $($font.File)"
        Invoke-WebRequest -UseBasicParsing -Uri $font.Url -OutFile $path
        if ((Get-Sha256 $path) -ne $font.Sha) {
            Remove-Item $path
            Die "checksum mismatch for $($font.File)"
        }
    }
    foreach ($licence in $FontLicenses) {
        $path = Join-Path $Dir $licence.File
        if (-not (Test-Path $path)) { Invoke-WebRequest -UseBasicParsing -Uri $licence.Url -OutFile $path }
    }
}

$root = Split-Path -Parent $PSScriptRoot
# -Out is taken relative to where the script was started from.
if ($Out) {
    $Out = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Out)
} else {
    $Out = Join-Path $root 'dist\PluListenTogether'
}

# --- What the build needs ---------------------------------------------------

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    Die 'cargo not found: install Rust from https://rustup.rs and open a new terminal'
}

$vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
$msvc = $null
if (Test-Path $vswhere) {
    $msvc = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
}
if (-not $msvc) {
    Die 'no MSVC compiler: install Visual Studio 2022 Build Tools with "Desktop development with C++"'
}

if (-not $QtDir) { $QtDir = $env:QT_ROOT_DIR }
if (-not $QtDir) {
    $QtDir = Get-ChildItem -Path 'C:\Qt' -Directory -ErrorAction SilentlyContinue |
        Where-Object { $_.Name -match '^6\.\d+\.\d+$' } |
        Sort-Object { [version]$_.Name } -Descending |
        ForEach-Object { Join-Path $_.FullName 'msvc2022_64' } |
        Where-Object { Test-Path (Join-Path $_ 'bin\qmake.exe') } |
        Select-Object -First 1
}
if (-not $QtDir -or -not (Test-Path (Join-Path $QtDir 'bin\qmake.exe'))) {
    Die 'Qt for MSVC not found: install it into C:\Qt (see the top of this script) or pass -QtDir'
}
$qtBin = Join-Path $QtDir 'bin'
Say "Qt: $QtDir"

# cxx-qt asks qmake where Qt is; the app finds Qt's DLLs and QML on PATH when
# it runs unpackaged.
$env:QMAKE = Join-Path $qtBin 'qmake.exe'
$env:PATH = "$qtBin;$env:PATH"

Push-Location $root
try {
    if ($Run) {
        Install-Fonts (Join-Path $root 'target\release\fonts')
        Say 'building and starting the app'
        Invoke-Native 'cargo' @('run', '--release', '-p', 'plulistentogether')
        return
    }

    Say 'building'
    Invoke-Native 'cargo' @('build', '--release', '-p', 'plulistentogether', '-p', 'plulistentogether-cli')

    if (Test-Path $Out) {
        $isPackage = Test-Path (Join-Path $Out 'plulistentogether.exe')
        $isEmpty = -not (Get-ChildItem -Force -Path $Out | Select-Object -First 1)
        if (-not ($isPackage -or $isEmpty)) {
            Die "$Out exists and is not an earlier package: refusing to replace it"
        }
        Remove-Item -Recurse -Force $Out
    }
    Say "packaging into $Out"
    New-Item -ItemType Directory -Force -Path $Out | Out-Null
    Copy-Item 'target\release\plulistentogether.exe', 'target\release\plt-cli.exe', 'LICENSE' -Destination $Out
    Invoke-Native (Join-Path $qtBin 'windeployqt.exe') @('--release', '--qmldir', 'crates\app\qml', (Join-Path $Out 'plulistentogether.exe'))
    Install-Fonts (Join-Path $Out 'fonts')
    Say "done: $(Join-Path $Out 'plulistentogether.exe')"
} finally {
    Pop-Location
}
