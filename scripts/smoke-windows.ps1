param(
  [string]$ArtifactDir = "release\windows-x64",
  [string]$EvidenceDir = "smoke-evidence",
  [string]$ExpectedCommit = "",
  [string]$ExpectedTag = "v1.0.2",
  [string]$ExpectedVersion = "1.0.2",
  [int]$ExpectedBuild = 250
)

$ErrorActionPreference = "Stop"

New-Item -ItemType Directory -Force -Path $EvidenceDir | Out-Null
$logPath = Join-Path $EvidenceDir "smoke.log"
$tempRoot = if ($env:RUNNER_TEMP) { $env:RUNNER_TEMP } else { [IO.Path]::GetTempPath() }
$realLocalAppData = $env:LOCALAPPDATA

function Write-Log([string]$message) {
  $line = "$(Get-Date -Format o) $message"
  Write-Host $line
  Add-Content -Path $logPath -Value $line -Encoding utf8
}

function Assert-True([bool]$condition, [string]$message) {
  if (-not $condition) { throw $message }
}

function Get-Signtool {
  $kits = Join-Path ${env:ProgramFiles(x86)} "Windows Kits\10\bin"
  if (Test-Path $kits) {
    $candidate = Get-ChildItem $kits -Filter signtool.exe -Recurse -ErrorAction SilentlyContinue |
      Where-Object { $_.FullName -match '\\x64\\signtool\.exe$' } |
      Sort-Object FullName -Descending |
      Select-Object -First 1
    if ($candidate) { return $candidate.FullName }
  }
  $command = Get-Command signtool.exe -ErrorAction SilentlyContinue
  if ($command) { return $command.Source }
  throw "signtool.exe not found"
}

function Test-ArtifactMetadata {
  $statusPath = Join-Path $ArtifactDir "release-status.json"
  if (-not (Test-Path $statusPath)) {
    $statusPath = Join-Path $ArtifactDir "release-status.windows-x64.json"
  }
  Assert-True (Test-Path $statusPath) "missing release-status.json or release-status.windows-x64.json"
  $status = Get-Content $statusPath -Raw | ConvertFrom-Json
  Assert-True ($status.platform -eq "windows-x64") "release-status platform mismatch: $($status.platform)"
  if ($status.mode -eq "internal") {
    Assert-True ($status.distribution -eq "internal") "release-status distribution mismatch: $($status.distribution)"
    Assert-True ($status.signing -eq "self-signed") "release-status signing mismatch: $($status.signing)"
    Assert-True ($status.signed -eq $true) "release-status signed is not true"
    Assert-True ($status.notarized -eq $false) "internal Windows release must not be notarized"
    Assert-True ($status.release_eligible -eq $false) "internal Windows release must not be release_eligible"
    Assert-True ($status.signing_thumbprint -match '^[0-9A-Fa-f]{40}$') "release-status signing_thumbprint is invalid"
  } else {
    Assert-True ($status.mode -eq "public") "release-status mode mismatch: $($status.mode)"
    Assert-True ($status.release_eligible -eq $true) "release-status release_eligible is not true"
    Assert-True ($status.signed -eq $true) "release-status signed is not true"
  }
  Assert-True ($ExpectedCommit -match '^[0-9a-f]{40}$') "ExpectedCommit must be a full lowercase 40-character commit SHA"
  Assert-True ($status.commit -eq $ExpectedCommit) "release-status commit mismatch: $($status.commit)"
  Assert-True ($status.version -eq $ExpectedVersion) "release-status version mismatch: $($status.version)"
  Assert-True ($status.tag -eq $ExpectedTag) "release-status tag mismatch: $($status.tag)"
  Write-Log "release-status.json OK (commit=$($status.commit), tag=$($status.tag), version=$($status.version))"
  $script:ReleaseStatus = $status

  $sumPath = Join-Path $ArtifactDir "SHA256SUMS.windows-x64"
  Assert-True (Test-Path $sumPath) "missing SHA256SUMS.windows-x64"
  $count = 0
  foreach ($line in Get-Content $sumPath) {
    if ([string]::IsNullOrWhiteSpace($line)) { continue }
    if ($line -notmatch '^([0-9a-f]{64})  (.+)$') { throw "invalid checksum row: $line" }
    $expected = $Matches[1]
    $name = $Matches[2]
    $target = Join-Path $ArtifactDir $name
    Assert-True (Test-Path $target) "missing checksummed file: $name"
    $actual = (Get-FileHash -Path $target -Algorithm SHA256).Hash.ToLowerInvariant()
    Assert-True ($actual -eq $expected) "checksum mismatch: $name"
    $count += 1
  }
  Assert-True ($count -ge 3) "expected at least 3 checksummed artifacts, got $count"
  Write-Log "SHA256SUMS.windows-x64 OK ($count files)"
}

