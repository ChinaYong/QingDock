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
    [DllImport("user32.dll")] public static extern System.IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] public static extern System.IntPtr GetFocus();
    [DllImport("user32.dll")] public static extern bool IsChild(System.IntPtr parent, System.IntPtr child);
    [DllImport("user32.dll", CharSet = CharSet.Unicode, ExactSpelling = true)]
    public static extern bool SetPropW(System.IntPtr hwnd, string key, System.IntPtr value);
    [DllImport("user32.dll", CharSet = CharSet.Unicode, ExactSpelling = true)]
    public static extern System.IntPtr RemovePropW(System.IntPtr hwnd, string key);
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
$readyKey = 'QingDockCI.SelectionReady'
$requestKey = 'QingDockCI.SelectionRequest'
$replyKey = 'QingDockCI.SelectionReply'
function Clear-FixtureTransport {
    foreach ($key in @($readyKey, $requestKey, $replyKey)) {
        [void][QingDockSelectionFixture]::RemovePropW($handle, $key)
    }
}
function Set-FixtureSelection([int] $Command) {
    switch ($Command) {
        4 { $window.Hide(); return 1 }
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

$script:fixtureReady = $false

$process = $null
$timer = [System.Windows.Threading.DispatcherTimer]::new()
$timer.Interval = [TimeSpan]::FromMilliseconds(50)
$clock = [Diagnostics.Stopwatch]::new()
$timer.Add_Tick({
    # Allow for variable hosted runner speed in the cumulative native tests.
    # Leave 25 seconds of the 120-second CI step for wrapper setup and cleanup.
    if ($process.HasExited -or $clock.ElapsedMilliseconds -ge 95000) {
        $timer.Stop()
        Clear-FixtureTransport
        $window.Dispatcher.BeginInvokeShutdown([System.Windows.Threading.DispatcherPriority]::Normal)
        return
    }
    if (-not $script:fixtureReady) {
        $script:fixtureReady = [QingDockSelectionFixture]::SetPropW($handle, $readyKey, [IntPtr]1)
        if (-not $script:fixtureReady) { return }
    }
    # The request is a bounded fixture command, never text or an external HWND.
    $command = [QingDockSelectionFixture]::RemovePropW($handle, $requestKey).ToInt64()
    if ($command -ge 1 -and $command -le 4) {
        $handlingStart = $clock.ElapsedMilliseconds
        try {
            $stage = Set-FixtureSelection ([int]$command)
        } catch {
            $stage = 5
            [Console]::WriteLine("WPF selection fixture exception: $($_.Exception.GetType().Name)")
        }
        $foreground = [QingDockSelectionFixture]::GetForegroundWindow() -eq $handle
        $focus = [QingDockSelectionFixture]::GetFocus()
        $nativeFocus = if ($focus -eq [IntPtr]::Zero) { 'none' }
            elseif ($focus -eq $handle) { 'root' }
            elseif ([QingDockSelectionFixture]::IsChild($handle, $focus)) { 'owned_child' }
            else { 'other' }
        $published = [QingDockSelectionFixture]::SetPropW($handle, $replyKey, [IntPtr](16 * $command + $stage))
        $handlingMs = $clock.ElapsedMilliseconds - $handlingStart
        [Console]::WriteLine("WPF selection fixture: command=$command stage=$stage published=$published foreground=$foreground native_focus=$nativeFocus handling_ms=$handlingMs")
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
    Clear-FixtureTransport
    if ($null -ne $process -and -not $process.HasExited) {
        Stop-Process -Id $process.Id -Force
    }
    Remove-Item Env:QINGDOCK_CI_UIA_WINDOW -ErrorAction SilentlyContinue
}
