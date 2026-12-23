param(
  [Parameter(Mandatory = $true)][string]$AppPath,
  [Parameter(Mandatory = $true)][string]$EvidenceDir,
  [Parameter(Mandatory = $true)][string]$LogPath,
  [string]$Label = "windows",
  [string]$ExpectedVersion = "1.0.1",
  [int]$ExpectedBuild = 249
)

$ErrorActionPreference = "Stop"

Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
Add-Type @"
using System;
using System.Runtime.InteropServices;
public static class SmsMouse {
  [StructLayout(LayoutKind.Sequential)]
  public struct POINT { public int X; public int Y; }
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] public static extern void mouse_event(uint flags, uint dx, uint dy, uint data, UIntPtr extra);
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hWnd);
  [DllImport("user32.dll")] public static extern IntPtr WindowFromPoint(POINT point);
  [DllImport("user32.dll")] public static extern IntPtr ChildWindowFromPointEx(IntPtr parent, POINT point, uint flags);
  [DllImport("user32.dll")] public static extern bool ScreenToClient(IntPtr hWnd, ref POINT point);
  [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr hWnd, uint msg, IntPtr wParam, IntPtr lParam);
  public static void LeftClick(int x, int y) {
    SetCursorPos(x, y);
    mouse_event(0x0002, 0, 0, 0, UIntPtr.Zero);
    mouse_event(0x0004, 0, 0, 0, UIntPtr.Zero);
  }
  public static void Wheel(int delta) {
    mouse_event(0x0800, 0, 0, unchecked((uint)delta), UIntPtr.Zero);
  }
  public static void PostClick(int x, int y) {
    POINT screen = new POINT { X = x, Y = y };
    IntPtr hwnd = WindowFromPoint(screen);
    if (hwnd == IntPtr.Zero) return;
    while (true) {
      POINT client = screen;
      ScreenToClient(hwnd, ref client);
      IntPtr child = ChildWindowFromPointEx(hwnd, client, 0x0001 | 0x0002 | 0x0004);
      if (child == IntPtr.Zero || child == hwnd) break;
      hwnd = child;
    }
    POINT finalPoint = screen;
    ScreenToClient(hwnd, ref finalPoint);
    IntPtr lParam = (IntPtr)((finalPoint.Y << 16) | (finalPoint.X & 0xffff));
    PostMessage(hwnd, 0x0201, (IntPtr)1, lParam);
    PostMessage(hwnd, 0x0202, IntPtr.Zero, lParam);
  }
}
"@

$versionText = "v$ExpectedVersion (build $ExpectedBuild)"
$root = [System.Windows.Automation.AutomationElement]::RootElement
$savedEnv = @{}

function Write-UiLog([string]$message) {
  $line = "$(Get-Date -Format o) [windows-ui:$Label] $message"
  Write-Host $line
  Add-Content -Path $LogPath -Value $line -Encoding utf8
}

function Assert-True([bool]$condition, [string]$message) {
  if (-not $condition) { throw $message }
}

function Save-UiScreenshot([string]$name) {
  $path = Join-Path (Join-Path $EvidenceDir "screenshots") ($name + ".png")
  $dir = Split-Path -Parent $path
  New-Item -ItemType Directory -Force -Path $dir | Out-Null
  try {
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
    Write-UiLog "screenshot saved: $path"
  } catch {
    Write-UiLog "WARNING: screenshot failed for ${name}: $($_.Exception.Message)"
  }
}

function Set-ProcessEnv([string]$name, [string]$value) {
  if (-not $script:savedEnv.ContainsKey($name)) {
    $script:savedEnv[$name] = [Environment]::GetEnvironmentVariable($name, "Process")
  }
  [Environment]::SetEnvironmentVariable($name, $value, "Process")
}

function Restore-ProcessEnv {
  foreach ($name in $script:savedEnv.Keys) {
    [Environment]::SetEnvironmentVariable($name, $script:savedEnv[$name], "Process")
  }
}

function Get-AllElements($container) {
  return $container.FindAll([System.Windows.Automation.TreeScope]::Descendants,
    [System.Windows.Automation.Condition]::TrueCondition)
}

