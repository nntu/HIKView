<#
.SYNOPSIS
    Build, check, test, and package HikView on Windows.

.DESCRIPTION
    Windows build script for HikView (Rust + eframe/glow + dynamic libmpv).
    Defaults to targeting x86_64-pc-windows-msvc with --locked per AGENTS.md.
    Optionally runs fmt/check/clippy/test, stages libmpv-2.dll/mpv-2.dll next to
    built binaries, packages a runnable dist folder, or launches the app/example.

.PARAMETER Release
    Build using the Cargo release profile.

.PARAMETER Check
    Run cargo fmt --check, cargo check, cargo clippy (-D warnings), and cargo test
    before building all targets.

.PARAMETER Test
    Run cargo test before building all targets.

.PARAMETER Package
    Stage built executables, config/example.json, README.md, and libmpv DLL (if found)
    into DistDir (default: dist\windows-x64).

.PARAMETER Sign
    Sign built Windows executables with a local self-signed Code Signing certificate
    (creates one automatically if missing) and stage the public .cer + install-cert.ps1.

.PARAMETER Clean
    Run cargo clean before building.

.PARAMETER Run
    Run the main hikview executable after building.

.PARAMETER RunExample
    Run a Cargo example after building (e.g. -RunExample media_poc).

.PARAMETER MpvDir
    Directory containing libmpv-2.dll or mpv-2.dll to copy next to built binaries.
    Falls back to $env:MPV_LIB_DIR, .\libs, .\assets, .\vendor, .\third_party\mpv, and PATH.

.PARAMETER Target
    Rust target triple (default: x86_64-pc-windows-msvc). Pass "" to use the host default.

.PARAMETER DistDir
    Destination directory when -Package is specified (default: .\dist\windows-x64).

.PARAMETER NoLocked
    Omit --locked from Cargo invocations.

.EXAMPLE
    .\build.ps1
    Builds all targets in Debug mode for x86_64-pc-windows-msvc.

.EXAMPLE
    .\build.ps1 -Release -Check -Package
    Runs fmt/check/clippy/test, builds Release binaries, and stages dist\windows-x64.

.EXAMPLE
    .\build.ps1 -RunExample media_poc -MpvDir C:\tools\mpv
    Builds, copies libmpv-2.dll from C:\tools\mpv, and launches examples\media_poc.
