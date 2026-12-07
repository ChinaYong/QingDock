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
1..$Samples | ForEach-Object {
  $sample = $_
  foreach ($name in $Names) {
    $instances = @(Get-Process -Name $name -ErrorAction SilentlyContinue)
    if ($instances.Count -eq 0) {
      $measurements.Add([pscustomobject]@{
        ProcessName = $name; Sample = $sample; ElapsedSeconds = [math]::Round($started.Elapsed.TotalSeconds, 3)
        Running = $false; PIDCount = 0; WorkingSetMiB = $null; PrivateBytesMiB = $null; CpuTotalSeconds = $null
      })
      continue
    }
    $working = ($instances | Measure-Object -Property WorkingSet64 -Sum).Sum
    $private = ($instances | Measure-Object -Property PrivateMemorySize64 -Sum).Sum
    $cpu = ($instances | Measure-Object -Property CPU -Sum).Sum
    $measurements.Add([pscustomobject]@{
      ProcessName = $name; Sample = $sample; ElapsedSeconds = [math]::Round($started.Elapsed.TotalSeconds, 3)
      Running = $true; PIDCount = $instances.Count
      WorkingSetMiB = [math]::Round($working / 1MB, 2); PrivateBytesMiB = [math]::Round($private / 1MB, 2)
      CpuTotalSeconds = [math]::Round($cpu, 3)
    })
  }
  if ($sample -lt $Samples) { Start-Sleep -Seconds $IntervalSeconds }
}
$measurements
