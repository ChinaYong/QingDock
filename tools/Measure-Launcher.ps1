# Read-only, run from Windows PowerShell 5.1+ or PowerShell 7.
# Start the selected launcher yourself and let it settle. Use -Names QingDock or -Names uTools for a one-app run.
[CmdletBinding()]
param(
  [ValidateNotNullOrEmpty()][string[]] $Names = @('QingDock', 'uTools'),
  [ValidateRange(2, 60)][int] $Samples = 6,
  [ValidateRange(1, 15)][int] $IntervalSeconds = 2
)
$measurements = [System.Collections.Generic.List[object]]::new()

# Compile once outside the sampling window; this type isn't loaded by QingDock itself.
$canReadPrivateWorkingSet = $false
try {
  if (-not ('QingDockMeasurement.Memory' -as [type])) {
    Add-Type -ErrorAction Stop -TypeDefinition @'
using System;
using System.Runtime.InteropServices;

namespace QingDockMeasurement {
    public static class Memory {
        [StructLayout(LayoutKind.Sequential)]
        private struct CountersEx2 {
            public uint Size;
            public uint PageFaultCount;
            public UIntPtr PeakWorkingSet, WorkingSet;
            public UIntPtr PeakPagedPool, PagedPool, PeakNonPagedPool, NonPagedPool;
            public UIntPtr Commit, PeakCommit, PrivateCommit, PrivateWorkingSet;
            public ulong SharedCommit;
        }

        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern IntPtr OpenProcess(uint access, bool inheritHandle, int processId);
        [DllImport("kernel32.dll")]
        private static extern bool CloseHandle(IntPtr process);
        [DllImport("psapi.dll", SetLastError = true)]
        private static extern bool GetProcessMemoryInfo(IntPtr process, ref CountersEx2 counters, uint size);

        public static ulong? PrivateWorkingSetBytes(int pid) {
            const uint QueryLimitedInformation = 0x1000;
            IntPtr process = OpenProcess(QueryLimitedInformation, false, pid);
            if (process == IntPtr.Zero) return null;
            try {
                var counters = new CountersEx2();
                counters.Size = (uint)Marshal.SizeOf(typeof(CountersEx2));
                if (!GetProcessMemoryInfo(process, ref counters, counters.Size) ||
                    counters.PrivateWorkingSet.ToUInt64() > counters.WorkingSet.ToUInt64()) return null;
                return counters.PrivateWorkingSet.ToUInt64();
            } finally {
                CloseHandle(process);
            }
        }
    }
}
'@
  }
  $canReadPrivateWorkingSet = $true
} catch {
  # Older systems or policy can make the counter unavailable. Never convert that to zero.
}

function Get-PrivateWorkingSet {
  param([System.Diagnostics.Process[]] $Instances)
  $total = [double] 0
  $found = 0
  if ($canReadPrivateWorkingSet) {
    foreach ($p in $Instances) {
      $bytes = [QingDockMeasurement.Memory]::PrivateWorkingSetBytes($p.Id)
      if ($null -ne $bytes) { $found++; $total += $bytes }
    }
  }
  $mib = if ($found -eq $Instances.Count -and $found -gt 0) {
    [math]::Round($total / 1MB, 2)
  } else { $null }
  [pscustomobject]@{ MiB = $mib; PIDCount = $found }
}
$started = [System.Diagnostics.Stopwatch]::StartNew()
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