#>
[CmdletBinding()]
param(
    [switch]$Release,
    [switch]$Check,
    [switch]$Test,
    [switch]$Package,
    [switch]$Sign,
    [switch]$Clean,
    [switch]$Run,
    [string]$RunExample = "",
    [string]$MpvDir = "",
    [string]$Target = "x86_64-pc-windows-msvc",
    [string]$DistDir = "",
    [switch]$NoLocked
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

function Write-Step {
    param([string]$Message)
    Write-Host "==> $Message" -ForegroundColor Cyan
}

function Write-Warn {
    param([string]$Message)
    Write-Host "[WARN] $Message" -ForegroundColor Yellow
}

function Invoke-Cargo {
    param([string[]]$CargoArgs)
    Write-Host "  cargo $($CargoArgs -join ' ')" -ForegroundColor DarkGray
    & cargo @CargoArgs
    if ($LASTEXITCODE -ne 0) {
        throw "Command failed (exit code $LASTEXITCODE): cargo $($CargoArgs -join ' ')"
    }
}

function Expand-MpvArchiveIfNeeded {
    param([string]$LibsDir)

    if (-not (Test-Path -LiteralPath $LibsDir -PathType Container)) {
        return
    }

    $dllNames = @("libmpv-2.dll", "mpv-2.dll")
    foreach ($name in $dllNames) {
        if (Test-Path -LiteralPath (Join-Path $LibsDir $name) -PathType Leaf) {
            return
        }
    }

    $sevenZipArchive = Get-ChildItem -LiteralPath $LibsDir -Filter "*.7z" -File -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($null -ne $sevenZipArchive) {
        Write-Step "Extracting $($sevenZipArchive.Name) into $LibsDir"
        $sevenZipExe = Get-Command "7z" -ErrorAction SilentlyContinue
        if ($null -eq $sevenZipExe) {
            $std7z = Join-Path $env:ProgramFiles "7-Zip\7z.exe"
            if (Test-Path -LiteralPath $std7z -PathType Leaf) {
                $sevenZipExe = $std7z
            }
        }
        if ($null -ne $sevenZipExe) {
            & $sevenZipExe x "-o$LibsDir" -y $sevenZipArchive.FullName | Out-Null
            if ($LASTEXITCODE -ne 0) {
                throw "7z failed extracting $($sevenZipArchive.FullName)"
            }
        }
        else {
            & tar -xf $sevenZipArchive.FullName -C $LibsDir
            if ($LASTEXITCODE -ne 0) {
                throw "tar failed extracting $($sevenZipArchive.FullName). Install 7-Zip or use Windows 11 tar."
            }
        }
        return
    }

    $zipArchive = Get-ChildItem -LiteralPath $LibsDir -Filter "*.zip" -File -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($null -ne $zipArchive) {
        Write-Step "Extracting $($zipArchive.Name) into $LibsDir"
        Expand-Archive -LiteralPath $zipArchive.FullName -DestinationPath $LibsDir -Force
    }
}

function Find-MpvDll {
    param(
        [string]$RepoRoot,
        [string]$ExplicitDir
    )

    $dllNames = @("libmpv-2.dll", "mpv-2.dll")

    if (-not [string]::IsNullOrWhiteSpace($ExplicitDir)) {
        if (-not (Test-Path -LiteralPath $ExplicitDir -PathType Container)) {
            throw "Specified -MpvDir does not exist: $ExplicitDir"
        }
        foreach ($name in $dllNames) {
            $candidate = Join-Path $ExplicitDir $name
            if (Test-Path -LiteralPath $candidate -PathType Leaf) {
                return $candidate
            }
        }
        throw "Neither libmpv-2.dll nor mpv-2.dll was found in -MpvDir: $ExplicitDir"
    }

    $libsDir = Join-Path $RepoRoot "libs"
    Expand-MpvArchiveIfNeeded -LibsDir $libsDir

    $searchDirs = New-Object System.Collections.Generic.List[string]
    if (-not [string]::IsNullOrWhiteSpace($env:MPV_LIB_DIR)) {
        $searchDirs.Add($env:MPV_LIB_DIR)
    }
    $searchDirs.Add($libsDir)
    $searchDirs.Add((Join-Path $RepoRoot "assets"))
    $searchDirs.Add((Join-Path $RepoRoot "vendor"))
    $searchDirs.Add((Join-Path $RepoRoot "third_party\mpv"))

    if (-not [string]::IsNullOrWhiteSpace($env:PATH)) {
        foreach ($p in ($env:PATH -split ";")) {
            if (-not [string]::IsNullOrWhiteSpace($p)) {
                $searchDirs.Add($p.Trim())
            }
        }
    }

    foreach ($dir in $searchDirs) {
        if (Test-Path -LiteralPath $dir -PathType Container) {
            foreach ($name in $dllNames) {
                $candidate = Join-Path $dir $name
                if (Test-Path -LiteralPath $candidate -PathType Leaf) {
                    return $candidate
                }
            }
        }
    }

    return $null
}

function Assert-NativeCompiler {
    param([string]$TargetTriple)

    if ($TargetTriple -like "*msvc*") {
        $cl = Get-Command "cl.exe" -ErrorAction SilentlyContinue
        if ($null -ne $cl) {
            return
        }

        $vswhere = Join-Path ${env:ProgramFiles(x86)} "Microsoft Visual Studio\Installer\vswhere.exe"
        if (Test-Path -LiteralPath $vswhere -PathType Leaf) {
            $vsPath = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
            if ($LASTEXITCODE -eq 0 -and -not [string]::IsNullOrWhiteSpace($vsPath)) {
                return
            }
        }

        throw "MSVC C/C++ build tools not found. Install Visual Studio Build Tools with 'Desktop development with C++' or pass -Target x86_64-pc-windows-gnu."
    }

    if ($TargetTriple -like "*gnu*") {
        $gcc = Get-Command "gcc.exe" -ErrorAction SilentlyContinue
        if ($null -eq $gcc) {
            throw "MinGW gcc.exe not found in PATH for target '$TargetTriple'. Install MinGW-w64 or use -Target x86_64-pc-windows-msvc."
        }
    }
}

Push-Location $PSScriptRoot
try {
    $repoRoot = $PSScriptRoot

    Write-Step "Checking Rust toolchain"
    if ($null -eq (Get-Command "cargo" -ErrorAction SilentlyContinue)) {
        throw "cargo not found in PATH. Install Rust via https://rustup.rs/."
    }
    if ($null -eq (Get-Command "rustc" -ErrorAction SilentlyContinue)) {
        throw "rustc not found in PATH. Install Rust via https://rustup.rs/."
    }

    $effectiveTarget = $Target.Trim()
    if (-not [string]::IsNullOrWhiteSpace($effectiveTarget)) {
        $rustup = Get-Command "rustup" -ErrorAction SilentlyContinue
        if ($null -ne $rustup) {
            $installedTargets = & rustup target list --installed
            if ($LASTEXITCODE -eq 0 -and ($installedTargets -notcontains $effectiveTarget)) {
                Write-Step "Installing missing Rust target '$effectiveTarget'"
                & rustup target add $effectiveTarget
                if ($LASTEXITCODE -ne 0) {
                    throw "Failed to install Rust target '$effectiveTarget'."
                }
            }
        }
        Assert-NativeCompiler -TargetTriple $effectiveTarget
    }

    $lockedArgs = @()
    if (-not $NoLocked) {
        $lockedArgs += "--locked"
    }

    $targetArgs = @()
    if (-not [string]::IsNullOrWhiteSpace($effectiveTarget)) {
        $targetArgs += @("--target", $effectiveTarget)
    }

    $profileName = if ($Release) { "release" } else { "debug" }
    $profileArgs = if ($Release) { @("--release") } else { @() }

    if ($Clean) {
        Write-Step "Cleaning target directory"
        Invoke-Cargo @("clean")
    }

    $buildNumPath = Join-Path $repoRoot "build_number.txt"
    $currentBuild = 0
    if (Test-Path -LiteralPath $buildNumPath -PathType Leaf) {
        $rawNum = (Get-Content -LiteralPath $buildNumPath -Raw).Trim()
        if ($rawNum -match '^\d+$') {
            $currentBuild = [int]$rawNum
        }
    }
    $nextBuild = $currentBuild + 1
    Set-Content -LiteralPath $buildNumPath -Value "$nextBuild" -NoNewline -Encoding ascii
    Write-Step "Build version: 0.1.0.$nextBuild"

    if ($Check) {
        Write-Step "Checking formatting (cargo fmt)"
        Invoke-Cargo @("fmt", "--all", "--", "--check")

        Write-Step "Running cargo check"
        Invoke-Cargo (@("check", "--all-targets") + $lockedArgs + $targetArgs)

        Write-Step "Running cargo clippy"
        Invoke-Cargo (@("clippy", "--all-targets") + $lockedArgs + $targetArgs + @("--", "-D", "warnings"))

        Write-Step "Running unit & integration tests"
        Invoke-Cargo (@("test") + $lockedArgs + $targetArgs)
    }
    elseif ($Test) {
        Write-Step "Running unit & integration tests"
        Invoke-Cargo (@("test") + $lockedArgs + $targetArgs)
    }

    $buildExamples = (-not $Release) -or (-not [string]::IsNullOrWhiteSpace($RunExample))
    if ($buildExamples) {
        Write-Step "Building all targets ($profileName)"
        Invoke-Cargo (@("build", "--all-targets") + $profileArgs + $lockedArgs + $targetArgs)
    }
    else {
        Write-Step "Building release binary hikview ($profileName)"
        Invoke-Cargo (@("build", "--bin", "hikview") + $profileArgs + $lockedArgs + $targetArgs)
    }

    $outDir = if ([string]::IsNullOrWhiteSpace($effectiveTarget)) {
        Join-Path $repoRoot "target\$profileName"
    }
    else {
        Join-Path $repoRoot "target\$effectiveTarget\$profileName"
    }
    $examplesOutDir = Join-Path $outDir "examples"

    $mpvDll = Find-MpvDll -RepoRoot $repoRoot -ExplicitDir $MpvDir
    if ($null -ne $mpvDll) {
        $dllName = Split-Path $mpvDll -Leaf
        Write-Step "Staging $dllName into libs\ under build output"
        if (Test-Path -LiteralPath $outDir -PathType Container) {
            $outLibs = Join-Path $outDir "libs"
            New-Item -ItemType Directory -Path $outLibs -Force | Out-Null
            Copy-Item -LiteralPath $mpvDll -Destination (Join-Path $outLibs $dllName) -Force
        }
        if (Test-Path -LiteralPath $examplesOutDir -PathType Container) {
            $exLibs = Join-Path $examplesOutDir "libs"
            New-Item -ItemType Directory -Path $exLibs -Force | Out-Null
            Copy-Item -LiteralPath $mpvDll -Destination (Join-Path $exLibs $dllName) -Force
        }
    }
    else {
        Write-Warn "libmpv-2.dll / mpv-2.dll not found. Build succeeded, but runtime launch requires libmpv-2.dll (or mpv-2.dll) next to the .exe or on PATH (see README.md)."
    }

    $configIniPath = Join-Path $repoRoot "config.ini"
    if ((Test-Path -LiteralPath $configIniPath -PathType Leaf) -and (Test-Path -LiteralPath $outDir -PathType Container)) {
        Copy-Item -LiteralPath $configIniPath -Destination (Join-Path $outDir "config.ini") -Force
    }

    $configPocIniPath = Join-Path $repoRoot "config_poc.ini"
    if ($buildExamples -and (Test-Path -LiteralPath $configPocIniPath -PathType Leaf)) {
        if (Test-Path -LiteralPath $outDir -PathType Container) {
            Copy-Item -LiteralPath $configPocIniPath -Destination (Join-Path $outDir "config_poc.ini") -Force
        }
        if (Test-Path -LiteralPath $examplesOutDir -PathType Container) {
            Copy-Item -LiteralPath $configPocIniPath -Destination (Join-Path $examplesOutDir "config_poc.ini") -Force
        }
    }

    $langSrcDir = Join-Path $repoRoot "language"
    if ((Test-Path -LiteralPath $langSrcDir -PathType Container) -and (Test-Path -LiteralPath $outDir -PathType Container)) {
        $outLangDir = Join-Path $outDir "language"
        New-Item -ItemType Directory -Path $outLangDir -Force | Out-Null
        Copy-Item -Path (Join-Path $langSrcDir "*.json") -Destination $outLangDir -Force -ErrorAction SilentlyContinue
    }

    if ($Package) {
        $stageDir = if ([string]::IsNullOrWhiteSpace($DistDir)) {
            Join-Path $repoRoot "dist\windows-x64"
        }
        else {
            $DistDir
        }

        Write-Step "Packaging Windows artifacts to $stageDir"
        if (-not (Test-Path -LiteralPath $stageDir -PathType Container)) {
            New-Item -ItemType Directory -Path $stageDir -Force | Out-Null
        }

        $mainExe = Join-Path $outDir "hikview.exe"
        if (-not (Test-Path -LiteralPath $mainExe -PathType Leaf)) {
            throw "Expected binary not found: $mainExe"
        }
        Copy-Item -LiteralPath $mainExe -Destination (Join-Path $stageDir "hikview.exe") -Force

        $pocExe = Join-Path $examplesOutDir "media_poc.exe"
        $stagePocExe = Join-Path $stageDir "media_poc.exe"
        $stagePocIni = Join-Path $stageDir "config_poc.ini"
        if ($Release) {
            # Release packages must not ship example/POC binaries or POC configs.
            if (Test-Path -LiteralPath $stagePocExe -PathType Leaf) {
                Remove-Item -LiteralPath $stagePocExe -Force
            }
            if (Test-Path -LiteralPath $stagePocIni -PathType Leaf) {
                Remove-Item -LiteralPath $stagePocIni -Force
            }
        }
        elseif (Test-Path -LiteralPath $pocExe -PathType Leaf) {
            Copy-Item -LiteralPath $pocExe -Destination $stagePocExe -Force
        }

        if ($null -ne $mpvDll) {
            $dllName = Split-Path $mpvDll -Leaf
            $stageLibs = Join-Path $stageDir "libs"
            New-Item -ItemType Directory -Path $stageLibs -Force | Out-Null
            Copy-Item -LiteralPath $mpvDll -Destination (Join-Path $stageLibs $dllName) -Force
            $rootDll = Join-Path $stageDir $dllName
            if (Test-Path -LiteralPath $rootDll -PathType Leaf) {
                Remove-Item -LiteralPath $rootDll -Force
            }
        }

        $readmePath = Join-Path $repoRoot "README.md"
        if (Test-Path -LiteralPath $readmePath -PathType Leaf) {
            Copy-Item -LiteralPath $readmePath -Destination (Join-Path $stageDir "README.md") -Force
        }

        if (Test-Path -LiteralPath $configIniPath -PathType Leaf) {
            Copy-Item -LiteralPath $configIniPath -Destination (Join-Path $stageDir "config.ini") -Force
        }

        if ((-not $Release) -and (Test-Path -LiteralPath $configPocIniPath -PathType Leaf)) {
            Copy-Item -LiteralPath $configPocIniPath -Destination (Join-Path $stageDir "config_poc.ini") -Force
        }

        if (Test-Path -LiteralPath $langSrcDir -PathType Container) {
            $stageLangDir = Join-Path $stageDir "language"
            New-Item -ItemType Directory -Path $stageLangDir -Force | Out-Null
            Copy-Item -Path (Join-Path $langSrcDir "*.json") -Destination $stageLangDir -Force -ErrorAction SilentlyContinue
        }

        $exampleCfg = Join-Path $repoRoot "config\example.json"
        if (Test-Path -LiteralPath $exampleCfg -PathType Leaf) {
            $cfgOutDir = Join-Path $stageDir "config"
            if (-not (Test-Path -LiteralPath $cfgOutDir -PathType Container)) {
                New-Item -ItemType Directory -Path $cfgOutDir -Force | Out-Null
            }
            Copy-Item -LiteralPath $exampleCfg -Destination (Join-Path $cfgOutDir "example.json") -Force
        }

        Write-Host "  Packaged files in $stageDir" -ForegroundColor Green
    }

    if ($Sign) {
        $signScript = Join-Path $repoRoot "scripts\sign-windows.ps1"
        if (-not (Test-Path -LiteralPath $signScript -PathType Leaf)) {
            throw "Sign script not found: $signScript"
        }

        $filesToSign = New-Object System.Collections.Generic.List[string]
        $outMainExe = Join-Path $outDir "hikview.exe"
        if (Test-Path -LiteralPath $outMainExe -PathType Leaf) { $filesToSign.Add($outMainExe) }
        $outPocExe = Join-Path $examplesOutDir "media_poc.exe"
        if ($buildExamples -and (Test-Path -LiteralPath $outPocExe -PathType Leaf)) { $filesToSign.Add($outPocExe) }

        $cerOut = ""
        if ($Package) {
            $stageDir = if ([string]::IsNullOrWhiteSpace($DistDir)) {
                Join-Path $repoRoot "dist\windows-x64"
            }
            else {
                $DistDir
            }
            $distMain = Join-Path $stageDir "hikview.exe"
            if (Test-Path -LiteralPath $distMain -PathType Leaf) { $filesToSign.Add($distMain) }
            $distPoc = Join-Path $stageDir "media_poc.exe"
            if (Test-Path -LiteralPath $distPoc -PathType Leaf) { $filesToSign.Add($distPoc) }
            $cerOut = Join-Path $stageDir "HikView-SelfSign.cer"
        }

        & $signScript -Files $filesToSign.ToArray() -PublicCerOut $cerOut
        if ($LASTEXITCODE -ne 0) {
            throw "Code signing failed (exit code $LASTEXITCODE)"
        }
    }

    if ($Run) {
        $exePath = Join-Path $outDir "hikview.exe"
        Write-Step "Running $exePath"
        & $exePath
        if ($LASTEXITCODE -ne 0) {
            throw "hikview.exe exited with code $LASTEXITCODE"
        }
    }
    elseif (-not [string]::IsNullOrWhiteSpace($RunExample)) {
        $exampleExe = Join-Path $examplesOutDir "$RunExample.exe"
        if (-not (Test-Path -LiteralPath $exampleExe -PathType Leaf)) {
            throw "Example binary not found: $exampleExe"
        }
        Write-Step "Running example $exampleExe"
        & $exampleExe
        if ($LASTEXITCODE -ne 0) {
            throw "$RunExample.exe exited with code $LASTEXITCODE"
        }
    }

    Write-Step "Done ($profileName build in $outDir)"
}
finally {
    Pop-Location
}
