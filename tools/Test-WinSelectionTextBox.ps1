# Hosted Windows smoke companion; never packaged with QingDock.
param([Parameter(Mandatory = $true)][string] $Executable)
$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted' -or
    -not $env:QINGDOCK_CI_CAPTURE -or [Threading.Thread]::CurrentThread.GetApartmentState() -ne 'STA') {
    throw 'The WPF selection fixture requires the hosted Windows smoke job in STA mode.'
}

[Console]::WriteLine('WPF smoke wrapper: stage=entry')
Add-Type -AssemblyName PresentationFramework, UIAutomationClient, UIAutomationTypes
$uiaReferences = @(
    [System.Windows.Automation.AutomationElement].Assembly.Location
    [System.Windows.Automation.ControlType].Assembly.Location
)
Add-Type -ReferencedAssemblies $uiaReferences -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using System.Threading;
using System.Windows.Automation;
public static class QingDockSelectionFixture {
    private static int warmState;
    private static string warmPhase = "worker_start";
    public static int WarmState { get { return Volatile.Read(ref warmState); } }
    public static string WarmPhase { get { return Volatile.Read(ref warmPhase); } }

    public static void StartOwnedUiaWarmup(IntPtr hwnd, int pid, string editId) {
        // UIA can call back into WPF on its dispatcher. Use a separate MTA
        // and never query global focus or scan outside the owned window.
        var worker = new Thread(() => {
            int stage = -1;
            try {
                Volatile.Write(ref warmPhase, "native_owner");
                uint windowPid;
                if (GetWindowThreadProcessId(hwnd, out windowPid) == 0 || windowPid != (uint)pid) return;
                Volatile.Write(ref warmPhase, "from_handle");
                var root = AutomationElement.FromHandle(hwnd);
                Volatile.Write(ref warmPhase, "root_identity");
                if (root == null || root.Current.ProcessId != pid
                    || root.Current.NativeWindowHandle != unchecked((int)hwnd.ToInt64())) return;
                Volatile.Write(ref warmPhase, "find_owned_edit");
                var edit = root.FindFirst(TreeScope.Descendants,
                    new PropertyCondition(AutomationElement.AutomationIdProperty, editId));
                stage = -2;
                Volatile.Write(ref warmPhase, "edit_identity");
                if (edit == null || edit.Current.ProcessId != pid || edit.Current.ControlType != ControlType.Edit) return;
                Volatile.Write(ref warmPhase, "text_pattern");
                object pattern;
                if (!edit.TryGetCurrentPattern(TextPattern.Pattern, out pattern)) return;
                // Only the owned element's focus state, no text or ranges.
                Volatile.Write(ref warmPhase, "edit_focus");
                stage = edit.Current.HasKeyboardFocus ? 2 : 1;
            } catch (Exception) {
                stage = -3;
            } finally {
                Volatile.Write(ref warmState, stage);
            }
        });
        worker.IsBackground = true;
        worker.SetApartmentState(ApartmentState.MTA);
        worker.Start();
    }

