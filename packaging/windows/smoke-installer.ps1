# Install the Inno Setup installer silently for the current user, check what it installed, then
# uninstall it and require that nothing is left. Used by ci.yml and release-bundle.yml.
param(
  [Parameter(Mandatory)][string]$Installer,
  [Parameter(Mandatory)][string]$Version,
  # SHA-256 of the vc_redist.x64.exe that the installer must embed.
  [ValidatePattern('^$|^[0-9a-fA-F]{64}$')][string]$VcRedistSha256 = '',
  [Parameter(Mandatory)][string]$WorkDir,
  [switch]$RunE2E,
  [ValidatePattern('^$|^[0-9]+\.[0-9]+\.[0-9]+$')][string]$ExpectedNodeVersion = '',
  [string]$PythonExe = 'python',
  [switch]$KeepE2EWorkDir,
  [string]$E2EJsonReport = '',
  [switch]$AllowUnpinnedVcRedist,
  [int]$UninstallTimeoutSeconds = 30
)
$ErrorActionPreference = 'Stop'

if ([string]::IsNullOrWhiteSpace($VcRedistSha256) -and -not $AllowUnpinnedVcRedist) {
  Write-Output '::error::VcRedistSha256 is required unless -AllowUnpinnedVcRedist is explicitly passed.'
  exit 1
}

$requiredFiles = @(
  'bin\zonda-ui.exe',
  'bin\zondad.exe',
  'bin\zonda.exe',
  'bin\curl-ca-bundle.crt',
  'share\doc\zonda-ui\LICENSE',
  'share\doc\zonda-ui\LICENSE-CC0-1.0.txt',
  'share\zonda-ui\library\index.json',
  'share\zonda-ui\library\LICENSE-CC0-1.0.txt',
  'share\doc\zonda-ui\LICENSE-FFMPEG.txt'
)
$requiredDlls = @('avcodec-*.dll', 'avformat-*.dll', 'avutil-*.dll', 'swscale-*.dll', 'swresample-*.dll', 'libcurl*.dll')

$installerPath = (Resolve-Path -LiteralPath $Installer).ProviderPath
$installDir = Join-Path $WorkDir 'zonda-smoke-installed'
$installLog = Join-Path $WorkDir 'zonda-smoke-install.log'
# An earlier run's files must not stand in for this one's.
foreach ($stale in @($installDir, $installLog)) {
  if (Test-Path -LiteralPath $stale) { Remove-Item -LiteralPath $stale -Recurse -Force }
}

$installProc = Start-Process -FilePath $installerPath -ArgumentList @(
  '/VERYSILENT',
  '/SUPPRESSMSGBOXES',
  '/NORESTART',
  '/CURRENTUSER',
  "/DIR=`"$installDir`"",
  "/LOG=`"$installLog`""
) -Wait -PassThru
if ($installProc.ExitCode -ne 0) {
  if (Test-Path -LiteralPath $installLog) { Get-Content -LiteralPath $installLog | Select-Object -Last 60 }
  Write-Output "::error::Silent per-user installer exited with code $($installProc.ExitCode)"
  exit 1
}

$errors = @()
$binDir = Join-Path $installDir 'bin'
foreach ($file in $requiredFiles) {
  if (-not (Test-Path -LiteralPath (Join-Path $installDir $file) -PathType Leaf)) {
    $errors += "Installed directory missing required file: $file"
  }
}
foreach ($pattern in $requiredDlls) {
  if (@(Get-ChildItem -Path (Join-Path $binDir $pattern) -File -ErrorAction SilentlyContinue).Count -eq 0) {
    $errors += "Installed directory missing required runtime DLL matching bin\$pattern"
  }
}

$libraryDir = Join-Path $installDir 'share\zonda-ui\library'
$libraryIndex = Join-Path $libraryDir 'index.json'
if (Test-Path -LiteralPath $libraryIndex -PathType Leaf) {
  try {
    $libData = Get-Content -LiteralPath $libraryIndex -Raw | ConvertFrom-Json
    $expectedHashes = [System.Collections.Generic.HashSet[string]]::new()
    foreach ($item in @($libData.items)) {
      foreach ($part in @('file', 'thumbnail', 'preview')) {
        if ($null -ne $item.$part -and -not [string]::IsNullOrWhiteSpace($item.$part.sha256)) {
          [void]$expectedHashes.Add($item.$part.sha256)
        }
      }
    }
    if ($expectedHashes.Count -eq 0) {
      $errors += 'Installed starter library index.json lists no media files'
    } else {
      $missingMedia = @($expectedHashes | Where-Object { -not (Test-Path -LiteralPath (Join-Path $libraryDir $_) -PathType Leaf) })
      if ($missingMedia.Count -gt 0) {
        $errors += "Installed starter library is missing $($missingMedia.Count) of $($expectedHashes.Count) media file(s)"
      }
      $actualCount = @(Get-ChildItem -LiteralPath $libraryDir -Force -File -ErrorAction SilentlyContinue).Count
      if ($actualCount -ne ($expectedHashes.Count + 2)) {
        $errors += "Installed starter library has $actualCount file(s), expected $($expectedHashes.Count + 2)"
      }
    }
  } catch {
    $errors += "Installed starter library index.json could not be parsed: $_"
  }
}