function Find-UiNodes {
  param(
    $Container,
    [string]$Needle,
    [string[]]$ControlTypes = @(),
    [switch]$VisibleOnly
  )
  $matches = New-Object System.Collections.Generic.List[object]
  foreach ($element in (Get-AllElements $Container)) {
    try {
      if ($ControlTypes.Count -gt 0) {
        $typeName = $element.Current.ControlType.ProgrammaticName
        if ($ControlTypes -notcontains $typeName) { continue }
      }
      if ($VisibleOnly -and $element.Current.IsOffscreen) { continue }
      $name = [string]$element.Current.Name
      if ($name.IndexOf($Needle, [StringComparison]::OrdinalIgnoreCase) -ge 0) {
        $matches.Add($element)
      }
    } catch {
      continue
    }
  }
  return @($matches | Sort-Object { $_.Current.Name.Length })
}

function Find-UiText {
  param(
    $Container,
    [string]$Needle,
    [switch]$VisibleOnly
  )
  $nodes = Find-UiNodes -Container $Container -Needle $Needle -VisibleOnly:$VisibleOnly
  return ($nodes | Select-Object -First 1)
}

function Find-UiButton {
  param(
    $Container,
    [string]$Needle,
    [switch]$Exact,
    [switch]$VisibleOnly
  )
  $types = @("ControlType.Button", "ControlType.Hyperlink", "ControlType.MenuItem")
  $nodes = Find-UiNodes -Container $Container -Needle $Needle -ControlTypes $types -VisibleOnly:$VisibleOnly
  if ($Exact) {
    $nodes = @($nodes | Where-Object { ([string]$_.Current.Name).Trim() -eq $Needle })
    $nodes = @($nodes | Sort-Object { $_.Current.BoundingRectangle.Top } -Descending)
    return ($nodes | Select-Object -First 1)
  }
  return ($nodes | Select-Object -Last 1)
}

function Click-UiElement($element) {
  if ($null -eq $element) { throw "cannot click a null UI element" }
  $scrollPattern = $null
  if ($element.TryGetCurrentPattern([System.Windows.Automation.ScrollItemPattern]::Pattern, [ref]$scrollPattern)) {
    try { $scrollPattern.ScrollIntoView() } catch { }
    Start-Sleep -Milliseconds 150
  }
  $pattern = $null
  if ($element.TryGetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern, [ref]$pattern)) {
    $pattern.Invoke()
    Start-Sleep -Milliseconds 300
    return
  }
  if ($element.TryGetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern, [ref]$pattern)) {
    $pattern.Toggle()
    Start-Sleep -Milliseconds 300
    return
  }
  if ($element.TryGetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern, [ref]$pattern)) {
    $pattern.Select()
    Start-Sleep -Milliseconds 300
    return
  }
  $rect = $element.Current.BoundingRectangle
  Assert-True (-not $rect.IsEmpty) "UI element has no clickable bounds: $($element.Current.Name)"
  [SmsMouse]::LeftClick([int]($rect.Left + $rect.Width / 2), [int]($rect.Top + $rect.Height / 2))
  Start-Sleep -Milliseconds 300
}

function Wait-UiText {
  param(
    $Container,
    [string]$Needle,
    [int]$TimeoutSeconds = 45,
    [switch]$VisibleOnly
  )
  $deadline = (Get-Date).AddSeconds($TimeoutSeconds)
  while ((Get-Date) -lt $deadline) {
    $node = Find-UiText -Container $Container -Needle $Needle -VisibleOnly:$VisibleOnly
    if ($null -ne $node) { return $node }
    Start-Sleep -Milliseconds 300
  }
  $names = @(Get-AllElements $Container | ForEach-Object {
    try { [string]$_.Current.Name } catch { "" }
  } | Where-Object { $_ -and $_.Length -lt 120 } | Select-Object -First 40)
  throw "timed out waiting for UI text '$Needle'; sample names: $($names -join ' | ')"
}

function Wait-UiTextGone {
  param(
    $Container,
    [string]$Needle,
    [int]$TimeoutSeconds = 30,
    [switch]$VisibleOnly
  )
  $deadline = (Get-Date).AddSeconds($TimeoutSeconds)
  while ((Get-Date) -lt $deadline) {
    $node = Find-UiText -Container $Container -Needle $Needle -VisibleOnly:$VisibleOnly
    if ($null -eq $node) { return }
    Start-Sleep -Milliseconds 300
  }
  throw "timed out waiting for UI text '$Needle' to disappear"
}