function Test-ArtifactSignatures([object]$Status) {
  $files = @(Get-ChildItem -Path $ArtifactDir -File | Where-Object { $_.Extension -in ".exe", ".msi" })
  Assert-True ($files.Count -ge 3) "expected at least 3 signed artifacts, got $($files.Count)"
  if ($Status.mode -eq "internal") {
    $helper = Join-Path $PSScriptRoot "verify-windows-authenticode.ps1"
    Assert-True (Test-Path $helper) "missing Windows Authenticode helper: $helper"
    foreach ($file in $files) {
      & $helper -Path $file.FullName -ExpectedThumbprint $Status.signing_thumbprint -Mode internal | Out-Null
    }
    Write-Log "internal self-signed Authenticode signatures OK ($($files.Count) files)"
    return
  }
  $signtool = Get-Signtool
  foreach ($file in $files) {
    & $signtool verify /pa /v $file.FullName | Out-Null
    Assert-True ($LASTEXITCODE -eq 0) "signtool verify failed: $($file.Name)"
  }
  Write-Log "Authenticode signatures OK ($($files.Count) files)"
}

function Find-InstallDir([string[]]$hints) {
  foreach ($hint in $hints) {
    if ($hint -and (Test-Path (Join-Path $hint "skill-mcp-studio.exe"))) { return $hint }
  }
  $roots = @(
    "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\*",
    "HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall\*",
    "HKLM:\Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\*"
  )
  foreach ($root in $roots) {
    foreach ($entry in @(Get-ItemProperty $root -ErrorAction SilentlyContinue | Where-Object { $_.DisplayName -like "*skill-mcp-studio*" })) {
      if ($entry.InstallLocation) {
        $location = $entry.InstallLocation.Trim('"')
        if (Test-Path (Join-Path $location "skill-mcp-studio.exe")) { return $location }
      }
    }
  }
  return $null
}

function Set-IsolatedProfile([string]$name) {
  $smoke = Join-Path $tempRoot $name
  if (Test-Path $smoke) { Remove-Item -Recurse -Force $smoke }
  foreach ($dir in @(
    $smoke,
    (Join-Path $smoke "AppData\Roaming"),
    (Join-Path $smoke "AppData\Local"),
    (Join-Path $smoke "studio"),
    (Join-Path $smoke "codex")
  )) { New-Item -ItemType Directory -Force -Path $dir | Out-Null }
  $env:USERPROFILE = $smoke
  $env:HOME = $smoke
  $env:APPDATA = Join-Path $smoke "AppData\Roaming"
  $env:LOCALAPPDATA = Join-Path $smoke "AppData\Local"
  $env:SKILL_MCP_STUDIO_HOME = Join-Path $smoke "studio"
  $env:CODEX_HOME = Join-Path $smoke "codex"
  return $smoke
}

function Invoke-CliSmoke([string]$cliPath, [string]$label) {
  Assert-True (Test-Path $cliPath) "missing CLI: $cliPath"
  $null = Set-IsolatedProfile ("smoke-cli-" + $label)
  $versionText = (& $cliPath --version --format json | Out-String)
  Assert-True ($LASTEXITCODE -eq 0) "CLI --version failed: $label"
  $actual = $versionText | ConvertFrom-Json
  foreach ($key in @("version", "semver_ok", "build", "build_number", "full")) {
    Assert-True ($actual.PSObject.Properties.Name -contains $key) "missing version field $key ($label)"
  }
  Assert-True ($actual.version -eq $ExpectedVersion) "version mismatch ($label): $($actual.version)"
  Assert-True ($actual.build -eq $ExpectedBuild) "build mismatch ($label): $($actual.build)"
  Assert-True ($actual.build_number -eq $ExpectedBuild) "build_number mismatch ($label): $($actual.build_number)"
  Assert-True ($actual.semver_ok -eq $true) "semver_ok not true ($label)"
  Assert-True (-not [string]::IsNullOrWhiteSpace($actual.full)) "empty full version ($label)"
  $managementText = (& $cliPath --management --format json | Out-String)
  Assert-True ($LASTEXITCODE -eq 0) "CLI --management failed: $label"
  $null = $managementText | ConvertFrom-Json
  Write-Log "CLI smoke OK ($label): $($actual.full)"
}

function Save-Screenshot([string]$path) {
  try {
    Add-Type -AssemblyName System.Windows.Forms
    Add-Type -AssemblyName System.Drawing
    $bounds = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
    $bitmap = New-Object System.Drawing.Bitmap $bounds.Width, $bounds.Height
    $graphics = [System.Drawing.Graphics]::FromImage($bitmap)
    try {
      $graphics.CopyFromScreen($bounds.Location, [System.Drawing.Point]::Empty, $bounds.Size)
    } finally {
      $graphics.Dispose()
    }
    $bitmap.Save($path, [System.Drawing.Imaging.ImageFormat]::Png)
    $bitmap.Dispose()
    Write-Log "screenshot saved: $path"
  } catch {
    Write-Log "WARNING: screenshot failed: $($_.Exception.Message)"
  }
}