# zonda.iss logs the digest its compiler took of the embedded file.
if (-not (Test-Path -LiteralPath $installLog -PathType Leaf)) {
  $errors += 'Installer wrote no log, so its vc_redist.x64.exe cannot be checked'
} elseif (-not [string]::IsNullOrWhiteSpace($VcRedistSha256)) {
  $digestLine = "Bundled vc_redist.x64.exe SHA-256: $($VcRedistSha256.ToLowerInvariant())"
  if (-not (Select-String -LiteralPath $installLog -SimpleMatch $digestLine -Quiet)) {
    $errors += "Installer does not embed the expected vc_redist.x64.exe (log lacks '$digestLine')"
  }
} elseif (-not (Select-String -LiteralPath $installLog -Pattern 'Bundled vc_redist\.x64\.exe SHA-256:\s*[0-9a-fA-F]{64}' -Quiet)) {
  $errors += 'Installer log lacks a valid Bundled vc_redist.x64.exe SHA-256 line'
}

$zonda = Join-Path $binDir 'zonda.exe'
if (Test-Path -LiteralPath $zonda -PathType Leaf) {
  $savedPath = $env:PATH
  try {
    $env:PATH = "$env:SystemRoot\System32;$env:SystemRoot"
    # -join keeps a crash with no output an empty string, so the exit code is still reported.
    $banner = ((& $zonda --version) -join "`n").Trim()
    if ($LASTEXITCODE -ne 0 -or $banner -ne "zonda $Version") {
      $errors += "Installed zonda.exe --version mismatch (exit=$LASTEXITCODE, out='$banner', expected='zonda $Version')"
    }
  } catch {
    $errors += "Installed zonda.exe did not start: $_"
  } finally {
    $env:PATH = $savedPath
  }
}

if ($RunE2E) {
  $verifyScript = Join-Path (Split-Path $PSScriptRoot -Parent) 'verify-installed-bundle.py'
  if (-not (Test-Path -LiteralPath $verifyScript -PathType Leaf)) {
    $errors += "Missing installed-bundle E2E script: $verifyScript"
  } else {
    $e2eWorkDir = Join-Path $WorkDir 'zonda-smoke-e2e'
    if (Test-Path -LiteralPath $e2eWorkDir) { Remove-Item -LiteralPath $e2eWorkDir -Recurse -Force }
    $e2eArgs = @(
      $verifyScript,
      '--bin-dir', $binDir,
      '--expected-version', $Version,
      '--work-dir', $e2eWorkDir,
      '--system32-only-path'
    )
    if (-not [string]::IsNullOrWhiteSpace($ExpectedNodeVersion)) {
      $e2eArgs += @('--expected-node-version', $ExpectedNodeVersion)
    }
    if (-not [string]::IsNullOrWhiteSpace($E2EJsonReport)) {
      $e2eArgs += @('--json-report', $E2EJsonReport)
    }
    & $PythonExe @e2eArgs
    if ($LASTEXITCODE -ne 0) {
      $errors += "Installed-bundle E2E verification failed under System32-only PATH (exit=$LASTEXITCODE)"
    }
    if (-not $KeepE2EWorkDir -and (Test-Path -LiteralPath $e2eWorkDir)) {
      Remove-Item -LiteralPath $e2eWorkDir -Recurse -Force -ErrorAction SilentlyContinue
    }
  }
}

$uninstaller = Join-Path $installDir 'unins000.exe'
if (-not (Test-Path -LiteralPath $uninstaller -PathType Leaf)) {
  $errors += 'Installed directory missing uninstaller unins000.exe'
} else {
  $uninstallProc = Start-Process -FilePath $uninstaller -ArgumentList @('/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART') -Wait -PassThru
  if ($uninstallProc.ExitCode -ne 0) {
    $errors += "Silent uninstaller exited with code $($uninstallProc.ExitCode)"
  } else {
    # The uninstaller deletes itself from a temporary copy that can briefly outlive it.
    $deadline = (Get-Date).AddSeconds($UninstallTimeoutSeconds)
    do {
      $leftover = @(Get-ChildItem -LiteralPath $installDir -Recurse -Force -File -ErrorAction SilentlyContinue)
      if ($leftover.Count -eq 0) { break }
      Start-Sleep -Milliseconds 500
    } while ((Get-Date) -lt $deadline)
    if ($leftover.Count -ne 0) {
      $names = ($leftover | Select-Object -First 10 -ExpandProperty FullName) -join ', '
      $errors += "Silent uninstaller left $($leftover.Count) installed file(s): $names"
    }
  }
}

# Fallback cleanup only: every result above is already recorded.
if (Test-Path -LiteralPath $installDir) {
  Remove-Item -LiteralPath $installDir -Recurse -Force -ErrorAction SilentlyContinue
}
if ($errors.Count -ne 0) {
  foreach ($message in $errors) { Write-Output "::error::$message" }
  exit 1
}
Write-Output "Verified silent per-user install and uninstall of $installerPath"
exit 0