function Scroll-Down([int]$clicks = 2) {
  $bounds = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
  [SmsMouse]::SetCursorPos([int]($bounds.Width / 2), [int]($bounds.Height / 2))
  for ($i = 0; $i -lt $clicks; $i++) {
    [SmsMouse]::Wheel(-120)
    Start-Sleep -Milliseconds 100
  }
}

function Scroll-Top([int]$clicks = 24) {
  $bounds = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
  [SmsMouse]::SetCursorPos([int]($bounds.Width / 2), [int]($bounds.Height / 2))
  for ($i = 0; $i -lt $clicks; $i++) {
    [SmsMouse]::Wheel(120)
    Start-Sleep -Milliseconds 50
  }
  Start-Sleep -Milliseconds 250
}

function Scroll-UntilVisibleText {
  param($Container, [string]$Needle, [int]$MaxScrolls = 20)
  for ($i = 0; $i -le $MaxScrolls; $i++) {
    $node = Find-UiText -Container $Container -Needle $Needle -VisibleOnly
    if ($null -ne $node) { return $node }
    Scroll-Down 2
    Start-Sleep -Milliseconds 250
  }
  throw "could not scroll to visible text '$Needle'"
}

function Find-NavButton($Window, [string]$Text) {
  $leftLimit = $Window.Current.BoundingRectangle.Left + 300
  $buttons = Find-UiNodes -Container $Window -Needle $Text -ControlTypes @("ControlType.Button") -VisibleOnly
  foreach ($button in $buttons) {
    $name = [string]$button.Current.Name
    $rect = $button.Current.BoundingRectangle
    if ($name.StartsWith($Text, [StringComparison]::OrdinalIgnoreCase) -and
        $rect.Left -lt $leftLimit) {
      return $button
    }
  }
  throw "navigation button not found: $Text"
}

function Click-Nav($Window, [string]$Text) {
  $button = Find-NavButton $Window $Text
  Click-UiElement $button
}