function Test-InstalledFiles([string]$installDir, [string]$label) {
  $app = Join-Path $installDir "skill-mcp-studio.exe"
  $builtin = Join-Path $installDir "binaries\skill-mcp-studio-cli.exe"
  Assert-True (Test-Path $app) "$label missing skill-mcp-studio.exe"
  Assert-True (Test-Path $builtin) "$label missing binaries\skill-mcp-studio-cli.exe"
  $helper = Join-Path $PSScriptRoot "verify-windows-authenticode.ps1"
  foreach ($file in @($app, $builtin)) {
    if ($script:ReleaseStatus.mode -eq "internal") {
      & $helper -Path $file -ExpectedThumbprint $script:ReleaseStatus.signing_thumbprint -Mode internal | Out-Null
    } else {
      $sig = Get-AuthenticodeSignature -FilePath $file
      Assert-True ($sig.SignerCertificate -and $sig.Status -eq "Valid") "$label signature not valid for $file ($($sig.Status))"
    }
  }
  Write-Log "$label installed files and signatures OK: $installDir"
  return @{ App = $app; BuiltinCli = $builtin }
}

function Test-GuiLaunch([string]$appPath, [string]$label) {
  $null = Set-IsolatedProfile ("smoke-gui-" + $label)
  $proc = Start-Process -FilePath $appPath -PassThru
  try {
    $deadline = (Get-Date).AddSeconds(45)
    $windowReady = $false
    while ((Get-Date) -lt $deadline) {
      Start-Sleep -Milliseconds 500
      $proc.Refresh()
      Assert-True (-not $proc.HasExited) "GUI exited early ($label), exit code $($proc.ExitCode)"
      if ($proc.MainWindowHandle -ne [IntPtr]::Zero) { $windowReady = $true; break }
    }
    Assert-True $windowReady "GUI main window not detected within 45s ($label)"
    Write-Log "GUI window detected ($label): title='$($proc.MainWindowTitle)' pid=$($proc.Id)"
    Start-Sleep -Seconds 3
    Save-Screenshot (Join-Path $EvidenceDir ("gui-" + $label + ".png"))
  } finally {
    if (-not $proc.HasExited) { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue }
  }
  Write-Log "GUI launch OK ($label)"
}

function Test-WindowsUiSmoke([string]$appPath, [string]$label) {
  $uiScript = Join-Path $PSScriptRoot "smoke-windows-ui.ps1"
  $uiLog = Join-Path $EvidenceDir "windows-ui.log"
  Assert-True (Test-Path $uiScript) "missing Windows UI smoke script: $uiScript"
  try {
    & $uiScript `
      -AppPath $appPath `
      -EvidenceDir $EvidenceDir `
      -LogPath $uiLog `
      -Label $label `
      -ExpectedVersion $ExpectedVersion `
      -ExpectedBuild $ExpectedBuild
  } catch {
    throw "Windows UI smoke failed ($label): $($_.Exception.Message)"
  }
  Write-Log "GUI UI smoke OK ($label)"
}

function Wait-UntilGone([string]$path, [int]$seconds) {
  $deadline = (Get-Date).AddSeconds($seconds)
  while ((Test-Path $path) -and (Get-Date) -lt $deadline) { Start-Sleep -Milliseconds 500 }
}

