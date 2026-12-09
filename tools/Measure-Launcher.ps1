# Read-only, run from Windows PowerShell 5.1+ or PowerShell 7.
# Start the selected launcher yourself and let it settle. Use -Names QingDock or -Names uTools for a one-app run.
[CmdletBinding()]
param(
  [ValidateNotNullOrEmpty()][string[]] $Names = @('QingDock', 'uTools'),
  [ValidateRange(2, 60)][int] $Samples = 6,
  [ValidateRange(1, 15)][int] $IntervalSeconds = 2
)
$started = [System.Diagnostics.Stopwatch]::StartNew()
$measurements = [System.Collections.Generic.List[object]]::new()

function Get-PrivateWorkingSet {
  param([System.Diagnostics.Process[]] $Instances)
  # The provider has invariant property names, unlike Get-Counter path labels.
  # Join by PID rather than perfmon instance names such as app, app#1.
  $filter = ($Instances | ForEach-Object { 'IDProcess = ' + [int] $_.Id }) -join ' OR '
  $privateByPid = @{}
  try {
    foreach ($row in @(Get-CimInstance -ClassName Win32_PerfRawData_PerfProc_Process -Filter $filter -OperationTimeoutSec 2 -ErrorAction Stop)) {
      $counter = $row.CimInstanceProperties['WorkingSetPrivate']
      if ($null -ne $counter -and $null -ne $counter.Value) {
        $privateByPid[[int] $row.IDProcess] = [double] $counter.Value
      }
    }
  } catch {
    # A missing/disabled performance provider must not turn into a zero-MiB sample.
    $privateByPid.Clear()
  }
  $found = @($Instances | Where-Object { $privateByPid.ContainsKey([int] $_.Id) })
  $mib = if ($found.Count -eq $Instances.Count -and $found.Count -gt 0) {
    $total = [double] 0
    foreach ($p in $found) { $total += $privateByPid[[int] $p.Id] }
    [math]::Round($total / 1MB, 2)
  } else { $null }
  [pscustomobject]@{ MiB = $mib; PIDCount = $found.Count }
}
1..$Samples | ForEach-Object {
  $sample = $_
  foreach ($name in $Names) {
    $instances = @(Get-Process -Name $name -ErrorAction SilentlyContinue)
    if ($instances.Count -eq 0) {
      $measurements.Add([pscustomobject]@{
        ProcessName = $name; Sample = $sample; ElapsedSeconds = [math]::Round($started.Elapsed.TotalSeconds, 3)
        Running = $false; PIDCount = 0; PrivateWorkingSetMiB = $null; PrivateWorkingSetPIDCount = 0
        WorkingSetMiB = $null; PrivateBytesMiB = $null; CpuTotalSeconds = $null
      })
      continue
    }
    $working = ($instances | Measure-Object -Property WorkingSet64 -Sum).Sum
    $private = ($instances | Measure-Object -Property PrivateMemorySize64 -Sum).Sum
    $cpu = ($instances | Measure-Object -Property CPU -Sum).Sum
    $resident = Get-PrivateWorkingSet -Instances $instances
    $measurements.Add([pscustomobject]@{
      ProcessName = $name; Sample = $sample; ElapsedSeconds = [math]::Round($started.Elapsed.TotalSeconds, 3)
      Running = $true; PIDCount = $instances.Count
      PrivateWorkingSetMiB = $resident.MiB; PrivateWorkingSetPIDCount = $resident.PIDCount
      WorkingSetMiB = [math]::Round($working / 1MB, 2); PrivateBytesMiB = [math]::Round($private / 1MB, 2)
      CpuTotalSeconds = [math]::Round($cpu, 3)
    })
  }
  if ($sample -lt $Samples) { Start-Sleep -Seconds $IntervalSeconds }
}
$measurements
