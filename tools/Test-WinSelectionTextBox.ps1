# Hosted Windows smoke companion; never packaged with QingDock.
param([Parameter(Mandatory = $true)][string] $Executable)
$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted' -or
    -not $env:QINGDOCK_CI_CAPTURE -or [Threading.Thread]::CurrentThread.GetApartmentState() -ne 'STA') {
    throw 'The WPF selection fixture requires the hosted Windows smoke job in STA mode.'
}

Add-Type -AssemblyName PresentationFramework
Add-Type -TypeDefinition @'
using System.Runtime.InteropServices;
public static class QingDockSelectionFixture {
    [DllImport("user32.dll")] public static extern bool AllowSetForegroundWindow(uint pid);
}
'@

# Keep a suffix after the code so selection explicitly includes its final CRLF.
$code = "  if ok {`r`n    run()`r`n"
$blank = "  `r`n`t "
$buffer = $code + $blank
$window = [System.Windows.Window]::new()
$window.Title = "QingDock WPF selection fixture $PID"
$window.Width = 420
$window.Height = 220
$window.ShowInTaskbar = $false
$edit = [System.Windows.Controls.TextBox]::new()
$edit.AcceptsReturn = $true
$edit.IsReadOnly = $true
$edit.Text = $buffer
$window.Content = $edit

$handle = [System.Windows.Interop.WindowInteropHelper]::new($window).EnsureHandle()
$source = [System.Windows.Interop.HwndSource]::FromHwnd($handle)
function Set-FixtureSelection([int] $Command) {
    switch ($Command) {
        0 { $window.Hide(); return 1 }
        1 { $start = 0; $expected = $code }
        2 { $start = 0; $expected = '' }
        3 { $start = $code.Length; $expected = $blank }
        default { return 0 }
    }
    if (-not $window.IsVisible) { $window.Show() }
    if (-not $window.IsActive -and -not $window.Activate()) { return 2 }
    [void][QingDockSelectionFixture]::AllowSetForegroundWindow([uint32] $process.Id)
    [void]$edit.Focus()
    if (-not $edit.IsKeyboardFocused) { return 3 }
    $edit.Select($start, $expected.Length)
    if (-not $edit.Text.Equals($buffer, [StringComparison]::Ordinal) -or
        $edit.SelectionStart -ne $start -or $edit.SelectionLength -ne $expected.Length -or
        -not $edit.SelectedText.Equals($expected, [StringComparison]::Ordinal)) {
        return 4
    }
    return 1
}

$script:fixtureReply = 0
$hook = [System.Windows.Interop.HwndSourceHook] {
    param([IntPtr] $hwnd, [int] $message, [IntPtr] $wParam, [IntPtr] $lParam, [ref] $handled)
    if ($message -ne 0x8539) { return [IntPtr]::Zero }  # WM_APP + 0x539
    $handled.Value = $true
    if ($lParam.ToInt64() -eq 1) { return [IntPtr] $script:fixtureReply }
    $command = $wParam.ToInt32()
    if ($command -ge 0 -and $command -le 3) {
        # Tag each result so the requester cannot reuse an old acknowledgement.
        $script:fixtureReply = 16 * $command + (Set-FixtureSelection $command)
    }
    return [IntPtr]::Zero
}
$source.AddHook($hook)

$process = $null
$timer = [System.Windows.Threading.DispatcherTimer]::new()
$timer.Interval = [TimeSpan]::FromMilliseconds(50)
$clock = [Diagnostics.Stopwatch]::new()
$timer.Add_Tick({
    if ($process.HasExited -or $clock.ElapsedMilliseconds -ge 45000) {
        $timer.Stop()
        $window.Dispatcher.BeginInvokeShutdown([System.Windows.Threading.DispatcherPriority]::Normal)
    }
})
try {
    $env:QINGDOCK_CI_UIA_WINDOW = [string]::Format(
        [Globalization.CultureInfo]::InvariantCulture, '{0}:{1}', $PID, $handle.ToInt64())
    $process = Start-Process -FilePath $Executable -ArgumentList '--smoke-test' -PassThru
    $clock.Start()
    $timer.Start()
    [System.Windows.Threading.Dispatcher]::Run()
    if (-not $process.HasExited) { throw 'QingDock smoke test timed out' }
    if ($process.ExitCode -ne 0) { throw "QingDock smoke test failed: $($process.ExitCode)" }
} finally {
    $timer.Stop()
    if ($null -ne $process -and -not $process.HasExited) {
        Stop-Process -Id $process.Id -Force
    }
    Remove-Item Env:QINGDOCK_CI_UIA_WINDOW -ErrorAction SilentlyContinue
}
