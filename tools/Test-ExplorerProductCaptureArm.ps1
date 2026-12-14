# The default panel run and the outside-focus probe are independent.
# Standalone outside proof: beceedd46ee4b31514d2cb0a7063c8ddb1286cc0, run 49278649554 attempt 2.
param([switch]$OutsideOnly)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false
$stage = 'platform'
$root = $null

try {
  if ($env:GITHUB_ACTIONS -cne 'true' -or $env:GITHUB_REPOSITORY -cne 'ChinaYong/QingDock' -or
      $env:GITHUB_EVENT_NAME -cne 'push' -or $env:GITHUB_REF -cne 'refs/heads/test/v03-explorer-product-capture-arm' -or
      $env:RUNNER_ENVIRONMENT -cne 'github-hosted' -or $env:RUNNER_ARCH -cne 'ARM64') {
    Write-Host 'check_failed=runner_branch_guard'
    throw [InvalidOperationException]::new('runner_branch_guard')
  }
  $os = Get-ItemProperty -LiteralPath 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion'
  $arch = [Runtime.InteropServices.RuntimeInformation]::OSArchitecture
  $processArch = [Runtime.InteropServices.RuntimeInformation]::ProcessArchitecture
  $session = (Get-Process -Id $PID).SessionId
  $interactive = [Environment]::UserInteractive
  $apartment = [Threading.Thread]::CurrentThread.GetApartmentState()
  Write-Host "build=$($os.CurrentBuildNumber).$($os.UBR) installation=$($os.InstallationType) os_arch=$arch process_arch=$processArch session=$session user_interactive=$interactive apartment=$apartment"
  if ($arch -ne 'Arm64' -or $processArch -ne 'Arm64' -or $os.InstallationType -ne 'Client' -or
      [int]$os.CurrentBuildNumber -lt 22000 -or $apartment -ne 'STA' -or
      $env:RUNNER_ENVIRONMENT -ne 'github-hosted') {
    Write-Host 'outcome=unexpected_platform_or_apartment'
    throw [InvalidOperationException]::new('unexpected_platform_or_apartment')
  }

  $stage = 'input_desktop'
  Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.ComponentModel;
using System.Runtime.InteropServices;
using System.Text;

public static class ExplorerPreflight {
    private delegate bool EnumWindow(IntPtr window, IntPtr data);

    [DllImport("user32.dll", SetLastError = true)]
    private static extern bool EnumWindows(EnumWindow callback, IntPtr data);
    [DllImport("user32.dll", ExactSpelling = true, CharSet = CharSet.Unicode)]
    private static extern int GetWindowTextW(IntPtr window, StringBuilder text, int size);
    [DllImport("kernel32.dll")]
    public static extern uint GetCurrentThreadId();
    [DllImport("user32.dll")]
    public static extern IntPtr GetThreadDesktop(uint threadId);
    [DllImport("user32.dll", ExactSpelling = true)]
    public static extern bool GetUserObjectInformationW(
        IntPtr handle, int index, out int value, uint size, out uint needed);
    [DllImport("user32.dll")]
    public static extern IntPtr GetShellWindow();
    [DllImport("user32.dll")]
    public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")]
    public static extern IntPtr GetAncestor(IntPtr window, uint flags);
    [DllImport("user32.dll")]
    public static extern bool IsWindowVisible(IntPtr window);
    [DllImport("user32.dll")]
    public static extern uint GetWindowThreadProcessId(IntPtr window, out uint pid);

    public static IntPtr[] SnapshotTopLevel() {
        var windows = new List<IntPtr>();
        if (!EnumWindows((window, _) => { windows.Add(window); return true; }, IntPtr.Zero))
            throw new Win32Exception(Marshal.GetLastWin32Error());
        return windows.ToArray();
    }

    public static bool HasExactCaption(IntPtr window, string expected) {
        var buffer = new StringBuilder(expected.Length + 2);
        int length = GetWindowTextW(window, buffer, buffer.Capacity);
        return length == expected.Length &&
               String.Equals(buffer.ToString(), expected, StringComparison.OrdinalIgnoreCase);
    }
}
'@

  function Get-InputDesktopState {
    $desktop = [ExplorerPreflight]::GetThreadDesktop([ExplorerPreflight]::GetCurrentThreadId())
    if ($desktop -eq [IntPtr]::Zero) { return 'unknown' }
    [int]$inputFlag = 0
    [uint32]$needed = 0
    if (-not [ExplorerPreflight]::GetUserObjectInformationW(
          $desktop, 6, [ref]$inputFlag, 4, [ref]$needed)) {
      return 'unknown'
    }
    if ($inputFlag -eq 0) { return 'inactive' }
    return 'active'
  }

  function Test-NewExplorerFrame([IntPtr]$frame, [IntPtr[]]$baseline, [int]$session) {
    if ($frame -eq [IntPtr]::Zero -or $baseline -contains $frame -or
        [ExplorerPreflight]::GetAncestor($frame, 2) -ne $frame -or
        -not [ExplorerPreflight]::IsWindowVisible($frame)) { return $false }
    [uint32]$windowPid = 0
    [void][ExplorerPreflight]::GetWindowThreadProcessId($frame, [ref]$windowPid)
    if ($windowPid -eq 0) { return $false }
    $owner = Get-Process -Id $windowPid -ErrorAction SilentlyContinue
    return ($null -ne $owner -and $owner.SessionId -eq $session -and
            $owner.ProcessName -ieq 'explorer')
  }

  function Get-CanonicalDrivePath([string]$path) {
    if ($path -notmatch '^[A-Za-z]:[\\/]') { return $null }
    try {
      return [IO.Path]::TrimEndingDirectorySeparator([IO.Path]::GetFullPath($path))
    } catch [ArgumentException] {
      return $null
    } catch [NotSupportedException] {
      return $null
    }
  }

  function Test-ExactFixturePath([string]$path, [string]$expected) {
    $canonical = Get-CanonicalDrivePath $path
    return ($null -ne $canonical -and
            [string]::Equals($canonical, $expected, [StringComparison]::OrdinalIgnoreCase))
  }

  function Test-OwnedLocation([string]$location, [string]$expected) {
    if ([string]::IsNullOrEmpty($location) -or
        -not $location.StartsWith('file:', [StringComparison]::OrdinalIgnoreCase) -or
        $location.IndexOfAny([char[]]'?#') -ge 0) { return $false }
    [Uri]$uri = $null
    if (-not [Uri]::TryCreate($location, [UriKind]::Absolute, [ref]$uri) -or
        -not $uri.IsFile -or $uri.IsUnc -or $uri.Host -or
        $uri.UserInfo -or $uri.Query -or $uri.Fragment) { return $false }
    return (Test-ExactFixturePath $uri.LocalPath $expected)
  }

  $desktopState = Get-InputDesktopState
  $shellPresent = [ExplorerPreflight]::GetShellWindow() -ne [IntPtr]::Zero
  Write-Host "input_desktop=$desktopState shell_desktop_window=$shellPresent"
  if ($session -eq 0 -or $desktopState -eq 'inactive') {
    Write-Host 'outcome=no_interactive_desktop'
    throw [InvalidOperationException]::new('no_interactive_desktop')
  }
  if ($desktopState -ne 'active' -or -not $interactive) {
    Write-Host 'outcome=desktop_indeterminate'
    throw [InvalidOperationException]::new('desktop_indeterminate')
  }
  if (-not $shellPresent) {
    Write-Host 'outcome=interactive_desktop_without_shell'
    throw [InvalidOperationException]::new('interactive_desktop_without_shell')
  }


  $stage = 'test_build'
  $cargo = Get-Command cargo -CommandType Application -ErrorAction SilentlyContinue
  $rustc = Get-Command rustc -CommandType Application -ErrorAction SilentlyContinue
  $target = 'aarch64-pc-windows-msvc'
  if ($null -eq $cargo -or $null -eq $rustc) {
    Write-Host 'check_failed=runner_rust_missing'
    throw [InvalidOperationException]::new('runner_rust_missing')
  }
  $libdir = @(& $rustc.Source --print target-libdir --target $target 2>$null)
  if ($LASTEXITCODE -ne 0 -or $libdir.Count -ne 1 -or -not [IO.Directory]::Exists($libdir[0]) -or
      @([IO.Directory]::EnumerateFiles($libdir[0], 'libstd-*.rlib')).Count -eq 0) {
    Write-Host 'check_failed=runner_arm64_std_missing'
    throw [InvalidOperationException]::new('runner_arm64_std_missing')
  }
  $messages = @(& $cargo.Source test --locked --manifest-path rust/Cargo.toml --target $target --bin qingdock --no-run --message-format=json 2>$null)
  $buildExit = $LASTEXITCODE
  $artifacts = @()
  $errors = @()
  foreach ($line in $messages) {
    if (-not $line.StartsWith('{')) { continue }
    $msg = ConvertFrom-Json -InputObject $line
    if ($msg.reason -eq 'compiler-artifact' -and $msg.profile.test -and
        $msg.target.name -eq 'qingdock' -and $msg.executable) { $artifacts += $msg.executable }
    if ($msg.reason -eq 'compiler-message' -and $msg.message.level -eq 'error' -and
        $msg.message.code.code -cmatch '^E[0-9]{4}$') { $errors += $msg.message.code.code }
  }
  if ($buildExit -ne 0 -or $artifacts.Count -ne 1 -or -not [IO.File]::Exists($artifacts[0])) {
    Write-Host "check_failed=locked_build exit=$buildExit executables=$($artifacts.Count) compiler_codes=$($errors -join ',')"
    throw [InvalidOperationException]::new('locked_build')
  }
  $testExe = $artifacts[0]
  $testName = 'explorer_selection::acceptance::hosted_same_frame_capture'

  function Invoke-CaptureBinary([string[]]$arguments, [hashtable]$fields = @{}) {
    $start = [Diagnostics.ProcessStartInfo]::new($testExe)
    $start.UseShellExecute = $false
    $start.CreateNoWindow = $true
    $start.RedirectStandardOutput = $true
    $start.RedirectStandardError = $true
    foreach ($value in $arguments) { $start.ArgumentList.Add($value) }
    foreach ($key in $fields.Keys) { $start.Environment[$key] = $fields[$key] }
    $child = [Diagnostics.Process]::new()
    try {
      $child.StartInfo = $start
      if (-not $child.Start()) { throw [InvalidOperationException]::new('capture_child_start') }
      $stdout = $child.StandardOutput.ReadToEndAsync()
      $stderr = $child.StandardError.ReadToEndAsync()
      if (-not $child.WaitForExit(9000)) {
        $child.Kill()
        [void]$child.WaitForExit(500)
        Write-Host 'check_failed=capture_child_timeout'
        throw [TimeoutException]::new('capture_child_timeout')
      }
      if (-not $stdout.Wait(500) -or -not $stderr.Wait(500)) {
        throw [TimeoutException]::new('capture_child_output_timeout')
      }
      [pscustomobject]@{ Exit = $child.ExitCode; Stdout = $stdout.Result; Stderr = $stderr.Result }
    } finally { $child.Dispose() }
  }

  $stage = 'test_discovery'
  $listing = Invoke-CaptureBinary @('--list', '--ignored', '--exact', $testName)
  $testLine = '(?m)^' + [regex]::Escape($testName) + ': test\r?$'
  $discovered = [regex]::Matches($listing.Stdout, $testLine).Count
  Write-Host "capture_test_discovered=$discovered target=$target"
  if ($listing.Exit -ne 0 -or $discovered -ne 1 -or
      $listing.Stdout -cnotmatch '(?m)^1 test, 0 benchmarks\r?$') {
    Write-Host 'check_failed=ignored_capture_test_discovery'
    throw [InvalidOperationException]::new('ignored_capture_test_discovery')
  }

  $stage = 'activate_shell_automation'
  Write-Host "stage=$stage"
  $shell = New-Object -ComObject Shell.Application

  $stage = 'owned_fixtures'
  $temp = Get-CanonicalDrivePath $env:RUNNER_TEMP
  if ($null -eq $temp -or
      [IO.DriveInfo]::new([IO.Path]::GetPathRoot($temp)).DriveType -ne [IO.DriveType]::Fixed) {
    Write-Host 'outcome=no_local_fixture_directory'
    throw [InvalidOperationException]::new('no_local_fixture_directory')
  }
  $marker = 'qd-' + [Guid]::NewGuid().ToString('N')
  $root = Join-Path $temp $marker
  [void][IO.Directory]::CreateDirectory($root)
  $verified = 0
  $foregroundViews = 0
  $firstFrame = [IntPtr]::Zero

  foreach ($label in @('a')) {
    if ((Get-InputDesktopState) -ne 'active') {
      Write-Host 'outcome=input_desktop_changed'
      throw [InvalidOperationException]::new('input_desktop_changed')
    }
    $leaf = "$marker-$label"
    $folder = Join-Path $root $leaf
    [void][IO.Directory]::CreateDirectory($folder)
    $file = Join-Path $folder 'same-name.txt'
    [IO.File]::WriteAllText($file, $label)

    $stage = "snapshot_$label"
    $baseline = @([ExplorerPreflight]::SnapshotTopLevel())
    $beforeViews = $shell.Windows()
    for ($i = 0; $i -lt [int]$beforeViews.Count; $i++) {
      $beforeView = $beforeViews.Item($i)
      if ($null -ne $beforeView) { $baseline += [IntPtr][long]$beforeView.HWND }
    }
    if ($firstFrame -ne [IntPtr]::Zero) { $baseline += $firstFrame }

    $stage = "open_explorer_$label"
    Write-Host "stage=$stage"
    Start-Process -FilePath (Join-Path $env:WINDIR 'explorer.exe') -ArgumentList ('"' + $folder + '"')

    $clock = [Diagnostics.Stopwatch]::StartNew()
    $newExplorerSeen = $false
    $expectedCaptionSeen = $false
    $locationMatched = $false
    $folderMatched = $false
    $itemMatched = $false
    $foreground = $false
    $verifiedFrame = [IntPtr]::Zero
    do {
      if ((Get-InputDesktopState) -ne 'active') {
        Write-Host 'outcome=input_desktop_changed'
        throw [InvalidOperationException]::new('input_desktop_changed')
      }
      $stage = "enumerate_shell_views_$label"
      $views = $shell.Windows()
      $eligible = @()
      for ($i = 0; $i -lt [int]$views.Count; $i++) {
        $entry = $views.Item($i)
        if ($null -eq $entry) { continue }
        $frame = [IntPtr][long]$entry.HWND
        if (-not (Test-NewExplorerFrame $frame $baseline $session)) { continue }
        $newExplorerSeen = $true
        $expectedCaptionSeen = $expectedCaptionSeen -or
          [ExplorerPreflight]::HasExactCaption($frame, $leaf) -or
          [ExplorerPreflight]::HasExactCaption($frame, $folder)

        $stage = "compare_location_$label"
        if (Test-OwnedLocation $entry.LocationURL $folder) {
          $eligible += [pscustomobject]@{ Frame = $frame; Entry = $entry }
        }
        $stage = "enumerate_shell_views_$label"
      }

      if ($eligible.Count -gt 1) {
        Write-Host "outcome=ambiguous_owned_location view=$label"
        throw [InvalidOperationException]::new("ambiguous_owned_location")
      }
      if ($eligible.Count -eq 1) {
        $locationMatched = $true
        $candidate = $eligible[0]
        $stage = "recheck_owned_location_$label"
        if ([IntPtr][long]$candidate.Entry.HWND -eq $candidate.Frame -and
            (Test-NewExplorerFrame $candidate.Frame $baseline $session) -and
            (Test-OwnedLocation $candidate.Entry.LocationURL $folder)) {
          $stage = "read_owned_folder_$label"
          $viewFolder = $candidate.Entry.Document.Folder
          if ($null -ne $viewFolder -and
              (Test-ExactFixturePath $viewFolder.Self.Path $folder)) {
            $folderMatched = $true
            $stage = "read_owned_item_$label"
            $item = $viewFolder.ParseName('same-name.txt')
            if ($null -ne $item -and (Test-ExactFixturePath $item.Path $file) -and
                [IntPtr][long]$candidate.Entry.HWND -eq $candidate.Frame -and
                (Test-NewExplorerFrame $candidate.Frame $baseline $session) -and
                (Test-OwnedLocation $candidate.Entry.LocationURL $folder)) {
              $itemMatched = $true
              $verifiedFrame = $candidate.Frame
              $foreground = [ExplorerPreflight]::GetForegroundWindow() -eq $verifiedFrame
              break
            }
          }
        }
      }
      Start-Sleep -Milliseconds 125
    } while ($clock.Elapsed.TotalSeconds -lt 8)

    Write-Host "view=$label new_explorer=$newExplorerSeen fixture_caption_seen=$expectedCaptionSeen location=$locationMatched folder=$folderMatched item=$itemMatched foreground=$foreground"
    if (-not $itemMatched) {
      Write-Host 'outcome=owned_shell_view_not_verified'
      throw [InvalidOperationException]::new('owned_shell_view_not_verified')
    }
    $verified++
    if ($label -eq 'a') { $firstFrame = $verifiedFrame }
    if ($foreground) { $foregroundViews++ }
  }

  $stage = 'load_uia'
  Add-Type -AssemblyName UIAutomationTypes, UIAutomationClient
  [uint32]$explorerPid = 0
  [void][ExplorerPreflight]::GetWindowThreadProcessId($firstFrame, [ref]$explorerPid)
  $folderA = $folder
  $folderB = Join-Path $root "$marker-b"
  [void][IO.Directory]::CreateDirectory($folderB)
  [IO.File]::WriteAllText((Join-Path $folderB 'same-name.txt'), 'b')

  function Stop-Probe([string]$reason) {
    Write-Host "check_failed=$reason"
    throw [InvalidOperationException]::new($reason)
  }

  function Assert-OwnedFrame {
    [uint32]$currentPid = 0
    [void][ExplorerPreflight]::GetWindowThreadProcessId($firstFrame, [ref]$currentPid)
    if ($explorerPid -eq 0 -or $currentPid -ne $explorerPid -or
        (Get-InputDesktopState) -ne 'active' -or
        [ExplorerPreflight]::GetForegroundWindow() -ne $firstFrame -or
        -not (Test-NewExplorerFrame $firstFrame $baseline $session)) {
      Stop-Probe 'owned_foreground_lost'
    }
  }

  function Get-OwnedTabs {
    Assert-OwnedFrame
    $uiaRoot = [System.Windows.Automation.AutomationElement]::FromHandle($firstFrame)
    if ($null -eq $uiaRoot -or [IntPtr][long]$uiaRoot.Current.NativeWindowHandle -ne $firstFrame -or
        $uiaRoot.Current.ProcessId -ne $explorerPid) { Stop-Probe 'uia_root' }
    $ae = [System.Windows.Automation.AutomationElement]
    $typeCondition = [System.Windows.Automation.PropertyCondition]::new(
      $ae::ControlTypeProperty, [System.Windows.Automation.ControlType]::Tab)
    $strips = $uiaRoot.FindAll([System.Windows.Automation.TreeScope]::Descendants, $typeCondition)
    if ($strips.Count -ne 1) { Stop-Probe 'tab_strip_missing_or_ambiguous' }
    $strip = $strips[0]
    $itemCondition = [System.Windows.Automation.PropertyCondition]::new(
      $ae::ControlTypeProperty, [System.Windows.Automation.ControlType]::TabItem)
    $controls = $strip.FindAll([System.Windows.Automation.TreeScope]::Descendants, $itemCondition)
    $stripId = $strip.GetRuntimeId() -join '.'
    $items = @()
    $failure = switch ($controls.Count) {
      0 { 'tab_candidates_missing' }
      { $_ -gt 2 } { 'tab_candidates_ambiguous' }
    }
    if (-not $failure -and -not $stripId) { $failure = 'tab_strip_runtime_id' }
    if (-not $failure) {
      foreach ($item in $controls) {
        $pattern = $null
        if ($item.Current.ProcessId -ne $explorerPid -or -not $item.TryGetCurrentPattern(
            [System.Windows.Automation.SelectionItemPattern]::Pattern, [ref]$pattern)) {
          $failure = 'tab_selection_pattern'
          break
        }
        $container = $pattern.Current.SelectionContainer
        if ($null -eq $container -or ($container.GetRuntimeId() -join '.') -cne $stripId) {
          $failure = 'tab_selection_container'
          break
        }
        $items += [pscustomobject]@{
          Id = $item.GetRuntimeId() -join '.'
          Selected = $pattern.Current.IsSelected
          CanSelect = $item.Current.IsEnabled -and -not $item.Current.IsOffscreen
          Pattern = $pattern
          Element = $item
        }
      }
    }
    $ids = @($items | ForEach-Object { if ($_.Id) { $_.Id } } | Select-Object -Unique)
    $selectedCount = @($items | Where-Object Selected).Count
    if (-not $failure -and $ids.Count -ne $items.Count) { $failure = 'tab_runtime_id_invalid_or_duplicate' }
    if (-not $failure -and $selectedCount -gt 1) { $failure = 'tab_selection_ambiguous' }
    if ($failure -or $stage -eq 'baseline_tab') {
      Write-Host "tab_candidates=$($controls.Count) eligible_ids=$($ids.Count) selected=$selectedCount"
    }
    if ($failure) { Stop-Probe $failure }
    [pscustomobject]@{ Root = $uiaRoot; StripId = $stripId; Items = $items }
  }

  function Get-OwnedRegistrations {
    Assert-OwnedFrame
    $views = $shell.Windows()
    if ($views.Count -gt 64) { Stop-Probe 'shell_registration_limit' }
    for ($i = 0; $i -lt [int]$views.Count; $i++) {
      $entry = $views.Item($i)
      if ($null -eq $entry -or [IntPtr][long]$entry.HWND -ne $firstFrame) { continue }
      $identity = [Runtime.InteropServices.Marshal]::GetIUnknownForObject($entry)
      try { [pscustomobject]@{ Id = $identity; Entry = $entry } }
      finally { [void][Runtime.InteropServices.Marshal]::Release($identity) }
    }
  }

  function Test-ActiveTab($state, [string]$id) {
    return ($state.Items.Count -eq 2 -and $state.Items.Id -contains $aTab -and
            $state.Items.Id -contains $bTab -and
            @($state.Items | Where-Object { $_.Selected -and $_.Id -ceq $id }).Count -eq 1)
  }

  function Assert-OwnedPair {
    $live = @(Get-OwnedRegistrations)
    if ($live.Count -ne 2 -or $live.Id -notcontains $aEntry.Id -or
        $live.Id -notcontains $bEntry.Id) { Stop-Probe 'tab_registration_pair_changed' }
  }

  function Get-ExactView($registration, [string]$expected) {
    Assert-OwnedFrame
    if ([IntPtr][long]$registration.Entry.HWND -ne $firstFrame -or
        -not (Test-OwnedLocation $registration.Entry.LocationURL $expected)) { return $null }
    $doc = $registration.Entry.Document
    if ($null -eq $doc -or -not (Test-ExactFixturePath $doc.Folder.Self.Path $expected)) { return $null }
    [pscustomobject]@{ Document = $doc }
  }

  $stage = 'baseline_tab'
  $initial = Get-OwnedTabs
  $initialEntries = @(Get-OwnedRegistrations)
  if ($initial.Items.Count -ne 1 -or -not $initial.Items[0].Selected -or
      $initialEntries.Count -ne 1 -or $null -eq (Get-ExactView $initialEntries[0] $folderA)) {
    Stop-Probe 'initial_tab_or_registration'
  }
  $aTab = $initial.Items[0].Id
  $aEntry = $initialEntries[0]
  $buttonCondition = [System.Windows.Automation.PropertyCondition]::new(
    [System.Windows.Automation.AutomationElement]::AutomationIdProperty, 'AddButton')
  $buttons = $initial.Root.FindAll([System.Windows.Automation.TreeScope]::Descendants, $buttonCondition)
  if ($buttons.Count -ne 1) { Stop-Probe 'add_tab_missing_or_ambiguous' }
  $button = $buttons[0]
  $invoke = $null
  $buttonSameProcess = $button.Current.ProcessId -eq $explorerPid
  $buttonIsButton = $button.Current.ControlType -eq [System.Windows.Automation.ControlType]::Button
  $buttonEnabled = $button.Current.IsEnabled
  $buttonVisible = -not $button.Current.IsOffscreen
  $buttonInvokable = $button.TryGetCurrentPattern(
    [System.Windows.Automation.InvokePattern]::Pattern, [ref]$invoke)
  Write-Host "owned_add_button same_process=$buttonSameProcess is_button=$buttonIsButton enabled=$buttonEnabled visible=$buttonVisible invokable=$buttonInvokable"
  # Exact unique AddButton already found under the verified Explorer root.
  # Its localized accessible name is not an identity check.
  if (-not ($buttonSameProcess -and $buttonIsButton -and $buttonEnabled -and
            $buttonVisible -and $buttonInvokable)) { Stop-Probe 'add_tab_control' }
  $stage = 'invoke_owned_add_tab'
  Assert-OwnedFrame
  $invoke.Invoke()

  $stage = 'bind_new_tab'
  $clock = [Diagnostics.Stopwatch]::StartNew()
  $bEntry = $null
  do {
    $tabs = Get-OwnedTabs
    $entries = @(Get-OwnedRegistrations)
    $newTabs = @($tabs.Items | Where-Object { $_.Id -cne $aTab -and $_.Selected })
    $newEntries = @($entries | Where-Object { $_.Id -ne $aEntry.Id })
    if ($entries.Count -gt 2 -or $newEntries.Count -gt 1) { Stop-Probe 'new_registration_ambiguous' }
    if ($tabs.Items.Count -eq 2 -and $tabs.Items.Id -contains $aTab -and
        $newTabs.Count -eq 1 -and $entries.Count -eq 2 -and $newEntries.Count -eq 1 -and
        $null -ne (Get-ExactView $aEntry $folderA)) {
      $bTab = $newTabs[0].Id
      $bEntry = $newEntries[0]
      break
    }
    Start-Sleep -Milliseconds 125
  } while ($clock.Elapsed.TotalSeconds -lt 6)
  if ($null -eq $bEntry) { Stop-Probe 'new_tab_or_registration_not_proved' }

  $stage = 'navigate_owned_new_tab'
  Assert-OwnedPair
  if (-not (Test-ActiveTab (Get-OwnedTabs) $bTab) -or
      [IntPtr][long]$bEntry.Entry.HWND -ne $firstFrame) { Stop-Probe 'new_tab_became_stale' }
  # Only the new registration in this frame navigates. Its initial page is not inspected.
  $bEntry.Entry.Navigate2($folderB)

  function Wait-ActiveView($registration, [string]$tabId, [string]$expected) {
    $clock = [Diagnostics.Stopwatch]::StartNew()
    do {
      if (Test-ActiveTab (Get-OwnedTabs) $tabId) {
        Assert-OwnedPair
        $view = Get-ExactView $registration $expected
        if ($null -ne $view -and (Test-ActiveTab (Get-OwnedTabs) $tabId)) { return $view }
      }
      Start-Sleep -Milliseconds 125
    } while ($clock.Elapsed.TotalSeconds -lt 6)
    Stop-Probe 'active_fixture_view_not_proved'
  }

  function Select-OwnedTab([string]$id) {
    $state = Get-OwnedTabs
    $match = @($state.Items | Where-Object { $_.Id -ceq $id -and $_.CanSelect })
    if ($state.Items.Count -ne 2 -or $state.Items.Id -notcontains $aTab -or
        $state.Items.Id -notcontains $bTab -or $match.Count -ne 1) { Stop-Probe 'tab_target_not_unique' }
    Assert-OwnedFrame
    $match[0].Pattern.Select()
  }


  function Invoke-ProductCapture($registration, [string]$id, [string]$expected, [string]$tab, [string]$phase,
      [IntPtr]$pinnedView = [IntPtr]::Zero) {
    $null = Wait-ActiveView $registration $id $expected
    Assert-OwnedFrame
    $result = Invoke-CaptureBinary @('--ignored', '--exact', $testName, '--nocapture') @{
      QINGDOCK_HOSTED_EXPLORER_CAPTURE = '1'
      QINGDOCK_EXPLORER_PHASE = $phase
      QINGDOCK_EXPLORER_TAB = $tab
      QINGDOCK_EXPLORER_MARKER = $marker
      QINGDOCK_EXPLORER_HWND = [string]$firstFrame.ToInt64()
      QINGDOCK_EXPLORER_PID = [string]$explorerPid
      QINGDOCK_EXPLORER_VIEW_HWND = [string]$pinnedView.ToInt64()
    }
    foreach ($line in ($result.Stdout -split '\r?\n')) {
      if ($line -ceq 'panel_copy captured=true' -or $line -cmatch
          '^panel_copy_clipboard (formats=[0-9]+ sequence_nonzero=(true|false) owner_present=(true|false)|initialized=(true|false) sequence_nonzero=(true|false) still_empty=(true|false) owned=(true|false))$') {
        Write-Host $line
      }
      if ($line -cmatch '^panel_copy_(init source_foreground=(true|false) source_focus=(true|false) app_visible=(true|false)|trigger source_foreground=(true|false) source_focus=(true|false) app_hidden=(true|false) source_rect=(true|false))$') {
        Write-Host $line
      }
      if ($line -cmatch '^shell_empty_(view resolved=(true|false) owns_focus=(true|false)|native selection_hr=[0-9A-F]{8} array_present=(true|false) item_count_hr=[0-9A-F]{8} item_count_zero=(true|false)|array count_ok=(true|false) count_zero=(true|false))$') {
        Write-Host $line
      }
      if ($line -cmatch '^panel_capture trigger_received=(true|false) read_started=(true|false) presented=(true|false) passive=(true|false) source_foreground=(true|false) source_focus=(true|false) origin=(true|false) current=(true|false) error_present=(true|false) explorer_unavailable=(true|false) input_none=(true|false) text_empty=(true|false) kinds_empty=(true|false) empty_menu=(true|false)$') {
        Write-Host $line
      }
      if ($line -cmatch '^capture_probe phase=(outside|selected) (focus_in_view=(true|false)|result=(files|empty|text_route|unavailable|not_explorer) exact=(true|false) stable=(true|false) stale_closed=(true|false))$') {
        Write-Host $line
      }
    }
    if ($phase -in @('outside', 'copy_path', 'empty_panel')) {
      try {
        $count = if ($phase -eq 'empty_panel') { 0 } else { 1 }
        Check-Selection $registration $id $expected $count $false
      } catch {
        Write-Host "${phase}_fixture=unmet reason=selection_after_capture"
        throw
      }
    }
    if ($result.Exit -ne 0 -or $result.Stdout -cnotmatch '(?m)^test result: ok\. 1 passed; 0 failed;') {
      $reason = 'capture_test_exit_or_count'
      foreach ($known in @('fixture foreground', 'fixture canonical folder',
          'fixture folder differs from its canonical local path', 'fixture metadata',
          'fixture focus changed before capture', 'exact active fixture view not verified',
          'fixture pinned tab', 'fixture pinned view handle', 'fixture pinned view or focus changed',
          'fixture focus condition not established',
          'fixture active view or focus changed after capture',
          'product capture differed from verified fixture expectation',
          'panel copy clipboard not empty', 'panel copy clipboard emptiness unverified', 'panel copy clipboard lock',
          'panel copy clipboard owner prevents initialization', 'panel copy clipboard sequence initialization failed',
          'panel copy source changed during init', 'panel copy hide test window', 'panel copy trigger precondition',
          'panel copy captured file or origin', 'panel copy action absent', 'panel copy action ambiguous',
          'panel capture origin or readable input', 'panel fixture view changed',
          'panel empty input state', 'panel empty candidates', 'panel empty dismissal',
          'panel empty clipboard sequence changed',
          'panel copy native hit', 'panel copy dispatch', 'panel copy receipt timeout',
          'panel copy clipboard ownership', 'panel copy exact path or cleanup', 'panel copy dismissal')) {
        if ($result.Stderr.Contains($known)) { $reason = $known; break }
      }
      if ($phase -eq 'outside' -and $reason.StartsWith('fixture ')) {
        Write-Host 'outside_fixture=unmet reason=native_capture_precondition'
      }
      Stop-Probe $reason
    }
    $null = Wait-ActiveView $registration $id $expected
    if ($phase -in @('locate', 'outside_locate')) {
      $rows = [regex]::Matches($result.Stdout, '(?m)^owned_view_hwnd=([1-9][0-9]*) focus_in_view=(true|false)\r?$')
      if ($rows.Count -ne 1) { Stop-Probe 'owned_view_receipt' }
      return [pscustomobject]@{
        Hwnd = [IntPtr]::new([long]$rows[0].Groups[1].Value)
        InView = $rows[0].Groups[2].Value -ceq 'true'
      }
    }
    if ($phase -eq 'empty_panel') {
      $rows = [regex]::Matches($result.Stdout,
        '(?m)^panel_empty generic=true copy_paths=false clipboard_sequence_nonzero=(true|false) clipboard_sequence_unchanged=true\r?$')
      if ($rows.Count -ne 1) { Stop-Probe 'panel_empty_result_receipt' }
      Write-Host "product_panel_empty tab=$tab accepted=true clipboard_sequence_observable=$($rows[0].Groups[1].Value)"
      return
    }
    if ($phase -eq 'copy_path') {
      if ([regex]::Matches($result.Stdout,
          '(?m)^panel_copy exact_path=true clipboard_clean=true source_foreground=true\r?$').Count -ne 1) {
        Stop-Probe 'panel_copy_result_receipt'
      }
      Write-Host "product_panel_copy tab=$tab clipboard_exact=true cleanup=true"
      return
    }
    $kind = if ($phase -eq 'outside') { '(text_route|unavailable)' } else { 'files' }
    $expectedLine = '(?m)^capture_probe phase=' + $phase + ' result=' + $kind +
      ' exact=true stable=true stale_closed=true\r?$'
    if ([regex]::Matches($result.Stdout, $expectedLine).Count -ne 1) { Stop-Probe 'capture_result_receipt' }
    Write-Host "product_capture phase=$phase tab=$tab accepted=true"
    if ($phase -eq 'selected' -and $tab -eq 'b') {
      $rows = [regex]::Matches($result.Stdout, '(?m)^captured_view_hwnd=([1-9][0-9]*)\r?$')
      if ($rows.Count -ne 1) { Stop-Probe 'captured_view_receipt' }
      return [IntPtr]::new([long]$rows[0].Groups[1].Value)
    }
  }

  function Focus-OwnedFileView($registration, [string]$id, [string]$expected, [string]$tab, $location) {
    $hwnd = $location.Hwnd
    $null = Wait-ActiveView $registration $id $expected
    [uint32]$viewPid = 0
    [void][ExplorerPreflight]::GetWindowThreadProcessId($hwnd, [ref]$viewPid)
    if ($hwnd -eq $firstFrame -or [ExplorerPreflight]::GetAncestor($hwnd, 2) -ne $firstFrame -or
        $viewPid -ne $explorerPid -or -not [ExplorerPreflight]::IsWindowVisible($hwnd)) {
      Stop-Probe 'native_view_ownership'
    }

    $ae = [System.Windows.Automation.AutomationElement]
    $ct = [System.Windows.Automation.ControlType]
    $pc = [System.Windows.Automation.PropertyCondition]
    $pane = $ae::FromHandle($hwnd)
    if ($null -eq $pane -or [IntPtr][long]$pane.Current.NativeWindowHandle -ne $hwnd -or
        $pane.Current.ProcessId -ne $explorerPid -or $pane.Current.IsOffscreen) { Stop-Probe 'uia_view_ownership' }

    $type = [System.Windows.Automation.OrCondition]::new([System.Windows.Automation.Condition[]]@(
      $pc::new($ae::ControlTypeProperty, $ct::ListItem), $pc::new($ae::ControlTypeProperty, $ct::DataItem)))
    $name = [System.Windows.Automation.OrCondition]::new([System.Windows.Automation.Condition[]]@(
      $pc::new($ae::NameProperty, 'same-name'), $pc::new($ae::NameProperty, 'same-name.txt')))
    $targetCondition = [System.Windows.Automation.AndCondition]::new(
      [System.Windows.Automation.Condition[]]@($type, $name))
    $items = $pane.FindAll([System.Windows.Automation.TreeScope]::Descendants, $targetCondition)
    Write-Host "focus_target_candidates=$($items.Count) tab=$tab"
    if ($items.Count -gt 1) { Stop-Probe 'owned_focus_target_ambiguous' }
    $target = $pane
    if ($items.Count -eq 1) {
      $target = $items[0]
      $selected = $null
      if (-not $target.TryGetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern,
          [ref]$selected) -or -not $selected.Current.IsSelected) { Stop-Probe 'uia_item_selection_unproved' }
    }
    if ($target.Current.ProcessId -ne $explorerPid -or $target.Current.IsOffscreen -or
        -not $target.Current.IsEnabled -or -not $target.Current.IsKeyboardFocusable) {
      Stop-Probe 'owned_focus_target_unavailable'
    }
    $recheck = Invoke-ProductCapture $registration $id $expected $tab 'locate'
    if ($recheck.Hwnd -ne $hwnd) { Stop-Probe 'focus_target_view_changed' }
    Assert-OwnedFrame
    $target.SetFocus()
  }

  function Focus-OwnedActiveTab([string]$id) {
    $state = Get-OwnedTabs
    $active = @($state.Items | Where-Object { $_.Id -ceq $id -and $_.Selected -and $_.CanSelect })
    if (-not (Test-ActiveTab $state $id) -or $active.Count -ne 1) {
      Stop-Probe 'outside_tab_identity_unproved'
    }
    $target = $active[0].Element
    $current = $target.Current
    $pattern = $active[0].Pattern.Current
    $container = $pattern.SelectionContainer
    if (($target.GetRuntimeId() -join '.') -cne $id -or $current.ProcessId -ne $explorerPid -or
        $current.ControlType -ne [System.Windows.Automation.ControlType]::TabItem -or
        $current.IsOffscreen -or -not $current.IsEnabled -or -not $current.IsKeyboardFocusable -or
        -not $pattern.IsSelected -or $null -eq $container -or
        $container.Current.ProcessId -ne $explorerPid -or $container.Current.IsOffscreen -or
        ($container.GetRuntimeId() -join '.') -cne $state.StripId) {
      Stop-Probe 'outside_tab_focus_target_unavailable'
    }
    $walker = [System.Windows.Automation.TreeWalker]::RawViewWalker
    $parent = $target
    for ($depth = 0; $depth -lt 8; $depth++) {
      $parent = $walker.GetParent($parent)
      if ($null -eq $parent -or $parent.Current.ProcessId -ne $explorerPid) { break }
      if (($parent.GetRuntimeId() -join '.') -ceq $state.StripId) {
        Assert-OwnedFrame
        $target.SetFocus()
        return
      }
    }
    Stop-Probe 'outside_tab_parent_unproved'
  }

  function Check-Selection($registration, [string]$tabId, [string]$expected, [int]$count, [bool]$setItem) {
    $view = Wait-ActiveView $registration $tabId $expected
    $expectedFile = Join-Path $expected 'same-name.txt'
    if ($setItem) {
      $item = $view.Document.Folder.ParseName('same-name.txt')
      if ($null -eq $item -or -not (Test-ExactFixturePath $item.Path $expectedFile) -or
          -not (Test-ActiveTab (Get-OwnedTabs) $tabId)) { Stop-Probe 'selection_target' }
      Assert-OwnedFrame
      # SELECT | DESELECTOTHERS | ENSUREVISIBLE | FOCUSED
      $view.Document.SelectItem($item, 29)
    }
    $view = Wait-ActiveView $registration $tabId $expected
    $selected = $view.Document.SelectedItems()
    $actual = [int]$selected.Count
    $exact = $actual -eq $count -and ($actual -eq 0 -or
      ($actual -eq 1 -and (Test-ExactFixturePath $selected.Item(0).Path $expectedFile)))
    $state = Get-OwnedTabs
    $focusCondition = [System.Windows.Automation.PropertyCondition]::new(
      [System.Windows.Automation.AutomationElement]::HasKeyboardFocusProperty, $true)
    $focus = $state.Root.FindAll([System.Windows.Automation.TreeScope]::Descendants, $focusCondition)
    $fileItemFocus = $focus.Count -eq 1 -and
      $focus[0].Current.ProcessId -eq $explorerPid -and -not $focus[0].Current.IsOffscreen -and
      $focus[0].Current.ControlType -eq [System.Windows.Automation.ControlType]::ListItem -and
      $focus[0].Current.Name -cin @('same-name', 'same-name.txt')
    Assert-OwnedPair
    $stillCurrent = (Test-ActiveTab $state $tabId) -and
      $null -ne (Get-ExactView $registration $expected)
    Write-Host "stage=$stage count=$actual exact=$exact active_view_stable=$stillCurrent file_item_keyboard_focus=$fileItemFocus"
    if (-not $exact -or -not $stillCurrent) { Stop-Probe 'selection_or_active_view' }
  }

  $stage = 'b_select'
  Check-Selection $bEntry $bTab $folderB 1 $true
  $stage = 'a_empty'
  Select-OwnedTab $aTab
  Check-Selection $aEntry $aTab $folderA 0 $false
  if (-not $OutsideOnly) {
    $stage = 'a_empty_panel_focus'
    $location = Invoke-ProductCapture $aEntry $aTab $folderA 'a' 'locate'
    Write-Host "native_empty_pane_focus tab=a focus_in_view=$($location.InView)"
    if (-not $location.InView) { Stop-Probe 'empty_panel_focused_pane_unproved' }
    $stage = 'a_empty_panel'
    Check-Selection $aEntry $aTab $folderA 0 $false
    Invoke-ProductCapture $aEntry $aTab $folderA 'a' 'empty_panel'
    $stage = 'b_retained_after_empty_panel'
    Select-OwnedTab $bTab
    Check-Selection $bEntry $bTab $folderB 1 $false
    Select-OwnedTab $aTab
  }
  $stage = 'a_select'
  Check-Selection $aEntry $aTab $folderA 1 $true
  $stage = 'b_retained'
  Select-OwnedTab $bTab
  Check-Selection $bEntry $bTab $folderB 1 $false
  $stage = 'a_retained'
  Select-OwnedTab $aTab
  Check-Selection $aEntry $aTab $folderA 1 $false
  Write-Host 'fixture_verified=owned_same_frame_tabs tabs=2 independent_selections=true shell_empty_verified=true'

  $stage = 'a_focus_before_refocus'
  $before = Invoke-ProductCapture $aEntry $aTab $folderA 'a' 'locate'
  Write-Host "native_focus_before_refocus tab=a focus_in_view=$($before.InView)"
  if (-not $before.InView) { Focus-OwnedFileView $aEntry $aTab $folderA 'a' $before }
  $stage = 'a_capture_selected'
  Check-Selection $aEntry $aTab $folderA 1 $false
  Invoke-ProductCapture $aEntry $aTab $folderA 'a' 'selected'
  if (-not $OutsideOnly) {
    $stage = 'a_panel_copy'
    Invoke-ProductCapture $aEntry $aTab $folderA 'a' 'copy_path'
  }

  $stage = 'b_focus_before_refocus'
  Select-OwnedTab $bTab
  Check-Selection $bEntry $bTab $folderB 1 $false
  $locationB = Invoke-ProductCapture $bEntry $bTab $folderB 'b' 'locate'
  Write-Host "native_focus_before_refocus tab=b focus_in_view=$($locationB.InView)"
  if (-not $locationB.InView) { Focus-OwnedFileView $bEntry $bTab $folderB 'b' $locationB }
  $stage = 'b_capture_selected'
  Check-Selection $bEntry $bTab $folderB 1 $false
  $bCapturedView = Invoke-ProductCapture $bEntry $bTab $folderB 'b' 'selected'
  if (-not $OutsideOnly) {
    $stage = 'b_panel_copy'
    Invoke-ProductCapture $bEntry $bTab $folderB 'b' 'copy_path'
    Write-Host 'outcome=owned_same_frame_panel_verified empty_panel=a panel_clipboard_tabs=2 outside=not_run'
    return
  }

  $stage = 'b_outside_focus_setup'
  try {
    $outside = Invoke-ProductCapture $bEntry $bTab $folderB 'b' 'outside_locate' $bCapturedView
    Write-Host "native_focus_before_outside_setup tab=b focus_in_view=$($outside.InView)"
    if ($outside.InView) {
      Focus-OwnedActiveTab $bTab
      $refocused = Invoke-ProductCapture $bEntry $bTab $folderB 'b' 'outside_locate' $bCapturedView
      Write-Host "native_focus_after_tab_focus tab=b focus_in_view=$($refocused.InView)"
      if ($refocused.Hwnd -ne $outside.Hwnd -or $refocused.InView) {
        Stop-Probe 'outside_focus_precondition_absent'
      }
    }
    Check-Selection $bEntry $bTab $folderB 1 $false
  } catch {
    Write-Host 'outside_fixture=unmet'
    throw
  }
  $stage = 'b_capture_outside'
  Invoke-ProductCapture $bEntry $bTab $folderB 'b' 'outside' $bCapturedView
  Write-Host 'outcome=owned_same_frame_product_capture_verified outside_safe=true selected_tabs=2 panel_clipboard_tabs=0 product_empty=not_exercised'
}
catch {
  $chain = @()
  $errorNode = $_.Exception
  for ($depth = 0; $depth -lt 6 -and $null -ne $errorNode; $depth++) {
    $entry = '{0}/0x{1:X8}' -f $errorNode.GetType().Name, $errorNode.HResult
    if ($errorNode -is [ComponentModel.Win32Exception]) {
      $entry += "/win32=$($errorNode.NativeErrorCode)"
    }
    $chain += $entry
    $errorNode = $errorNode.InnerException
  }
  Write-Host "outcome=probe_error stage=$stage chain=$($chain -join ',')"
  exit 1
}
finally {
  if ($null -ne $root -and [IO.Directory]::Exists($root)) {
    try {
      [IO.Directory]::Delete($root, $true)
    } catch {
      Write-Host 'fixture_cleanup=deferred_to_runner_teardown'
    }
  }
}