function Test-NsisInstall {
  $setup = @(Get-ChildItem -Path $ArtifactDir -Filter "*setup.exe" -File)
  Assert-True ($setup.Count -eq 1) "expected one NSIS setup.exe, got $($setup.Count)"
  $installDir = Join-Path $tempRoot "smoke-nsis-install"
  if (Test-Path $installDir) { Remove-Item -Recurse -Force $installDir }
  $proc = Start-Process -FilePath $setup[0].FullName -ArgumentList "/S", "/D=$installDir" -Wait -PassThru
  Assert-True ($proc.ExitCode -eq 0) "NSIS install failed with exit code $($proc.ExitCode)"
  $found = Find-InstallDir @(
    $installDir,
    (Join-Path $realLocalAppData "skill-mcp-studio"),
    (Join-Path $env:ProgramFiles "skill-mcp-studio"),
    (Join-Path ${env:ProgramFiles(x86)} "skill-mcp-studio")
  )
  Assert-True ($null -ne $found) "NSIS install directory not found"
  Write-Log "NSIS installed at: $found"
  $paths = Test-InstalledFiles $found "nsis"
  Assert-True (Test-Path (Join-Path $found "uninstall.exe")) "NSIS missing uninstall.exe"
  Invoke-CliSmoke $paths.BuiltinCli "nsis-builtin"
  Test-WindowsUiSmoke $paths.App "nsis"
  $uninstaller = Join-Path $found "uninstall.exe"
  $uninstall = Start-Process -FilePath $uninstaller -ArgumentList "/S" -Wait -PassThru
  Write-Log "NSIS uninstall exit code: $($uninstall.ExitCode)"
  Wait-UntilGone (Join-Path $found "skill-mcp-studio.exe") 30
  Assert-True (-not (Test-Path (Join-Path $found "skill-mcp-studio.exe"))) "NSIS uninstall left skill-mcp-studio.exe behind"
  foreach ($key in @("HKLM:\Software\skillmcp\skill-mcp-studio", "HKCU:\Software\skillmcp\skill-mcp-studio")) {
    if (Test-Path $key) { Remove-Item -Recurse -Force $key -ErrorAction SilentlyContinue }
  }
  if (Test-Path $found) { Remove-Item -Recurse -Force $found -ErrorAction SilentlyContinue }
  Write-Log "NSIS uninstall OK"
}

function Test-MsiInstall {
  $msi = @(Get-ChildItem -Path $ArtifactDir -Filter "*.msi" -File)
  Assert-True ($msi.Count -eq 1) "expected one MSI, got $($msi.Count)"
  $installDir = Join-Path $tempRoot "smoke-msi-install"
  if (Test-Path $installDir) { Remove-Item -Recurse -Force $installDir }
  $msiLog = Join-Path $EvidenceDir "msi-install.log"
  $install = Start-Process -FilePath "msiexec.exe" -ArgumentList "/i", "`"$($msi[0].FullName)`"", "/qn", "/norestart", "INSTALLDIR=`"$installDir`"", "/l*v", "`"$msiLog`"" -Wait -PassThru
  Assert-True ($install.ExitCode -eq 0 -or $install.ExitCode -eq 3010) "MSI install failed with exit code $($install.ExitCode)"
  $found = Find-InstallDir @(
    $installDir,
    (Join-Path $env:ProgramFiles "skill-mcp-studio"),
    (Join-Path ${env:ProgramFiles(x86)} "skill-mcp-studio"),
    (Join-Path $realLocalAppData "skill-mcp-studio")
  )
  Assert-True ($null -ne $found) "MSI install directory not found"
  Write-Log "MSI installed at: $found"
  $paths = Test-InstalledFiles $found "msi"
  Invoke-CliSmoke $paths.BuiltinCli "msi-builtin"
  Test-WindowsUiSmoke $paths.App "msi"
  $uninstall = Start-Process -FilePath "msiexec.exe" -ArgumentList "/x", "`"$($msi[0].FullName)`"", "/qn", "/norestart" -Wait -PassThru
  Assert-True ($uninstall.ExitCode -eq 0 -or $uninstall.ExitCode -eq 3010) "MSI uninstall failed with exit code $($uninstall.ExitCode)"
  Wait-UntilGone (Join-Path $found "skill-mcp-studio.exe") 30
  Assert-True (-not (Test-Path (Join-Path $found "skill-mcp-studio.exe"))) "MSI uninstall left skill-mcp-studio.exe behind"
  Write-Log "MSI uninstall OK"
}

Write-Log "Windows smoke test start (commit=$ExpectedCommit tag=$ExpectedTag version=$ExpectedVersion build=$ExpectedBuild)"
Test-ArtifactMetadata
Test-ArtifactSignatures $script:ReleaseStatus
Invoke-CliSmoke (Join-Path $ArtifactDir "skill-mcp-studio-x86_64-pc-windows-msvc.exe") "standalone"
Test-NsisInstall
Test-MsiInstall
$summary = [ordered]@{
  ok = $true
  commit = $ExpectedCommit
  tag = $ExpectedTag
  version = $ExpectedVersion
  build = $ExpectedBuild
  mode = $script:ReleaseStatus.mode
  signing = $script:ReleaseStatus.signing
  release_eligible = $script:ReleaseStatus.release_eligible
  checks = @(
    "artifact-metadata",
    "sha256",
    "authenticode",
    "standalone-cli",
    "nsis-install",
    "nsis-cli",
    "nsis-gui-ui",
    "nsis-uninstall",
    "msi-install",
    "msi-cli",
    "msi-gui-ui",
    "msi-uninstall"
  )
}
[IO.File]::WriteAllText(
  (Join-Path $EvidenceDir "smoke-summary.json"),
  ($summary | ConvertTo-Json -Depth 4) + "`n",
  [Text.UTF8Encoding]::new($false)
)
Write-Log "ALL WINDOWS SMOKE CHECKS PASSED"