    [DllImport("user32.dll")] private static extern uint GetWindowThreadProcessId(IntPtr hwnd, out uint pid);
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

[Console]::WriteLine('WPF smoke wrapper: stage=types_ready')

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
$warmEditId = 'QingDockCI.OwnedWpfEdit'
[System.Windows.Automation.AutomationProperties]::SetAutomationId($edit, $warmEditId)
$window.Content = $edit

$handle = [System.Windows.Interop.WindowInteropHelper]::new($window).EnsureHandle()
$readyKey = 'QingDockCI.SelectionReady'
$requestKey = 'QingDockCI.SelectionRequest'
$replyKey = 'QingDockCI.SelectionReply'
$focusKey = 'QingDockCI.SelectionFocused'
function Clear-FixtureTransport {
    foreach ($key in @($readyKey, $requestKey, $replyKey, $focusKey)) {
        [void][QingDockSelectionFixture]::RemovePropW($handle, $key)
    }
}
function Test-FixtureSelection {
    return ($edit.Text.Equals($buffer, [StringComparison]::Ordinal) -and
        $edit.SelectionStart -eq $script:fixtureStart -and
        $edit.SelectionLength -eq $script:fixtureExpected.Length -and
        $edit.SelectedText.Equals($script:fixtureExpected, [StringComparison]::Ordinal))
}

function Set-FixtureSelection([int] $Command) {
    switch ($Command) {
        4 { $window.Hide(); return 1 }
        1 { $script:fixtureStart = 0; $script:fixtureExpected = $code }
        2 { $script:fixtureStart = 0; $script:fixtureExpected = '' }
        3 { $script:fixtureStart = $code.Length; $script:fixtureExpected = $blank }
        default { return 0 }
    }
    if (-not $window.IsVisible) { return 3 }
    $edit.Select($script:fixtureStart, $script:fixtureExpected.Length)
    if (-not (Test-FixtureSelection)) { return 4 }
    return 1
}

function Initialize-OwnedWpfProvider {
    # Give the actual WPF provider a head start; the app smoke must still
    # perform the same real selection within its unchanged production limit.
    [Console]::WriteLine('WPF smoke wrapper: stage=show_owned_window')
    $showClock = [Diagnostics.Stopwatch]::StartNew()
    $window.Show()
    [Console]::WriteLine("WPF smoke wrapper: stage=owned_window_shown elapsed_ms=$($showClock.ElapsedMilliseconds)")
    try {
        [void]$window.Activate()
        $window.UpdateLayout()
        [void]$edit.Focus()
        # Move Show and the initial Select out of the command-1 ACK budget.
        # Keep this non-topmost window shown until the existing hide command.
        # No transport receipt is issued until the app submits a fresh request.
        $stageClock = [Diagnostics.Stopwatch]::StartNew()
        [Console]::WriteLine('WPF smoke wrapper: stage=prestage_command_1')
        $initial = Set-FixtureSelection 1
        [Console]::WriteLine("WPF smoke wrapper: stage=command_1_prepared status=$initial elapsed_ms=$($stageClock.ElapsedMilliseconds)")
        if ($initial -ne 1) { throw 'The owned WPF source did not stage the exact initial selection.' }
        [Console]::WriteLine('WPF smoke wrapper: stage=owned_window_ready')
        $frame = [System.Windows.Threading.DispatcherFrame]::new()
        # Only fixture startup gets extra headroom for a slow hosted UIA service.
        $warmBudgetMs = 8000
        $warmClock = [Diagnostics.Stopwatch]::StartNew()
        $poll = [System.Windows.Threading.DispatcherTimer]::new()
        $poll.Interval = [TimeSpan]::FromMilliseconds(25)
        $poll.Add_Tick({
            if ([QingDockSelectionFixture]::WarmState -ne 0 -or $warmClock.ElapsedMilliseconds -ge $warmBudgetMs) {
                $frame.Continue = $false
            }
        }.GetNewClosure())
        [QingDockSelectionFixture]::StartOwnedUiaWarmup($handle, $PID, $warmEditId)
        $poll.Start()
        try {
            [System.Windows.Threading.Dispatcher]::PushFrame($frame)
        } finally {
            $poll.Stop()
        }
        $stage = [QingDockSelectionFixture]::WarmState
        $elapsed = $warmClock.ElapsedMilliseconds
        $phase = [QingDockSelectionFixture]::WarmPhase
        [Console]::WriteLine("WPF provider preflight: stage=$stage phase=$phase elapsed_ms=$elapsed budget_ms=$warmBudgetMs")
        if ($stage -lt 1 -or $elapsed -ge $warmBudgetMs) {
            throw 'The owned WPF UI Automation provider did not become ready.'
        }
    } catch {
        $window.Hide()
        throw
    }
}

$script:fixtureReady = $false
$script:lastFixtureCommand = 0
$script:focusedFixtureCommand = 0
$script:focusPublished = $false

$process = $null
$timer = [System.Windows.Threading.DispatcherTimer]::new()
$timer.Interval = [TimeSpan]::FromMilliseconds(50)
$clock = [Diagnostics.Stopwatch]::new()
$timer.Add_Tick({
    # Allow for variable hosted runner speed in the cumulative native tests.
    # Leave 25 seconds of the 120-second CI step for the wrapper, including its separate 8-second preflight.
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
        if ($command -ne ($script:lastFixtureCommand + 1)) {
            [Console]::WriteLine("WPF selection fixture: command=$command phase=out_of_order")
            return
        }
        $script:lastFixtureCommand = $command
        $script:focusedFixtureCommand = 0
        $script:focusPublished = $false
        [void][QingDockSelectionFixture]::RemovePropW($handle, $focusKey)
        $handlingStart = $clock.ElapsedMilliseconds
        $operation = if ($command -eq 1) { 'validate_prepared_range' }
            elseif ($command -eq 4) { 'hide' } else { 'apply_range' }
        $foregroundIsFixture = [QingDockSelectionFixture]::GetForegroundWindow() -eq $handle
        [Console]::WriteLine("WPF selection fixture: command=$command phase=prepare operation=$operation fixture_foreground=$foregroundIsFixture")
        try {
            if ($command -eq 1) {
                # Do not repair or reuse a receipt if the prepared source changed.
                # A fresh logical ACK still requires the exact current WPF range.
                $stage = if (-not $window.IsVisible) { 3 }
                    elseif (-not (Test-FixtureSelection)) { 4 } else { 1 }
            } else {
                $stage = Set-FixtureSelection ([int]$command)
            }
        } catch {
            $stage = 5
            [Console]::WriteLine("WPF selection fixture: command=$command phase=prepare_exception operation=$operation type=$($_.Exception.GetType().Name)")
        }
        # Release only the logical range ACK first so QingDock can offer its
        # existing native foreground handoff. This alone cannot start capture.
        $published = [QingDockSelectionFixture]::SetPropW($handle, $replyKey, [IntPtr](16 * $command + $stage))
        $handlingMs = $clock.ElapsedMilliseconds - $handlingStart
        [Console]::WriteLine("WPF selection fixture: command=$command stage=$stage published=$published phase=logical_ack handling_ms=$handlingMs")
        if ($published -and $stage -eq 1 -and $command -lt 4) {
            $script:focusedFixtureCommand = $command
            try {
                if (-not $window.IsActive) { [void]$window.Activate() }
                [void][QingDockSelectionFixture]::AllowSetForegroundWindow([uint32] $process.Id)
                [void]$edit.Focus()
                [Console]::WriteLine("WPF selection fixture: command=$command phase=focus_attempt keyboard_focused=$($edit.IsKeyboardFocused)")
            } catch {
                $script:focusedFixtureCommand = 0
                [Console]::WriteLine("WPF selection fixture: command=$command phase=focus_exception type=$($_.Exception.GetType().Name)")
            }
        }
    }
    if ($script:focusedFixtureCommand -gt 0 -and $window.IsVisible -and $window.IsActive -and
        $edit.IsKeyboardFocused -and [QingDockSelectionFixture]::GetForegroundWindow() -eq $handle -and
        (Test-FixtureSelection)) {
        if (-not $script:focusPublished) {
            $script:focusPublished = [QingDockSelectionFixture]::SetPropW(
                $handle, $focusKey, [IntPtr]($script:focusedFixtureCommand))
            [Console]::WriteLine("WPF selection fixture: command=$script:focusedFixtureCommand phase=exact_focus published=$script:focusPublished")
        }
    } elseif ($script:focusPublished) {
        [void][QingDockSelectionFixture]::RemovePropW($handle, $focusKey)
        $script:focusPublished = $false
    }
})
try {
    Initialize-OwnedWpfProvider
    $env:QINGDOCK_CI_UIA_WINDOW = [string]::Format(
        [Globalization.CultureInfo]::InvariantCulture, '{0}:{1}', $PID, $handle.ToInt64())
    $process = Start-Process -FilePath $Executable -ArgumentList '--smoke-test' -PassThru
    [Console]::WriteLine('WPF smoke wrapper: stage=app_started')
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
