[CmdletBinding()]
Param(
    [Parameter()][ValidateSet("x64", "arm64")][string]$Architecture,
    [Parameter()][switch]$SkipBuild,
    [Parameter()][switch]$PortableOnly
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true

$RepoRoot = (Resolve-Path "$PSScriptRoot/..").Path
Set-Location $RepoRoot

if (-not $Architecture) {
    $Architecture = switch ([System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture) {
        "X64" { "x64" }
        "Arm64" { "arm64" }
        default { throw "Unsupported Windows architecture" }
    }
}

$archConfig = switch ($Architecture) {
    "x64" {
        @{
            RustTarget = "x86_64-pc-windows-msvc"
            ExpectedMachine = 0x8664
            InnoArch = "x64compatible"
            ConptyRuntime = "win-x64"
            OpenConsoleArch = "x64"
            SdkArch = "x64"
            VsArch = "amd64"
            SpeechDlls = @{
                "onnxruntime.dll" = "7f66f939a881baf4f46a2216496798edf4a1429878b646d12674aa62f27d8a25"
                "sherpa-onnx-c-api.dll" = "31e8f5556639c8688dee865499f7684f40751bf4b7ffbc506bfdd5d1181991e4"
            }
        }
    }
    "arm64" {
        @{
            RustTarget = "aarch64-pc-windows-msvc"
            ExpectedMachine = 0xaa64
            InnoArch = "arm64"
            ConptyRuntime = "win-arm64"
            OpenConsoleArch = "arm64"
            SdkArch = "arm64"
            VsArch = "arm64"
            SpeechDlls = @{
                "onnxruntime.dll" = "968d081836cad9af537105f59e34d4997bca2ce6d78ff39d3e47660620e8a642"
                "sherpa-onnx-c-api.dll" = "e5f294adf0ebbf12792d07cab130425d59dbc720cb5da6d36c3d3e16334bd918"
            }
        }
    }
}

$hostVsArch = switch ([System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture) {
    "X64" { "amd64" }
    "Arm64" { "arm64" }
    default { throw "Unsupported host architecture" }
}

function Initialize-MsvcIfNeeded {
    if (-not (Get-Command "link.exe" -ErrorAction SilentlyContinue)) {
        $vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
        if (Test-Path $vswhere) {
            $vcComponent = if ($Architecture -eq "arm64") {
                "Microsoft.VisualStudio.Component.VC.Tools.ARM64"
            } else {
                "Microsoft.VisualStudio.Component.VC.Tools.x86.x64"
            }
            $vsPath = & $vswhere -latest -products * -requires $vcComponent -property installationPath
            if (-not $vsPath) {
                $vsPath = & $vswhere -latest -products * -property installationPath
            }
            if ($vsPath) {
                $vcvars = Join-Path $vsPath "VC\Auxiliary\Build\vcvarsall.bat"
                if (Test-Path $vcvars) {
                    $vcvarsArg = if ($hostVsArch -eq $archConfig.VsArch) { $archConfig.VsArch } else { "${hostVsArch}_$($archConfig.VsArch)" }
                    Write-Host "Loading MSVC environment ($vcvarsArg) from $vcvars"
                    $envLines = cmd /c "`"$vcvars`" $vcvarsArg >nul && set"
                    foreach ($line in $envLines) {
                        $eq = $line.IndexOf('=')
                        if ($eq -gt 0) {
                            $name = $line.Substring(0, $eq)
                            if ($name -ieq "PSModulePath") {
                                continue
                            }
                            $value = $line.Substring($eq + 1)
                            [System.Environment]::SetEnvironmentVariable($name, $value, "Process")
                        }
                    }
                }
            }
        }
    }

    if (-not $env:ZED_RC_TOOLKIT_PATH) {
        $kitsRoot = "${env:ProgramFiles(x86)}\Windows Kits\10\bin"
        if (Test-Path $kitsRoot) {
            $sdkDirs = Get-ChildItem -Path $kitsRoot -Directory | Sort-Object Name -Descending
            foreach ($dir in $sdkDirs) {
                foreach ($candidateArch in @($archConfig.SdkArch, "x64")) {
                    $rcDir = Join-Path $dir.FullName $candidateArch
                    if (Test-Path (Join-Path $rcDir "rc.exe")) {
                        $env:ZED_RC_TOOLKIT_PATH = $rcDir
                        Write-Host "Using Windows SDK rc.exe from $rcDir"
                        return
                    }
                }
            }
        }
    }
}

function Assert-PeMachine([string]$ExePath, [uint16]$ExpectedMachine) {
    $bytes = [System.IO.File]::ReadAllBytes($ExePath)
    if ($bytes.Length -lt 0x40 -or $bytes[0] -ne 0x4D -or $bytes[1] -ne 0x5A) {
        throw "Not a valid PE binary: $ExePath"
    }
    $peOffset = [System.BitConverter]::ToUInt32($bytes, 0x3C)
    if ($peOffset -gt ($bytes.Length - 6) -or $bytes[$peOffset] -ne 0x50 -or $bytes[$peOffset + 1] -ne 0x45 -or $bytes[$peOffset + 2] -ne 0 -or $bytes[$peOffset + 3] -ne 0) {
        throw "Invalid PE header signature in $ExePath"
    }
    $machine = [System.BitConverter]::ToUInt16($bytes, $peOffset + 4)
    if ($machine -ne $ExpectedMachine) {
        throw ("Unexpected PE machine in {0}: got 0x{1:x4}, expected 0x{2:x4}" -f $ExePath, $machine, $ExpectedMachine)
    }
    Write-Host ("Verified PE machine for {0}: 0x{1:x4}" -f (Split-Path $ExePath -Leaf), $machine)
}

function Get-Sha256Hex([string]$Path) {
    $sha = [System.Security.Cryptography.SHA256]::Create()
    try {
        $stream = [System.IO.File]::OpenRead($Path)
        try {
            $hashBytes = $sha.ComputeHash($stream)
        } finally {
            $stream.Dispose()
        }
    } finally {
        $sha.Dispose()
    }
    return ([System.BitConverter]::ToString($hashBytes) -replace '-', '').ToLowerInvariant()
}

function Find-Iscc {
    $cmd = Get-Command "ISCC.exe" -ErrorAction SilentlyContinue
    if ($cmd) { return $cmd.Source }
    foreach ($candidate in @(
        "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe",
        "${env:ProgramFiles}\Inno Setup 6\ISCC.exe",
        "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe"
    )) {
        if (Test-Path $candidate) { return $candidate }
    }
    return $null
}

$versionMatch = Select-String -Path "$RepoRoot\crates\zed\Cargo.toml" -Pattern '^version = "([^"]+)"$' | Select-Object -First 1
if (-not $versionMatch) {
    throw "Could not determine version from crates/zed/Cargo.toml"
}
$releaseVersion = $versionMatch.Matches[0].Groups[1].Value
if ($env:GITHUB_RUN_NUMBER) {
    $releaseVersion = "$releaseVersion.$env:GITHUB_RUN_NUMBER"
}

# Isolate our personal release build completely from official Zed installations.
$env:RELEASE_CHANNEL = "dev"
$env:ZED_RELEASE_CHANNEL = "dev"
$env:ZED_APP_DIR_NAME = "Zed Personal"
$env:ZED_DISPLAY_NAME = "Zed Personal"
$env:ZED_WINDOWS_APP_IDENTIFIER = "Zed-Personal"
$env:ZED_WINDOWS_APP_ID = "J3vb.Zed.Personal"
# Zed Personal only takes updates from these releases, never from zed.dev.
$env:ZED_PERSONAL_UPDATE_REPOSITORY = "J3vb/zed"
$env:ZED_UPDATE_EXPLANATION = "This is a personal build of Zed. Its updates are at https://github.com/J3vb/zed/releases."

# Keep release builds fast and within free GitHub runner memory/disk limits while
# compiling full opt-level=3 release binaries (cfg!(not(debug_assertions))).
$env:CARGO_INCREMENTAL = "0"
$env:CARGO_PROFILE_RELEASE_DEBUG = "0"
$env:CARGO_PROFILE_RELEASE_LTO = "false"
$env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS = "16"

$target = $archConfig.RustTarget
$cargoOutDir = Join-Path $RepoRoot "target\$target\release"

if (-not $SkipBuild) {
    Initialize-MsvcIfNeeded
    Write-Host "Building Zed Personal $releaseVersion ($target)..."
    cargo build --locked --release --target $target --package zed --package cli --bin zed --bin cli
}

$zedExe = Join-Path $cargoOutDir "zed.exe"
$cliExe = Join-Path $cargoOutDir "cli.exe"
if (-not (Test-Path $zedExe) -or -not (Test-Path $cliExe)) {
    throw "Expected release binaries not found in $cargoOutDir"
}

Assert-PeMachine $zedExe $archConfig.ExpectedMachine
Assert-PeMachine $cliExe $archConfig.ExpectedMachine

$productName = (Get-Item $zedExe).VersionInfo.ProductName
if ($productName -ne "Zed Personal") {
    throw "Expected ProductName 'Zed Personal' in zed.exe, got '$productName'"
}
Write-Host "Verified ProductName: $productName"

$outRoot = Join-Path $RepoRoot "target\personal-windows\$Architecture"
$stagingDir = Join-Path $outRoot "staging"
$conptyExtractDir = Join-Path $outRoot "conpty"
if (Test-Path $outRoot) {
    Remove-Item -Path $outRoot -Recurse -Force
}
New-Item -Path "$stagingDir\bin" -ItemType Directory -Force | Out-Null
New-Item -Path "$stagingDir\$($archConfig.OpenConsoleArch)" -ItemType Directory -Force | Out-Null

Copy-Item -Path $zedExe -Destination "$stagingDir\ZedPersonal.exe" -Force
Copy-Item -Path $cliExe -Destination "$stagingDir\bin\zed-personal.exe" -Force

# The voice chat's speech engine. The hashes belong to the sherpa-onnx version in Cargo.toml.
foreach ($speechDll in $archConfig.SpeechDlls.GetEnumerator()) {
    $speechDllPath = Join-Path $cargoOutDir $speechDll.Key
    if ((Get-Sha256Hex $speechDllPath) -ne $speechDll.Value) {
        throw "$($speechDll.Key) SHA-256 checksum mismatch"
    }
    Assert-PeMachine $speechDllPath $archConfig.ExpectedMachine
    Copy-Item -Path $speechDllPath -Destination $stagingDir -Force
}

$conptyUrl = "https://github.com/microsoft/terminal/releases/download/v1.25.3131.0/Microsoft.Windows.Console.ConPTY.1.25.261109001.nupkg"
$conptyHash = "2d4f846e9b59ab85977d4d15022c696b36e5400f6320608be1c75d3d0195fee7"
$conptyZip = Join-Path $outRoot "conpty.zip"
Write-Host "Downloading ConPTY package..."
Invoke-WebRequest -Uri $conptyUrl -OutFile $conptyZip
if ((Get-Sha256Hex $conptyZip) -ne $conptyHash) {
    throw "ConPTY package SHA-256 checksum mismatch"
}
Add-Type -AssemblyName System.IO.Compression.FileSystem
[System.IO.Compression.ZipFile]::ExtractToDirectory($conptyZip, $conptyExtractDir)
Copy-Item -Path "$conptyExtractDir\runtimes\$($archConfig.ConptyRuntime)\native\conpty.dll" -Destination "$stagingDir\conpty.dll" -Force
Copy-Item -Path "$conptyExtractDir\build\native\runtimes\$($archConfig.OpenConsoleArch)\OpenConsole.exe" -Destination "$stagingDir\$($archConfig.OpenConsoleArch)\OpenConsole.exe" -Force
Remove-Item -Path $conptyZip -Force
Remove-Item -Path $conptyExtractDir -Recurse -Force

$portableZip = Join-Path $outRoot "Zed-Personal-portable-$Architecture.zip"
[System.IO.Compression.ZipFile]::CreateFromDirectory($stagingDir, $portableZip)
Write-Host "Created portable archive: $portableZip"

$checksumEntries = @()
$iscc = if ($PortableOnly) { $null } else { Find-Iscc }
if ($iscc) {
    $setupName = "Zed-Personal-Setup-$Architecture"
    $iconFile = Join-Path $RepoRoot "crates\zed\resources\windows\app-icon-dev.ico"
    $issFile = Join-Path $RepoRoot "script\personal-windows.iss"
    $innoArgs = @(
        $issFile,
        "/dVersion=$releaseVersion",
        "/dOutputDir=$outRoot",
        "/dAppSetupName=$setupName",
        "/dStagingDir=$stagingDir",
        "/dIconFile=$iconFile",
        "/dInnoArch=$($archConfig.InnoArch)"
    )
    Write-Host "Compiling installer with Inno Setup ($iscc)..."
    & $iscc @innoArgs
    $setupExe = Join-Path $outRoot "$setupName.exe"
    if (-not (Test-Path $setupExe)) {
        throw "Expected installer was not created: $setupExe"
    }
    $hash = Get-Sha256Hex $setupExe
    $checksumEntries += "$hash  $setupName.exe"
    Write-Host "Created installer: $setupExe"
} elseif (-not $PortableOnly) {
    if ($env:CI -eq "true") {
        throw "Inno Setup (ISCC.exe) is required in CI to build the Windows installer."
    }
    Write-Warning "Inno Setup (ISCC.exe) not found; skipping installer compilation (portable ZIP is ready)."
}

$zipHash = Get-Sha256Hex $portableZip
$checksumEntries += "$zipHash  Zed-Personal-portable-$Architecture.zip"
$checksumFile = Join-Path $outRoot "SHA256SUMS.txt"
[System.IO.File]::WriteAllText($checksumFile, ($checksumEntries -join "`n") + "`n", (New-Object System.Text.UTF8Encoding($false)))
Write-Host "Wrote checksums to $checksumFile"
