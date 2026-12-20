<#
.SYNOPSIS
Fail-Closed guard ensuring no other cargo/rustc process is running on this host.

.DESCRIPTION
Before launching any cargo build/check/test command, run this script to avoid
concurrent cargo invocations competing for RAM, CPU, or target locks.
Exits 0 when idle; prints active matching processes and exits 1 when busy.
#>
[CmdletBinding()]
param(
    [string[]]$ProcessNames = @('cargo', 'rustc'),
    [int]$WaitSeconds = 0,
    [switch]$ShowResources
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

if ($ShowResources) {
    $os = Get-CimInstance Win32_OperatingSystem
    $cpu = Get-CimInstance Win32_ComputerSystem
    $freeRam = [math]::Round($os.FreePhysicalMemory / 1MB, 2)
    $totalRam = [math]::Round($os.TotalVisibleMemorySize / 1MB, 2)
    Write-Output "[cargo-guard] CPU=$($cpu.NumberOfLogicalProcessors) FreeRAM=${freeRam}GB/${totalRam}GB"
    Get-PSDrive -PSProvider FileSystem | Where-Object { $_.Free -ne $null } | ForEach-Object {
        $freeGb = [math]::Round($_.Free / 1GB, 1)
        Write-Output "[cargo-guard] Drive $($_.Name): Free=${freeGb}GB"
    }
}

$deadline = (Get-Date).AddSeconds([math]::Max(0, $WaitSeconds))
while ($true) {
    $busy = @(Get-Process -Name $ProcessNames -ErrorAction SilentlyContinue)
    if ($busy.Count -eq 0) {
        Write-Output "[cargo-guard] idle (checked: $($ProcessNames -join ', '))"
        exit 0
    }

    if ($WaitSeconds -le 0 -or (Get-Date) -ge $deadline) {
        [Console]::Error.WriteLine("[cargo-guard] BUSY: detected $($busy.Count) active process(es); refusing concurrent cargo run.")
        foreach ($proc in $busy) {
            $detail = ""
            try {
                $cim = Get-CimInstance Win32_Process -Filter "ProcessId = $($proc.Id)" -ErrorAction Stop
                if ($cim -and $cim.CommandLine) { $detail = " cmd=$($cim.CommandLine)" }
            } catch {
                $detail = ""
            }
            [Console]::Error.WriteLine("  PID=$($proc.Id) Name=$($proc.ProcessName)$detail")
        }
        exit 1
    }

    Start-Sleep -Seconds 2
}
