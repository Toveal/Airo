param(
    [string]$Executable = "$PSScriptRoot/../src-tauri/target/debug/airo.exe"
)
$ErrorActionPreference = 'Stop'
$Executable = (Resolve-Path -LiteralPath $Executable).Path
if (Get-Process -Name airo -ErrorAction SilentlyContinue) {
    throw 'Exit all running Airo instances before running the native smoke check.'
}

Add-Type @'
using System;
using System.Runtime.InteropServices;
public static class AiroSmokeNative {
    [DllImport("user32.dll")] public static extern uint GetSysColor(int index);
    [DllImport("user32.dll")] public static extern bool SetSysColors(int count, int[] indexes, uint[] colors);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern IntPtr FindWindow(string name, string title);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr window, out uint pid);
    [DllImport("user32.dll", SetLastError=true)] public static extern IntPtr SendMessageTimeout(IntPtr window, uint message, UIntPtr wp, IntPtr lp, uint flags, uint timeout, out UIntPtr result);
}
'@

$originalColors = [uint[]]@([AiroSmokeNative]::GetSysColor(13), [AiroSmokeNative]::GetSysColor(26))
$first = $null
$second = $null
try {
    $first = Start-Process -FilePath $Executable -WindowStyle Hidden -PassThru
    $sessionWindow = [IntPtr]::Zero
    for ($attempt = 0; $attempt -lt 100; $attempt++) {
        $sessionWindow = [AiroSmokeNative]::FindWindow('AiroSessionMonitor', 'Airo Session Monitor')
        if ($sessionWindow -ne [IntPtr]::Zero) { break }
        Start-Sleep -Milliseconds 100
        if ($first.HasExited) { throw 'The first instance exited before creating its session window.' }
    }
    if ($sessionWindow -eq [IntPtr]::Zero) { throw 'Airo did not start within 10 seconds.' }
    [uint32]$owner = 0
    [void][AiroSmokeNative]::GetWindowThreadProcessId($sessionWindow, [ref]$owner)
    if ($owner -ne $first.Id) { throw 'The session window does not belong to the test instance.' }

    $second = Start-Process -FilePath $Executable -WindowStyle Hidden -PassThru
    if (-not $second.WaitForExit(10000)) { throw 'Second instance did not exit.' }
    if ($first.HasExited) { throw 'Second launch terminated the original instance.' }
    Write-Output 'PASS: second launch exits while the first instance stays alive.'

    [UIntPtr]$messageResult = [UIntPtr]::Zero
    [void][AiroSmokeNative]::SendMessageTimeout($sessionWindow, 0x8051, [UIntPtr]::Zero, [IntPtr]::Zero, 2, 2000, [ref]$messageResult)
    if (-not $first.WaitForExit(10000)) { throw 'Graceful installer exit request did not close Airo.' }
    if ([AiroSmokeNative]::GetSysColor(13) -ne $originalColors[0] -or [AiroSmokeNative]::GetSysColor(26) -ne $originalColors[1]) {
        throw 'Original system colors were not restored.'
    }
    Write-Output 'PASS: installer exit request closes Airo and preserves original system colors.'
} finally {
    foreach ($instance in @($second, $first)) {
        if ($null -ne $instance -and -not $instance.HasExited) {
            Stop-Process -Id $instance.Id -Force
        }
    }
    if ([AiroSmokeNative]::GetSysColor(13) -ne $originalColors[0] -or [AiroSmokeNative]::GetSysColor(26) -ne $originalColors[1]) {
        [void][AiroSmokeNative]::SetSysColors(2, [int[]]@(13,26), $originalColors)
    }
}