function Click-ModalClose($Window) {
  $rect = $Window.Current.BoundingRectangle
  [SmsMouse]::SetForegroundWindow([IntPtr]$Window.Current.NativeWindowHandle) | Out-Null
  $buttons = @(Find-UiNodes -Container $Window -Needle "关闭" `
    -ControlTypes @("ControlType.Button") -VisibleOnly | Where-Object {
      $r = $_.Current.BoundingRectangle
      $r.Top -gt ($rect.Top + 60) -and
      $r.Top -lt ($rect.Top + 200) -and
      $r.Left -gt ($rect.Right - 250)
    } | Sort-Object { $_.Current.BoundingRectangle.Top } -Descending)
  foreach ($button in $buttons) {
    $r = $button.Current.BoundingRectangle
    Write-UiLog "modal close candidate: '$($button.Current.Name)' at $($r.Left),$($r.Top),$($r.Width)x$($r.Height)"
  }
  if ($buttons.Count -gt 0) {
    $r = $buttons[0].Current.BoundingRectangle
    $x = [int]($r.Left + $r.Width / 2)
    $y = [int]($r.Top + $r.Height / 2)
    [SmsMouse]::PostClick($x, $y)
    Start-Sleep -Milliseconds 500
    return
  }
  $dialogWidth = [Math]::Min(980, [Math]::Max(320, $rect.Width - 40))
  $dialogRight = $rect.Left + (($rect.Width + $dialogWidth) / 2)
  [SmsMouse]::LeftClick([int]($dialogRight - 32), [int]($rect.Top + 115))
  Start-Sleep -Milliseconds 500
}

function Assert-Page($Window, [string]$Nav, [string]$Marker, [string]$Screenshot) {
  Click-Nav $Window $Nav
  Wait-UiText -Container $Window -Needle $Marker | Out-Null
  Wait-UiText -Container $Window -Needle $versionText | Out-Null
  Save-UiScreenshot $Screenshot
  Write-UiLog "page OK: $Nav ($Marker)"
}

function Set-UiField($Window, [string]$LabelText, [string]$Value) {
  $edits = @(Find-UiNodes -Container $Window -Needle $LabelText -ControlTypes @("ControlType.Edit") -VisibleOnly)
  if ($edits.Count -eq 0) {
    $label = Scroll-UntilVisibleText -Container $Window -Needle $LabelText
    Click-UiElement $label
    $allEdits = @(Find-UiNodes -Container $Window -Needle "" -ControlTypes @("ControlType.Edit") -VisibleOnly)
    $edits = @($allEdits | Where-Object {
      ([string]$_.Current.Name).IndexOf($LabelText, [StringComparison]::OrdinalIgnoreCase) -ge 0
    })
    if ($edits.Count -eq 0) { $edits = @($allEdits | Select-Object -Last 1) }
  }
  Assert-True ($edits.Count -gt 0) "edit field not found for label '$LabelText'"
  $field = $edits[0]
  $pattern = $null
  if ($field.TryGetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern, [ref]$pattern)) {
    $pattern.SetValue($Value)
  } else {
    Click-UiElement $field
    [System.Windows.Forms.SendKeys]::SendWait("^a")
    [System.Windows.Forms.SendKeys]::SendWait($Value)
  }
  Start-Sleep -Milliseconds 200
}

function Find-ProcessMainWindow($Process, [int]$TimeoutSeconds = 60) {
  $deadline = (Get-Date).AddSeconds($TimeoutSeconds)
  while ((Get-Date) -lt $deadline) {
    Assert-True (-not $Process.HasExited) "GUI exited before main window appeared"
    $windows = $root.FindAll([System.Windows.Automation.TreeScope]::Children,
      [System.Windows.Automation.Condition]::TrueCondition)
    foreach ($window in $windows) {
      try {
        if ([string]$window.Current.Name -like "Skill MCP Studio*") { return $window }
      } catch {
        continue
      }
    }
    Start-Sleep -Milliseconds 400
  }
  throw "main GUI window not detected within ${TimeoutSeconds}s"
}

function New-UiSmokeHome {
  $tempRoot = if ($env:RUNNER_TEMP) { $env:RUNNER_TEMP } else { [IO.Path]::GetTempPath() }
  $smokeHome = Join-Path $tempRoot ("sms-ui-" + $Label + "-" + [guid]::NewGuid().ToString("N"))
  foreach ($dir in @(
    $smokeHome,
    (Join-Path $smokeHome "AppData\Roaming"),
    (Join-Path $smokeHome "AppData\Local\skill-mcp-studio"),
    (Join-Path $smokeHome ".skills\smoke-skill"),
    (Join-Path $smokeHome ".codex\skills"),
    (Join-Path $smokeHome ".dsh\profiles\desktop"),
    (Join-Path $smokeHome ".dsh\profiles\keep"),
    (Join-Path $smokeHome ".dsh\profiles\smoke-empty")
  )) { New-Item -ItemType Directory -Force -Path $dir | Out-Null }

  $skills = (Join-Path $smokeHome ".skills").Replace("\", "/")
  $codexSkills = (Join-Path $smokeHome ".codex\skills").Replace("\", "/")
  $config = @"
schema_version: 1
auto_discover:
  enabled: false
unified_skills_dir: '$skills'
profiles: {}
tools:
- name: Codex
  type: AI Coding Assistant
  backup_suffix: .bak
  skills_paths:
  - '$codexSkills'
"@
  Set-Content -Path (Join-Path $smokeHome "AppData\Local\skill-mcp-studio\config.yaml") -Value $config -Encoding utf8
  Set-Content -Path (Join-Path $smokeHome ".skills\smoke-skill\SKILL.md") -Value @"
---
name: smoke-skill
description: Isolated Windows smoke test skill
---
# Smoke Skill
"@ -Encoding utf8
  $linkPath = Join-Path $smokeHome ".codex\skills\smoke-skill"
  $targetPath = Join-Path $smokeHome ".skills\smoke-skill"
  New-Item -ItemType SymbolicLink -Path $linkPath -Target $targetPath | Out-Null

  foreach ($name in @("desktop", "keep", "smoke-empty")) {
    Set-Content -Path (Join-Path $smokeHome ".dsh\profiles\$name\package.json") `
      -Value (('{"name":"' + $name + '-smoke","private":true}') + "`n") -Encoding utf8
  }
  Set-Content -Path (Join-Path $smokeHome ".dsh\profiles\smoke-empty\cordis.patch.yml") `
    -Value "hermes:`n  api_key: SMOKE_SECRET_DO_NOT_USE`n  note: profile backup smoke`n" -Encoding utf8
  Set-Content -Path (Join-Path $smokeHome ".dsh\profiles\smoke-empty\smoke-marker.txt") `
    -Value "marker: profile-restore-ok`n" -Encoding utf8
  return $smokeHome
}

