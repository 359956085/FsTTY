# Windows interactive acceptance. Launch only a copied binary with fresh profiles.
param([string]$Executable = "$PSScriptRoot\..\native\target\debug\fstty-native.exe")
$ErrorActionPreference = 'Stop'
$root = Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) ("Temp\fstty-instance-" + [guid]::NewGuid())
$binary = Join-Path $root 'fstty-native.exe'
$children = [System.Collections.Generic.List[System.Diagnostics.Process]]::new()
$previous = $env:APPDATA
$encoding = [System.Text.UTF8Encoding]::new($false)
New-Item -ItemType Directory -Path "$root\profile" -Force | Out-Null
Copy-Item -LiteralPath $Executable -Destination $binary
if ((Get-FileHash -LiteralPath $Executable).Hash -ne (Get-FileHash -LiteralPath $binary).Hash) {
    throw 'Native acceptance binary mismatch'
}
Write-Output "Instance acceptance directory: $root"

if (-not ('FsTTYInstanceProbe' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using System.Text;
public static class FsTTYInstanceProbe {
    delegate bool EnumProc(IntPtr window, IntPtr param);
    [DllImport("user32.dll")] static extern bool EnumWindows(EnumProc callback, IntPtr param);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr window, out uint pid);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern int GetClassName(IntPtr window, StringBuilder value, int size);
    [DllImport("user32.dll")] public static extern bool IsIconic(IntPtr window);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr window);
    [DllImport("user32.dll")] static extern bool PostMessageW(IntPtr window, uint msg, IntPtr w, IntPtr l);
    [DllImport("user32.dll")] static extern bool ShowWindowAsync(IntPtr window, int cmd);
    public static void Minimize(IntPtr window, uint pid) {
        uint owner;
        GetWindowThreadProcessId(window, out owner);
        if (owner != pid || !ShowWindowAsync(window, 6)) throw new Exception("Cannot minimize test window");
    }
    // Process.MainWindowHandle can return Winit's always-present thread event
    // target, even without a Slint desktop window. Inspect the actual windows.
    public static IntPtr Find(uint pid, bool tray) {
        IntPtr found = IntPtr.Zero;
        EnumWindows(delegate(IntPtr w, IntPtr p) {
            uint owner;
            GetWindowThreadProcessId(w, out owner);
            if (owner != pid) return true;
            var name = new StringBuilder(256);
            GetClassName(w, name, name.Capacity);
            string cls = name.ToString();
            if (tray ? cls.StartsWith("FsTTY.Native.Tray.", StringComparison.Ordinal)
                     : IsWindowVisible(w) && cls != "Winit Thread Event Target") {
                found = w;
                return false;
            }
            return true;
        }, IntPtr.Zero);
        return found;
    }
    public static void Close(uint pid) {
        var w = Find(pid, false);
        if (w == IntPtr.Zero || !PostMessageW(w, 0x10, IntPtr.Zero, IntPtr.Zero))
            throw new Exception("Cannot close test window");
    }
}
'@
}

function Start-InstanceProbe([string]$Data) {
    $log = Join-Path $root ("child-" + $children.Count)
    $process = Start-Process -FilePath $binary -ArgumentList @('--data-dir', ('"' + $Data + '"')) -WorkingDirectory $root -WindowStyle Hidden -PassThru -RedirectStandardError "$log.err" -RedirectStandardOutput "$log.out"
    $children.Add($process)
    return $process
}

function Wait-InstanceState($Process, [scriptblock]$Check, [string]$State) {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    do {
        $Process.Refresh()
        if ($Process.HasExited) { throw "Unexpected exit before $State ($($Process.ExitCode))" }
        if (& $Check) { return }
        Start-Sleep -Milliseconds 50
    } while ($timer.Elapsed.TotalSeconds -lt 20)
    throw "Timeout waiting for $State"
}

function Confirm-InstanceExit($Process) {
    if (-not $Process.WaitForExit(20000) -or $Process.ExitCode -ne 0) {
        throw "Expected clean exit from $($Process.Id)"
    }
}

try {
    $env:APPDATA = "$root\profile"
    $normal = Join-Path $root 'normal profile'
    $light = Join-Path $root 'light profile'
    $settings = Join-Path $light 'lightweight-mode.v1.json'
    New-Item -ItemType Directory -Path $light | Out-Null
    [IO.File]::WriteAllText($settings, '{"version":1,"active":true,"suppressConfirmation":true}', $encoding)
    $first = Start-InstanceProbe $normal
    Wait-InstanceState $first { [FsTTYInstanceProbe]::Find($first.Id, $false) -ne [IntPtr]::Zero } 'normal window'
    $hwnd = [FsTTYInstanceProbe]::Find($first.Id, $false)
    [FsTTYInstanceProbe]::Minimize($hwnd, $first.Id)
    Wait-InstanceState $first { [FsTTYInstanceProbe]::IsIconic($hwnd) } 'minimized window'

    $background = Start-InstanceProbe $light
    Wait-InstanceState $background { [FsTTYInstanceProbe]::Find($background.Id, $true) -ne [IntPtr]::Zero } 'cold lightweight tray'
    Start-Sleep -Milliseconds 500
    $background.Refresh()
    if ([FsTTYInstanceProbe]::Find($background.Id, $false) -ne [IntPtr]::Zero) {
        throw 'Lightweight startup created a visible window'
    }
    Confirm-InstanceExit (Start-InstanceProbe $light)
    Wait-InstanceState $background { [FsTTYInstanceProbe]::Find($background.Id, $false) -ne [IntPtr]::Zero } 'restored lightweight window'
    $saved = [IO.File]::ReadAllText($settings) | ConvertFrom-Json
    if ($saved.active -ne $false -or $saved.suppressConfirmation -ne $true) { throw 'Invalid restored preferences' }
    if (-not [FsTTYInstanceProbe]::IsIconic($hwnd)) { throw 'Activation crossed data directories' }
    Confirm-InstanceExit (Start-InstanceProbe $normal)
    Wait-InstanceState $first { [FsTTYInstanceProbe]::Find($first.Id, $false) -eq $hwnd -and ![FsTTYInstanceProbe]::IsIconic($hwnd) } 'original unminimized window'
    foreach ($process in @($background, $first)) {
        [FsTTYInstanceProbe]::Close($process.Id)
        Confirm-InstanceExit $process
    }
    $restart = Start-InstanceProbe $light
    Wait-InstanceState $restart { [FsTTYInstanceProbe]::Find($restart.Id, $false) -ne [IntPtr]::Zero } 'restart after full shutdown'
    [FsTTYInstanceProbe]::Close($restart.Id)
    Confirm-InstanceExit $restart
    Write-Output 'PASS: cold normal/lightweight startup, independent profiles, restore, original HWND, clean restart'
} finally {
    $env:APPDATA = $previous
    foreach ($child in $children) {
        if (!$child.HasExited) {
            $child.Kill()
            $child.WaitForExit()
        }
        $child.Dispose()
    }
}