$uiHome = $null
$proc = $null
try {
  New-Item -ItemType Directory -Force -Path (Join-Path $EvidenceDir "screenshots") | Out-Null
  $uiHome = New-UiSmokeHome
  Write-UiLog "isolated home: $uiHome"

  Set-ProcessEnv "USERPROFILE" $uiHome
  Set-ProcessEnv "HOME" $uiHome
  Set-ProcessEnv "APPDATA" (Join-Path $uiHome "AppData\Roaming")
  Set-ProcessEnv "LOCALAPPDATA" (Join-Path $uiHome "AppData\Local")
  Set-ProcessEnv "SKILL_MCP_STUDIO_HOME" $uiHome
  Set-ProcessEnv "CODEX_HOME" (Join-Path $uiHome ".codex")

  Get-Process -Name "skill-mcp-studio" -ErrorAction SilentlyContinue |
    Stop-Process -Force -ErrorAction SilentlyContinue
  Start-Sleep -Milliseconds 500
  $proc = Start-Process -FilePath $AppPath -PassThru
  $window = Find-ProcessMainWindow $proc 60
  Wait-UiText -Container $window -Needle $versionText | Out-Null
  Save-UiScreenshot "overview"

  Assert-Page $window "概览" "客户端、技能、MCP 健康总览" "page-overview"
  Assert-Page $window "客户端" "安装状态、配置正确性、Skills 路径" "page-clients"
  Assert-Page $window "技能" "统一技能目录与来源" "page-skills"
  Assert-Page $window "MCP" "端点库与活动端点" "page-mcp"
  Assert-Page $window "DSH 插件" "DSH 受控管理" "page-dsh"
  Assert-Page $window "AI 顾问" "AI 权限" "page-ai"
  Assert-Page $window "数据与恢复" "备份范围与恢复矩阵" "page-data"
  Assert-Page $window "设置" "外观、语言、巡检、工具环境与关于" "page-settings"

  Scroll-UntilVisibleText -Container $window -Needle "CLI / 外部工具运行环境" | Out-Null
  Wait-UiText -Container $window -Needle "内置 CLI" | Out-Null
  foreach ($tool in @("Git", "Node.js", "npx", "pnpm")) {
    Wait-UiText -Container $window -Needle $tool | Out-Null
  }
  Wait-UiTextGone -Container $window -Needle "正在检查工具环境" | Out-Null
  Scroll-Down 8
  Start-Sleep -Milliseconds 500
  $missingPath = Find-UiText -Container $window -Needle "未找到路径"
  Assert-True ($null -eq $missingPath) "external tool path is missing in Settings"
  $missingVersion = Find-UiText -Container $window -Needle "实际版本: -"
  Assert-True ($null -eq $missingVersion) "external tool actual version is missing in Settings"
  $tooOld = Find-UiText -Container $window -Needle "too_old"
  if ($null -eq $tooOld) { $tooOld = Find-UiText -Container $window -Needle "版本过旧" }
  Assert-True ($null -eq $tooOld) "external tool is reported as too old in Settings"
  $consoleError = Find-UiText -Container $window -Needle "2147942632"
  if ($null -eq $consoleError) { $consoleError = Find-UiText -Container $window -Needle "0x800700e8" }
  Assert-True ($null -eq $consoleError) "Windows console spawn error text is visible"
  $topWindows = $root.FindAll([System.Windows.Automation.TreeScope]::Children,
    [System.Windows.Automation.Condition]::TrueCondition)
  foreach ($top in $topWindows) {
    try {
      Assert-True ([string]$top.Current.Name -notmatch "skill-mcp-studio-cli\.exe") `
        "unexpected CLI console window appeared: $($top.Current.Name)"
    } catch {
      if ($_.Exception.Message -like "unexpected CLI console window*") { throw }
    }
  }
  Save-UiScreenshot "settings-external-tools"
  Write-UiLog "external tools OK: internal CLI, Git, Node.js, npx, pnpm all resolved; no console error window"

  Click-Nav $window "技能"
  Wait-UiText -Container $window -Needle "统一技能目录与来源" | Out-Null
  Scroll-UntilVisibleText -Container $window -Needle "查看并清理" | Out-Null
  $cleanupButton = Find-UiButton -Container $window -Needle "查看并清理" -VisibleOnly
  Assert-True ($null -ne $cleanupButton) "cleanup panel button not found"
  Click-UiElement $cleanupButton
  Wait-UiText -Container $window -Needle "未使用技能清理" | Out-Null
  Wait-UiText -Container $window -Needle "覆盖质量" | Out-Null
  Wait-UiText -Container $window -Needle "仅移除客户端链接，不删除技能本体" | Out-Null
  Wait-UiText -Container $window -Needle "日志覆盖不足，默认不勾选任何技能" | Out-Null
  Save-UiScreenshot "cleanup-panel"
  Click-ModalClose $window
  Save-UiScreenshot "after-cleanup-close"
  $cleanupStillVisible = Find-UiText -Container $window -Needle "未使用技能清理" -VisibleOnly
  Write-UiLog "cleanup text visible after close: $([bool]$cleanupStillVisible)"
  Write-UiLog "cleanup panel OK: coverage, empty prompt, notice"

  Scroll-UntilVisibleText -Container $window -Needle "smoke-skill" | Out-Null
  $row = Find-UiNodes -Container $window -Needle "smoke-skill" -ControlTypes @(
    "ControlType.DataItem", "ControlType.ListItem", "ControlType.TableItem", "ControlType.Button"
  ) -VisibleOnly | Select-Object -First 1
  if ($null -eq $row) { $row = Scroll-UntilVisibleText -Container $window -Needle "smoke-skill" }
  Click-UiElement $row
  Wait-UiText -Container $window -Needle "每客户端启用状态" | Out-Null
  $switch = Find-UiButton -Container $window -Needle "切换 smoke-skill 在 Codex 的启用状态" -VisibleOnly
  Assert-True ($null -ne $switch) "skill toggle switch not found"
  Click-UiElement $switch
  Wait-UiText -Container $window -Needle "已禁用 smoke-skill @ Codex" | Out-Null
  Save-UiScreenshot "skill-disable"
  Click-UiElement (Find-UiButton -Container $window -Needle "关闭" -Exact -VisibleOnly)
  Start-Sleep -Milliseconds 500

  Scroll-UntilVisibleText -Container $window -Needle "smoke-skill" | Out-Null
  $row = Find-UiNodes -Container $window -Needle "smoke-skill" -ControlTypes @(
    "ControlType.DataItem", "ControlType.ListItem", "ControlType.TableItem", "ControlType.Button"
  ) -VisibleOnly | Select-Object -First 1
  if ($null -eq $row) { $row = Scroll-UntilVisibleText -Container $window -Needle "smoke-skill" }
  Click-UiElement $row
  Wait-UiText -Container $window -Needle "每客户端启用状态" | Out-Null
  $switch = Find-UiButton -Container $window -Needle "切换 smoke-skill 在 Codex 的启用状态" -VisibleOnly
  Assert-True ($null -ne $switch) "skill toggle switch not found after disable"
  Click-UiElement $switch
  Wait-UiText -Container $window -Needle "已启用 smoke-skill @ Codex" | Out-Null
  Save-UiScreenshot "skill-enable"
  Click-UiElement (Find-UiButton -Container $window -Needle "关闭" -Exact -VisibleOnly)
  Start-Sleep -Milliseconds 500
  Assert-True (Test-Path (Join-Path $uiHome ".codex\skills\smoke-skill")) "skill symlink was not restored"
  Write-UiLog "skill toggle OK: disable + enable receipts observed"

  Click-Nav $window "DSH 插件"
  Wait-UiText -Container $window -Needle "DSH 受控管理" | Out-Null
  Scroll-Top
  Click-UiElement (Find-UiButton -Container $window -Needle "管理 profile" -VisibleOnly)
  Wait-UiText -Container $window -Needle "管理 DSH profile" | Out-Null
  $previewButtons = @(Find-UiNodes -Container $window -Needle "检查删除条件" `
    -ControlTypes @("ControlType.Button") -VisibleOnly)
  Assert-True ($previewButtons.Count -ge 1) "DSH profile preview buttons not found"
  Click-UiElement $previewButtons[-1]
  Wait-UiText -Container $window -Needle "允许删除" | Out-Null
  Set-UiField $window "手打 profile 名称以确认删除" "smoke-empty"
  Click-UiElement (Find-UiButton -Container $window -Needle "删除 profile" -Exact -VisibleOnly)
  Start-Sleep -Milliseconds 1000
  Wait-UiText -Container $window -Needle "DSH 受控管理" | Out-Null
  Write-UiLog "DSH profile backup/delete OK"
  $backupDir = Join-Path $uiHome "AppData\Local\skill-mcp-studio\dsh_profile_backups"
  $backups = @(Get-ChildItem -LiteralPath $backupDir -Filter "dsh_smoke-empty_*.tar.gz" -File |
    Sort-Object LastWriteTime -Descending)
  Assert-True ($backups.Count -ge 1) "DSH profile backup archive not found"
  $archivePath = $backups[0].FullName
  $digestPath = Join-Path $backupDir (($backups[0].Name -replace '\.tar\.gz$', '.sha256'))
  Assert-True (Test-Path -LiteralPath $digestPath) "DSH profile backup digest not found"
  $actualDigest = (Get-FileHash -LiteralPath $archivePath -Algorithm SHA256).Hash.ToLowerInvariant()
  $expectedDigest = (Get-Content -LiteralPath $digestPath -Raw).Trim()
  Assert-True ($actualDigest -eq $expectedDigest) "DSH profile backup digest mismatch"
  $currentSid = [System.Security.Principal.WindowsIdentity]::GetCurrent().User.Value
  foreach ($protectedPath in @($archivePath, $digestPath)) {
    $acl = Get-Acl -LiteralPath $protectedPath
    Assert-True $acl.AreAccessRulesProtected "DSH backup ACL inheritance is not disabled: $protectedPath"
    $rules = @($acl.Access)
    Assert-True ($rules.Count -eq 1) "DSH backup ACL is not current-user-only: $protectedPath"
    $ruleSid = $rules[0].IdentityReference.Translate([System.Security.Principal.SecurityIdentifier]).Value
    Assert-True ($ruleSid -eq $currentSid) "DSH backup ACL rule is not current user: $protectedPath"
  }
  Write-UiLog "DSH backup DACL OK: protected current-user-only ACL and digest verified"

  Click-Nav $window "数据与恢复"
  Wait-UiText -Container $window -Needle "备份范围与恢复矩阵" | Out-Null
  Scroll-Top
  foreach ($source in @(
    "Client configuration backups",
    "Redacted configuration export",
    "Encrypted iCloud backup",
    "WebDAV synchronization status",
    "Operation receipts",
    "技能升级备份",
    "技能工作区备份",
    "技能工作区回收站",
    "DSH profile backups"
  )) {
    Wait-UiText -Container $window -Needle $source | Out-Null
  }
  Scroll-Down 5
  Start-Sleep -Milliseconds 500
  Wait-UiText -Container $window -Needle "敏感备份" | Out-Null
  Wait-UiText -Container $window -Needle "凭据与隐私" | Out-Null
  Save-UiScreenshot "data-recovery"
  Write-UiLog "data recovery matrix OK: 9 sources + credential metadata"

  $restoreButtons = @(Find-UiNodes -Container $window -Needle "恢复" `
    -ControlTypes @("ControlType.Button") |
    Where-Object { ([string]$_.Current.Name).Trim() -eq "恢复" } |
    Sort-Object { $_.Current.BoundingRectangle.Top } -Descending)
  Assert-True ($restoreButtons.Count -ge 1) "DSH restore button not found"
  Click-UiElement $restoreButtons[0]
  Wait-UiText -Container $window -Needle "从本机敏感备份恢复 DSH profile" | Out-Null
  Set-UiField $window "恢复目标 profile" "desktop"
  Click-UiElement (Find-UiButton -Container $window -Needle "恢复" -Exact -VisibleOnly)
  Wait-UiText -Container $window -Needle "内置 desktop profile 受独立安全保护，不能作为恢复目标" | Out-Null
  Save-UiScreenshot "dsh-restore-protected"
  Set-UiField $window "恢复目标 profile" "smoke-restored"
  Click-UiElement (Find-UiButton -Container $window -Needle "恢复" -Exact -VisibleOnly)
  Wait-UiText -Container $window -Needle "已恢复到 profile smoke-restored" | Out-Null
  Save-UiScreenshot "dsh-restore-success"
  foreach ($name in @("package.json", "cordis.patch.yml", "smoke-marker.txt")) {
    Assert-True (Test-Path (Join-Path $uiHome ".dsh\profiles\smoke-restored\$name")) `
      "restored DSH file missing: $name"
  }
  Write-UiLog "DSH restore OK: protected target refused; smoke-restored files present"
  Write-UiLog "ALL WINDOWS UI CHECKS PASSED"
} finally {
  if ($proc -and -not $proc.HasExited) {
    Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue
  }
  Restore-ProcessEnv
}
