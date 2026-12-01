# list-bench.ps1 - cold-start folder list timing for Maguro and Arke.
#
# PowerShell 5.1. No SendKeys, SendInput, or other global input. Keys and
# clicks are PostMessage/SendMessage to windows of the process this script
# started. The GUI is taken only while C:\WORK\CARGO_TARGET\GUI.lock is held.
#
# Usage (from the repo root, or with absolute paths):
#   powershell -NoProfile -ExecutionPolicy Bypass -File tools\list-bench.ps1 `
#     -MaguroExe C:\path\to\maguro.exe `
#     -ArkeExe  C:\path\to\arke-0.10.3.exe `
#     -Root     C:\WORK\CARGO_TARGET\list-bench `
#     -Out      C:\Users\Jun\maguro-refs\list-bench\results `
#     -Shots    C:\Users\Jun\agent-tools\list-bench `
#     -Counts   0,10000,100000 `
#     -Runs     3
#
# -Root holds generated folders (data\f<count>), the portable Maguro copy
# (run\maguro), and the throwaway Arke profile (arke-profile). Count 0 is an
# empty folder (startup cost). Each app+folder gets one untimed warm-up, then
# -Runs timed cold starts. Medians ignore the warm-up.
#
# Maguro is copied next to portable.txt and a fresh maguro.json (one details
# pane, tree and favourites off, update check off). It does not use
# %APPDATA%\Maguro. This script still backs that file up and checks its
# SHA-256. Arke is started with APPDATA and LOCALAPPDATA pointed at
# <Root>\arke-profile so its data stays out of the owner profile.
#
# Metrics (full wording is repeated in the summary markdown):
#   t_window  process start -> main window visible
#   t_ready   process start -> last visual change, settled after 1500 ms quiet
#   t_first   process start -> first frame whose file-list area shows rows
#   ws/private  process-tree working set and private bytes at t_ready + 2 s
#   peak_ws   peak working set of the main process, read at that same moment
#
# A warm navigation (empty folder already open, then jump to f100000) is
# attempted with posted messages only. Arke is skipped when it has no address
# Edit this script can post to.

[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$MaguroExe,
    [string]$ArkeExe = '',
    [string]$Root = '',
    # [object] so Windows PowerShell -File keeps a leading 0. An int[]
    # parameter drops 0, and a comma list often arrives as one string.
    [object]$Counts = @(0, 10000, 100000),
    [int]$Runs = 3,
    [int]$CpuWaitSec = 180,
    [string]$Out = '',
    [string]$Shots = '',
    # When set, maguro.json turns on the drawn file list (`native_list`).
    [switch]$NativeList
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 2

function Set-ArkeProfileFlags([string]$SettingsPath) {
    if (-not (Test-Path -LiteralPath $SettingsPath)) { return 'settings.json not written yet' }
    $text = [System.IO.File]::ReadAllText($SettingsPath)
    $next = $text
    $next = $next.Replace('"onboarding_done": false', '"onboarding_done": true')
    $next = $next.Replace('"onboarding_offered": false', '"onboarding_offered": true')
    $next = $next.Replace('"update_auto": true', '"update_auto": false')
    $next = $next.Replace('"whats_new_auto": true', '"whats_new_auto": false')
    $next = $next.Replace('"start_menu_offered": false', '"start_menu_offered": true')
    if ($next -eq $text) { return 'onboarding already finished in the throwaway profile' }
    $utf8 = New-Object System.Text.UTF8Encoding $false
    [System.IO.File]::WriteAllText($SettingsPath, $next, $utf8)
    return 'throwaway profile: onboarding marked done, update check off'
}

function Convert-Counts($Value) {
    # Windows PowerShell -File binds [int[]] by dropping a leading 0, and a
    # comma list often arrives as one string. Accept an array or "0,10000,100000".
    $raw = New-Object System.Collections.Generic.List[string]
    if ($null -eq $Value) { throw '-Counts is empty' }
    if ($Value -is [System.Array]) {
        foreach ($item in @($Value)) { [void]$raw.Add([string]$item) }
    } else {
        [void]$raw.Add([string]$Value)
    }
    $out = New-Object System.Collections.Generic.List[int]
    foreach ($item in $raw) {
        $parts = $item.Split(@(' ', ',', ';'), [System.StringSplitOptions]::RemoveEmptyEntries)
        foreach ($part in $parts) {
            [void]$out.Add([int]$part.Trim())
        }
    }
    if ($out.Count -eq 0) { throw '-Counts is empty' }
    return ,$out.ToArray()
}

$Counts = Convert-Counts $Counts

$script:ExpectedHash = '3899B420756BCFB7181EC82CDCCB1D345CD54F45E77AE35753BBFF80B2A37735'
$script:LockPath = 'C:\WORK\CARGO_TARGET\GUI.lock'
$script:Lock = $null
$script:Backup = $null
$script:LogPath = $null
$script:Launched = New-Object System.Collections.Generic.List[System.Diagnostics.Process]
$script:WinW = 1200
$script:WinH = 800
$script:SettleMs = 1500
$script:SampleMs = 20
$script:ReadyCapMs = 90000
$script:WindowWaitMs = 30000
$script:TextStdMin = 7.0
$script:TextEdgeMin = 0.012
$script:TextEdgeMax = 0.45
$script:ListMadMin = 4.0

function Log([string]$Message) {
    $line = '{0:HH:mm:ss} {1}' -f (Get-Date), $Message
    Write-Host $line
    if ($script:LogPath) {
        Add-Content -Path $script:LogPath -Value $line -Encoding UTF8
    }
}

function Quote-Arg([string]$Text) {
    if ($Text -match '[\s"]') {
        return '"' + ($Text.Replace('"', '\"')) + '"'
    }
    return $Text
}

function Csv-Cell($Value) {
    if ($null -eq $Value) { return '' }
    $s = [string]$Value
    if ($s -match '[",\r\n]') { return '"' + ($s.Replace('"', '""')) + '"' }
    return $s
}

function Get-DescendantIds([int]$RootId) {
    $rows = @(Get-CimInstance Win32_Process -Property ProcessId, ParentProcessId)
    $kids = @{}
    foreach ($row in $rows) {
        $parent = [int]$row.ParentProcessId
        if (-not $kids.ContainsKey($parent)) {
            $kids[$parent] = New-Object System.Collections.Generic.List[int]
        }
        $kids[$parent].Add([int]$row.ProcessId) | Out-Null
    }
    $out = New-Object System.Collections.Generic.List[int]
    $stack = New-Object System.Collections.Generic.Stack[int]
    $stack.Push($RootId)
    while ($stack.Count -gt 0) {
        $id = $stack.Pop()
        if ($kids.ContainsKey($id)) {
            foreach ($child in $kids[$id]) {
                $out.Add($child)
                $stack.Push($child)
            }
        }
    }
    return @($out)
}

function Get-TreeMemory([int]$RootId) {
    $ids = @($RootId) + @(Get-DescendantIds $RootId)
    $ws = [int64]0
    $priv = [int64]0
    $peak = [int64]0
    $n = 0
    foreach ($id in $ids) {
        try {
            $proc = Get-Process -Id $id -ErrorAction Stop
        } catch {
            continue
        }
        $ws += [int64]$proc.WorkingSet64
        $priv += [int64]$proc.PrivateMemorySize64
        if ($id -eq $RootId) { $peak = [int64]$proc.PeakWorkingSet64 }
        $n++
    }
    return ,@{ Ws = $ws; Priv = $priv; Peak = $peak; Count = $n }
}

function Close-Launched([System.Diagnostics.Process]$Proc) {
    if ($null -eq $Proc) { return }
    try {
        if ($Proc.HasExited) { return }
    } catch {
        return
    }
    $root = $Proc.Id
    $desc = @(Get-DescendantIds $root)
    try { [Lb]::ClosePid([uint32]$root) } catch { }
    foreach ($id in $desc) {
        try { [Lb]::ClosePid([uint32]$id) } catch { }
    }
    $exited = $false
    try { $exited = $Proc.WaitForExit(8000) } catch { $exited = $true }
    if (-not $exited) {
        foreach ($id in @($desc)) {
            Stop-Process -Id $id -Force -ErrorAction SilentlyContinue
        }
        Stop-Process -Id $root -Force -ErrorAction SilentlyContinue
        try { [void]$Proc.WaitForExit(4000) } catch { }
    } else {
        Start-Sleep -Milliseconds 250
        foreach ($id in @(Get-DescendantIds $root)) {
            Stop-Process -Id $id -Force -ErrorAction SilentlyContinue
        }
    }
}

function Close-AllLaunched {
    foreach ($proc in @($script:Launched)) {
        Close-Launched $proc
    }
    $script:Launched.Clear()
}

function Get-CpuSample {
    try {
        $row = Get-CimInstance Win32_PerfFormattedData_PerfOS_Processor -Filter "Name='_Total'"
        return [double]$row.PercentProcessorTime
    } catch {
        $vals = @(Get-CimInstance Win32_Processor | Select-Object -ExpandProperty LoadPercentage)
        if ($vals.Count -eq 0) { return 0 }
        $sum = 0.0
        foreach ($v in $vals) { $sum += [double]$v }
        return $sum / $vals.Count
    }
}

function Wait-CpuQuiet([int]$LimitPct, [int]$Seconds, [int]$TimeoutSec) {
    $deadline = (Get-Date).AddSeconds($TimeoutSec)
    $last = @()
    while ((Get-Date) -lt $deadline) {
        $samples = @()
        for ($i = 0; $i -lt $Seconds; $i++) {
            $samples += [math]::Round((Get-CpuSample), 1)
            if ($i -lt ($Seconds - 1)) { Start-Sleep -Seconds 1 }
        }
        $last = $samples
        $max = ($samples | Measure-Object -Maximum).Maximum
        $avg = [math]::Round((($samples | Measure-Object -Average).Average), 1)
        if ($max -lt $LimitPct) {
            return ,@{ Ok = $true; Max = $max; Avg = $avg; Samples = ($samples -join ',') }
        }
        Log ("cpu {0} (max {1}) - waiting for < {2}%" -f ($samples -join ','), $max, $LimitPct)
    }
    $max = 0
    $avg = 0
    if ($last.Count -gt 0) {
        $max = ($last | Measure-Object -Maximum).Maximum
        $avg = [math]::Round((($last | Measure-Object -Average).Average), 1)
    }
    Log ("cpu still busy after {0}s: {1}" -f $TimeoutSec, ($last -join ','))
    return ,@{ Ok = $false; Max = $max; Avg = $avg; Samples = ($last -join ',') }
}

function Test-FolderShown([string]$Title, [string]$Edit, [string]$Leaf, [string]$FullPath) {
    $full = $FullPath.TrimEnd('\')
    if ($Edit) {
        $e = $Edit.Trim()
        $e = $e.TrimEnd('\')
        if ($e -eq $full) { return $true }
        if ($e.EndsWith('\' + $Leaf)) { return $true }
    }
    if (-not $Title) { return $false }
    $t = $Title.Trim()
    if ($t -eq $Leaf) { return $true }
    if ($t.StartsWith($Leaf + ' - ')) { return $true }
    if ($t.TrimEnd('\') -eq $full) { return $true }
    if ($t.EndsWith('\' + $Leaf)) { return $true }
    # "Leaf - App" already covered. A title that is only the leaf plus a suffix
    # such as "f10000 - Arke" is covered by StartsWith. Avoid matching f10000
    # inside f100000: the leaf must be the whole path segment.
    return $false
}

function Write-MaguroJson([string]$Path, [string]$Folder, [int]$X, [int]$Y, [int]$W, [int]$H, [bool]$NativeList) {
    $fp = $Folder.Replace('\', '\\')
    $right = $X + $W
    $bottom = $Y + $H
    $json = @"
{
  "version": 1,
  "native_list": $(if ($NativeList) { 'true' } else { 'false' }),
  "window": { "left": $X, "top": $Y, "right": $right, "bottom": $bottom, "maximized": false },
  "side": 0,
  "layout": { "columns": [1], "active": 0 },
  "layout_new": 3,
  "panes": [ { "index": 0, "path": "$fp", "view": [4, 16] } ],
  "tabs": [ {
    "name": "1",
    "locked": false,
    "active": true,
    "layout": { "columns": [1], "active": 0 },
    "panes": [ { "index": 0, "path": "$fp", "view": [4, 16] } ]
  } ],
  "windows": [ {
    "window": { "left": $X, "top": $Y, "right": $right, "bottom": $bottom, "maximized": false },
    "side": 0,
    "tabs": [ {
      "name": "1",
      "locked": false,
      "active": true,
      "layout": { "columns": [1], "active": 0 },
      "panes": [ { "index": 0, "path": "$fp", "view": [4, 16] } ]
    } ]
  } ],
  "view_new": 4,
  "tree": false,
  "fav_panel": false,
  "tree_panel": false,
  "update_check": false,
  "preview_pane": false,
  "hotkey": false,
  "dialog_jump": false,
  "clip_hotkey": false,
  "single": false,
  "one_window": false,
  "lang": "en",
  "theme": "light",
  "ev_asked": true,
  "remote_asked": true,
  "ctx_win11_pack_migrated": true,
  "remember_folder_view": false,
  "boot": 0,
  "bar": true,
  "ext": true,
  "favorites": [],
  "favorites_tree": [],
  "recent": []
}
"@
    # UTF-8 without a BOM. A BOM makes Maguro reject the file as invalid JSON
    # only if the parser is strict; Maguro strips a BOM, but keep the file clean.
    $utf8 = New-Object System.Text.UTF8Encoding $false
    [System.IO.File]::WriteAllText($Path, $json.Trim() + "`n", $utf8)
}

function Start-BenchProcess([string]$Exe, [string]$Arguments, [string]$WorkDir, [hashtable]$EnvMap) {
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $Exe
    $psi.Arguments = $Arguments
    $psi.WorkingDirectory = $WorkDir
    $psi.UseShellExecute = $false
    if ($null -ne $EnvMap) {
        foreach ($key in @($EnvMap.Keys)) {
            $psi.EnvironmentVariables[$key] = [string]$EnvMap[$key]
        }
    }
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $proc = [System.Diagnostics.Process]::Start($psi)
    if ($null -eq $proc) { throw "failed to start $Exe" }
    $script:Launched.Add($proc)
    return ,@{ Proc = $proc; Sw = $sw }
}

function Find-MainWindow($Proc, [string]$PreferClass, $Sw, [int]$TimeoutMs) {
    $nextKids = -1
    $ids = @([uint32]$Proc.Id)
    while ($Sw.ElapsedMilliseconds -lt $TimeoutMs) {
        try {
            if ($Proc.HasExited) { return $null }
        } catch {
            return $null
        }
        if ($Sw.ElapsedMilliseconds -ge $nextKids) {
            $ids = @([uint32]$Proc.Id)
            foreach ($child in @(Get-DescendantIds $Proc.Id)) { $ids += [uint32]$child }
            $nextKids = $Sw.ElapsedMilliseconds + 250
        }
        foreach ($id in $ids) {
            $hwnd = [Lb]::MainWindow($id, $PreferClass)
            if ($hwnd -eq [IntPtr]::Zero) { continue }
            $rect = [Lb]::Frame($hwnd)
            $ww = $rect.Right - $rect.Left
            $hh = $rect.Bottom - $rect.Top
            if ($ww -ge 320 -and $hh -ge 240) {
                return ,@{ Hwnd = $hwnd; Pid = $id; TWindow = [int]$Sw.ElapsedMilliseconds }
            }
        }
        Start-Sleep -Milliseconds 15
    }
    return $null
}

function Place-BenchWindow([IntPtr]$Hwnd, [int]$X, [int]$Y, [int]$W, [int]$H) {
    [void][Lb]::Place($Hwnd, $X, $Y, $W, $H)
    Start-Sleep -Milliseconds 40
    if ([Lb]::IsZoomed($Hwnd)) {
        Start-Sleep -Milliseconds 120
        [void][Lb]::Place($Hwnd, $X, $Y, $W, $H)
        Start-Sleep -Milliseconds 40
    }
    $rect = [Lb]::Frame($Hwnd)
    return $rect
}

function Watch-UntilSettled([IntPtr]$Hwnd, $Sw, [int]$TWindow, [int]$FileCount, [bool]$RequireListChange) {
    $first = $null
    $prev = $null
    $lastChange = [int]$Sw.ElapsedMilliseconds
    $tFirst = $null
    $rowsAtFirst = $false
    $lastBmp = $null
    $lastInfo = $null
    $samples = 0
    $sawText = $false
    while ($Sw.ElapsedMilliseconds -lt $script:ReadyCapMs) {
        $tick = [System.Diagnostics.Stopwatch]::StartNew()
        if (-not [Lb]::IsWindow($Hwnd)) { break }
        $rect = [Lb]::Frame($Hwnd)
        $bmp = $null
        try {
            $bmp = [Lb]::Capture($rect)
        } catch {
            $bmp = $null
        }
        if ($null -eq $bmp) {
            Start-Sleep -Milliseconds $script:SampleMs
            continue
        }
        $info = [Lb]::Analyze($bmp)
        $now = [int]$Sw.ElapsedMilliseconds
        $samples++
        # $script:WatchFiles is set by the caller. A positional [int] can come
        # through as 0 on Windows PowerShell 5.1, which hid every file row.
        $fileCount = [int]$script:WatchFiles
        $isText = ($fileCount -gt 0) -and [Lb]::IsText($info, $script:TextStdMin, $script:TextEdgeMin, $script:TextEdgeMax)
        if ($isText) { $sawText = $true }
        if ($isText -and $null -eq $tFirst -and -not $RequireListChange) {
            $tFirst = $now
            if ($samples -eq 1) { $rowsAtFirst = $true }
        }
        if ($null -eq $first) {
            $first = $info
            $prev = $info
            $lastChange = $now
        } else {
            if ([Lb]::Changed($prev, $info)) { $lastChange = $now }
            if ($null -eq $tFirst -and $isText -and $RequireListChange -and [Lb]::ListDiffers($first, $info, $script:ListMadMin)) {
                $tFirst = $now
            }
            $prev = $info
        }
        if ($null -ne $lastBmp) { $lastBmp.Dispose() }
        $lastBmp = $bmp
        $lastInfo = $info
        $quiet = $now - $lastChange
        $sinceWindow = $now - $TWindow
        # A blank list can sit still for a moment before the shell paints rows.
        # Do not treat that pause as settled during the first 8 s of a non-empty folder.
        $rowsOk = ($fileCount -eq 0) -or ($null -ne $tFirst) -or ($sinceWindow -ge 8000)
        if ($quiet -ge $script:SettleMs -and $sinceWindow -ge $script:SettleMs -and $samples -ge 3 -and $rowsOk) {
            break
        }
        $left = $script:SampleMs - [int]$tick.ElapsedMilliseconds
        if ($left -gt 0) { Start-Sleep -Milliseconds $left }
    }
    $settled = $false
    if ($null -ne $lastInfo) {
        $settled = (($Sw.ElapsedMilliseconds - $lastChange) -ge $script:SettleMs)
    }
    return ,@{
        TReady = $lastChange
        TFirst = $tFirst
        RowsAtFirst = $rowsAtFirst
        Bmp = $lastBmp
        Settled = $settled
        Std = $(if ($lastInfo) { [math]::Round($lastInfo.Std, 2) } else { '' })
        Edge = $(if ($lastInfo) { [math]::Round($lastInfo.Edge, 4) } else { '' })
        Samples = $samples
        SawText = $sawText
        FirstInfo = $first
        LastInfo = $lastInfo
    }
}

function Read-AddressText([IntPtr]$Hwnd, [string]$AppName) {
    if ($AppName -eq 'maguro') {
        $edit = [Lb]::FindChildId($Hwnd, 104)
        if ($edit -ne [IntPtr]::Zero) { return [Lb]::GetText($edit) }
        return ''
    }
    $kids = [Lb]::Children($Hwnd)
    foreach ($kid in $kids) {
        $cls = [Lb]::ClassOf($kid)
        if ($cls -ne 'Edit' -and $cls -notlike '*Edit*') { continue }
        $text = [Lb]::GetText($kid)
        if ($text -and ($text -match '^[A-Za-z]:\\' -or $text.Contains('\'))) { return $text }
    }
    return ''
}

function Find-ArkeAddress([IntPtr]$Hwnd) {
    $kids = [Lb]::Children($Hwnd)
    foreach ($kid in $kids) {
        $cls = [Lb]::ClassOf($kid)
        if ($cls -ne 'Edit' -and $cls -notlike '*Edit*') { continue }
        $text = [Lb]::GetText($kid)
        if ($text -and ($text -match '^[A-Za-z]:\\' -or $text.Contains('\'))) { return $kid }
    }
    return [IntPtr]::Zero
}

function Post-AddressPath([IntPtr]$Edit, [string]$Path) {
    [void][Lb]::SendText($Edit, [Lb]::WM_SETTEXT, [IntPtr]::Zero, $Path)
    # Repeat count 1, scan code 0x1C (Enter), not a key-repeat.
    $lp = [IntPtr]((1 -bor (0x1C -shl 16)))
    [void][Lb]::PostMessage($Edit, [Lb]::WM_KEYDOWN, [IntPtr]0x0D, $lp)
}

function Save-Bitmap($Bmp, [string]$Path) {
    if ($null -eq $Bmp) { return }
    $dir = Split-Path -Parent $Path
    if ($dir -and -not (Test-Path $dir)) {
        New-Item -ItemType Directory -Force -Path $dir | Out-Null
    }
    $Bmp.Save($Path, [System.Drawing.Imaging.ImageFormat]::Png)
}

function Acquire-GuiLock {
    $deadline = (Get-Date).AddMinutes(40)
    while ($true) {
        try {
            $fs = [System.IO.File]::Open($script:LockPath, 'CreateNew', 'ReadWrite', 'None')
            $bytes = [System.Text.Encoding]::ASCII.GetBytes("$PID`n")
            $fs.Write($bytes, 0, $bytes.Length)
            $fs.Flush()
            $script:Lock = $fs
            Log 'acquired GUI.lock'
            return
        } catch {
            if ((Get-Date) -ge $deadline) {
                throw "GUI.lock still held after 40 minutes ($($script:LockPath))"
            }
            Log 'GUI.lock busy, retry in 20 s'
            Start-Sleep -Seconds 20
        }
    }
}

function Release-GuiLock {
    if ($null -eq $script:Lock) { return }
    try { $script:Lock.Close() } catch { }
    try { $script:Lock.Dispose() } catch { }
    $script:Lock = $null
    if (Test-Path -LiteralPath $script:LockPath) {
        Remove-Item -LiteralPath $script:LockPath -Force -ErrorAction SilentlyContinue
    }
    Log 'released GUI.lock'
}

function Backup-MaguroSettings([string]$BackupPath) {
    $json = Join-Path $env:APPDATA 'Maguro\maguro.json'
    if (-not (Test-Path -LiteralPath $json)) {
        throw "missing $json - refusing to run without the owner's settings file"
    }
    $dir = Split-Path -Parent $BackupPath
    New-Item -ItemType Directory -Force -Path $dir | Out-Null
    Copy-Item -LiteralPath $json -Destination $BackupPath -Force
    $hash = (Get-FileHash -Algorithm SHA256 -LiteralPath $json).Hash
    $copy = (Get-FileHash -Algorithm SHA256 -LiteralPath $BackupPath).Hash
    if ($hash -ne $copy) { throw 'settings backup hash does not match the source' }
    Log ("settings backup {0} (expected match={1})" -f $hash, ($hash -eq $script:ExpectedHash))
    $script:Backup = $BackupPath
    $script:SettingsPath = $json
    return $hash
}

function Restore-MaguroSettings {
    if (-not $script:SettingsPath -or -not (Test-Path -LiteralPath $script:SettingsPath)) { return $false }
    $hash = (Get-FileHash -Algorithm SHA256 -LiteralPath $script:SettingsPath).Hash
    if ($hash -eq $script:ExpectedHash) {
        Log 'APPDATA maguro.json hash unchanged'
        return $true
    }
    Log ("APPDATA maguro.json hash is {0} - restoring backup" -f $hash)
    if (-not $script:Backup -or -not (Test-Path -LiteralPath $script:Backup)) {
        Log 'no backup to restore'
        return $false
    }
    Copy-Item -LiteralPath $script:Backup -Destination $script:SettingsPath -Force
    $again = (Get-FileHash -Algorithm SHA256 -LiteralPath $script:SettingsPath).Hash
    Log ("restored hash {0}" -f $again)
    return ($again -eq $script:ExpectedHash)
}

function Get-MachineBlock([string]$RootPath) {
    $cpu = Get-CimInstance Win32_Processor | Select-Object -First 1
    $os = Get-CimInstance Win32_OperatingSystem
    $cs = Get-CimInstance Win32_ComputerSystem
    $rootFull = [System.IO.Path]::GetFullPath($RootPath)
    $rootDrive = [System.IO.Path]::GetPathRoot($rootFull)
    $letter = $rootDrive.TrimEnd('\')
    $disk = Get-CimInstance Win32_LogicalDisk -Filter ("DeviceID='{0}'" -f $letter)
    $driveType = switch ([int]$disk.DriveType) {
        2 { 'removable' }
        3 { 'local disk' }
        4 { 'network' }
        5 { 'optical' }
        default { "type $($disk.DriveType)" }
    }
    $media = 'unspecified'
    try {
        $parts = Get-CimInstance -Namespace root\microsoft\windows\storage -ClassName MSFT_Partition -Filter ("DriveLetter=$([int][char]$letter.Substring(0,1))") -ErrorAction Stop
        # DriveLetter filter is numeric. Fall back to scanning disks.
    } catch {
        $parts = $null
    }
    try {
        $disks = @(Get-CimInstance -Namespace root\microsoft\windows\storage -ClassName MSFT_PhysicalDisk -ErrorAction Stop)
        $bits = @()
        foreach ($d in $disks) {
            $kind = switch ([int]$d.MediaType) {
                3 { 'HDD' }
                4 { 'SSD' }
                5 { 'SCM' }
                0 { 'unspecified' }
                default { "media$($d.MediaType)" }
            }
            $bits += ("{0} {1} spindle={2}" -f $d.FriendlyName, $kind, $d.SpindleSpeed)
        }
        if ($bits.Count -gt 0) { $media = ($bits -join '; ') }
    } catch {
        $media = 'unavailable'
    }
    $ramGb = [math]::Round(([double]$cs.TotalPhysicalMemory) / 1GB, 1)
    return ,@{
        Cpu = [string]$cpu.Name
        RamGb = $ramGb
        Os = "{0} build {1}" -f $os.Caption, $os.BuildNumber
        Drive = "{0} {1} ({2})" -f $letter, $driveType, $media
    }
}

function Ensure-DataFolders([string]$DataRoot, [int[]]$CountsNeeded) {
    New-Item -ItemType Directory -Force -Path $DataRoot | Out-Null
    foreach ($count in $CountsNeeded) {
        $dir = Join-Path $DataRoot ("f{0}" -f $count)
        if ([Lb]::FolderReady($dir, $count)) {
            Log ("reuse {0}" -f $dir)
            continue
        }
        Log ("creating {0} ({1} files)" -f $dir, $count)
        $note = [Lb]::MakeFiles($dir, $count)
        Log ("created {0}: {1}" -f $dir, $note)
        if (-not [Lb]::FolderReady($dir, $count)) {
            throw "folder $dir does not have the expected entries"
        }
    }
}

function Measure-Cold {
    param(
        [string]$AppName,
        [string]$Exe,
        [string]$Arguments,
        [string]$WorkDir,
        [hashtable]$EnvMap,
        [string]$PreferClass,
        [string]$Folder,
        [int]$FileCount,
        [int]$RunIndex,
        [bool]$Warmup,
        [string]$Scenario,
        $Cpu,
        [int]$X,
        [int]$Y,
        [string]$FrameDir
    )
    $leaf = Split-Path -Leaf $Folder
    $notes = New-Object System.Collections.Generic.List[string]
    if (-not $Cpu.Ok) { $notes.Add('cpu_not_quiet') | Out-Null }
    $started = $null
    $bmp = $null
    $row = [ordered]@{
        app = $AppName
        scenario = $Scenario
        count = $FileCount
        run = $RunIndex
        warmup = $(if ($Warmup) { 1 } else { 0 })
        t_window_ms = ''
        t_ready_ms = ''
        t_first_ms = ''
        ws_tree_bytes = ''
        private_tree_bytes = ''
        peak_ws_bytes = ''
        proc_count = ''
        cpu_avg_pct = $Cpu.Avg
        cpu_max_pct = $Cpu.Max
        cpu_quiet = $(if ($Cpu.Ok) { 1 } else { 0 })
        settled = 0
        path_ok = 0
        rows_at_first_frame = 0
        list_std = ''
        list_edge = ''
        title = ''
        notes = ''
    }
    try {
        $started = Start-BenchProcess $Exe $Arguments $WorkDir $EnvMap
        $found = Find-MainWindow $started.Proc $PreferClass $started.Sw $script:WindowWaitMs
        if ($null -eq $found) { throw 'main window did not appear' }
        $row.t_window_ms = $found.TWindow
        $rect = Place-BenchWindow $found.Hwnd $X $Y $script:WinW $script:WinH
        $gotW = $rect.Right - $rect.Left
        $gotH = $rect.Bottom - $rect.Top
        if ([math]::Abs($gotW - $script:WinW) -gt 48 -or [math]::Abs($gotH - $script:WinH) -gt 48) {
            $notes.Add(("rect {0}x{1}" -f $gotW, $gotH)) | Out-Null
        }
        $script:WatchFiles = [int]$FileCount
        $watch = Watch-UntilSettled -Hwnd $found.Hwnd -Sw $started.Sw -TWindow ([int]$found.TWindow) -FileCount ([int]$FileCount) -RequireListChange $false
        $bmp = $watch.Bmp
        $row.t_ready_ms = $watch.TReady
        if ($null -ne $watch.TFirst) { $row.t_first_ms = $watch.TFirst }
        $row.rows_at_first_frame = $(if ($watch.RowsAtFirst) { 1 } else { 0 })
        $row.settled = $(if ($watch.Settled) { 1 } else { 0 })
        $row.list_std = $watch.Std
        $row.list_edge = $watch.Edge
        if (-not $watch.Settled) { $notes.Add('unsettled') | Out-Null }
        if ($FileCount -gt 0 -and $null -eq $watch.TFirst) { $notes.Add('no_rows_detected') | Out-Null }
        if ($FileCount -eq 0) { $notes.Add('t_first_na_empty') | Out-Null }

        $target = [int]$watch.TReady + 2000
        $remain = $target - [int]$started.Sw.ElapsedMilliseconds
        if ($remain -gt 0) { Start-Sleep -Milliseconds $remain }
        if ($null -ne $watch.LastInfo -and [Lb]::IsWindow($found.Hwnd)) {
            try {
                $laterBmp = [Lb]::Capture([Lb]::Frame($found.Hwnd))
                if ($null -ne $laterBmp) {
                    $later = [Lb]::Analyze($laterBmp)
                    if ([Lb]::Changed($watch.LastInfo, $later)) { $notes.Add('changed_after_ready') | Out-Null }
                    $laterBmp.Dispose()
                }
            } catch { }
        }
        $mem = Get-TreeMemory $started.Proc.Id
        $row.ws_tree_bytes = $mem.Ws
        $row.private_tree_bytes = $mem.Priv
        $row.peak_ws_bytes = $mem.Peak
        $row.proc_count = $mem.Count
        if ($mem.Count -gt 1) {
            $childNames = @()
            foreach ($cid in @(Get-DescendantIds $started.Proc.Id)) {
                try { $childNames += (Get-Process -Id $cid -ErrorAction Stop).ProcessName } catch { }
            }
            if ($childNames.Count -gt 0) { $notes.Add(('children=' + ($childNames -join '+'))) | Out-Null }
        }
        $title = [Lb]::Title($found.Hwnd)
        $edit = Read-AddressText $found.Hwnd $AppName
        $row.title = $title
        $shown = Test-FolderShown $title $edit $leaf $Folder
        $row.path_ok = $(if ($shown) { 1 } else { 0 })
        if (-not $shown) {
            $notes.Add('path_not_shown') | Out-Null
            if ($edit) { $notes.Add(("edit={0}" -f $edit)) | Out-Null }
        }
        $frameName = '{0}-{1}-f{2}-r{3}.png' -f $AppName, $Scenario, $FileCount, $RunIndex
        if ($Warmup) { $frameName = '{0}-{1}-f{2}-warmup.png' -f $AppName, $Scenario, $FileCount }
        if ($AppName -eq 'arke') { [Lb]::BlurProfileNames($bmp) }
        Save-Bitmap $bmp (Join-Path $FrameDir $frameName)
        $row['_bmp'] = $bmp
        $bmp = $null
        $row['_frame'] = Join-Path $FrameDir $frameName
    } catch {
        $notes.Add(('error=' + $_.Exception.Message)) | Out-Null
        Log ("{0} f{1} run {2} failed: {3}" -f $AppName, $FileCount, $RunIndex, $_.Exception.Message)
    } finally {
        if ($null -ne $bmp) { $bmp.Dispose() }
        if ($null -ne $started) { Close-Launched $started.Proc }
    }
    $row.notes = ($notes -join '; ')
    return ,$row
}

function Get-Median($Values) {
    $nums = @($Values | Where-Object { $_ -ne '' -and $null -ne $_ } | ForEach-Object { [double]$_ } | Sort-Object)
    if ($nums.Count -eq 0) { return $null }
    $mid = [int][math]::Floor($nums.Count / 2)
    if ($nums.Count % 2 -eq 1) { return $nums[$mid] }
    return ($nums[$mid - 1] + $nums[$mid]) / 2.0
}

function Format-Span($Values, [string]$Unit) {
    $nums = @($Values | Where-Object { $_ -ne '' -and $null -ne $_ } | ForEach-Object { [double]$_ })
    if ($nums.Count -eq 0) { return '' }
    $med = Get-Median $nums
    $min = ($nums | Measure-Object -Minimum).Minimum
    $max = ($nums | Measure-Object -Maximum).Maximum
    if ($Unit -eq 'ms') {
        return ('{0:N0} ({1:N0}-{2:N0})' -f $med, $min, $max)
    }
    return ('{0:N1} ({1:N1}-{2:N1})' -f ($med / 1MB), ($min / 1MB), ($max / 1MB))
}

# --- types (DPI before any windowing or bitmap call) ---

Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class LbDpi {
  [DllImport("user32.dll")] public static extern bool SetProcessDpiAwarenessContext(IntPtr v);
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
  public static string On() {
    try {
      if (SetProcessDpiAwarenessContext(new IntPtr(-4))) return "per-monitor-v2";
    } catch {}
    try {
      if (SetProcessDPIAware()) return "system";
    } catch {}
    return "unchanged";
  }
}
'@

$script:DpiMode = [LbDpi]::On()

Add-Type -ReferencedAssemblies System.Drawing -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Drawing;
using System.Drawing.Imaging;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;

public static class Lb {
  public const uint WM_CLOSE = 0x0010;
  public const uint WM_KEYDOWN = 0x0100;
  public const uint WM_SETTEXT = 0x000C;
  public const uint WM_GETTEXT = 0x000D;
  public const uint WM_SYSCOMMAND = 0x0112;
  public const int SC_RESTORE = 0xF120;
  public const uint SWP_NOACTIVATE = 0x0010;
  public const uint SWP_SHOWWINDOW = 0x0040;
  public static readonly IntPtr HWND_TOPMOST = new IntPtr(-1);
  public const int DWMWA_EXTENDED_FRAME_BOUNDS = 9;

  public delegate bool EnumProc(IntPtr h, IntPtr l);

  [StructLayout(LayoutKind.Sequential)]
  public struct RECT { public int Left, Top, Right, Bottom; }

  [DllImport("user32.dll")] public static extern bool IsWindow(IntPtr h);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll")] public static extern bool IsZoomed(IntPtr h);
  [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc cb, IntPtr l);
  [DllImport("user32.dll")] public static extern bool EnumChildWindows(IntPtr parent, EnumProc cb, IntPtr l);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("dwmapi.dll")] public static extern int DwmGetWindowAttribute(IntPtr h, int attr, out RECT r, int cb);
  [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr h, IntPtr after, int x, int y, int cx, int cy, uint flags);
  [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr h, uint msg, IntPtr w, IntPtr l);
  [DllImport("user32.dll", CharSet = CharSet.Unicode, EntryPoint = "SendMessageW")]
  public static extern IntPtr SendText(IntPtr h, uint msg, IntPtr w, string text);
  [DllImport("user32.dll", CharSet = CharSet.Unicode, EntryPoint = "SendMessageW")]
  public static extern IntPtr SendBuf(IntPtr h, uint msg, IntPtr w, StringBuilder text);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetClassName(IntPtr h, StringBuilder sb, int n);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetWindowText(IntPtr h, StringBuilder sb, int n);
  [DllImport("user32.dll")] public static extern int GetDlgCtrlID(IntPtr h);

  public static string ClassOf(IntPtr h) {
    var sb = new StringBuilder(128);
    GetClassName(h, sb, sb.Capacity);
    return sb.ToString();
  }

  public static string Title(IntPtr h) {
    var sb = new StringBuilder(512);
    GetWindowText(h, sb, sb.Capacity);
    return sb.ToString();
  }

  public static string GetText(IntPtr h) {
    var sb = new StringBuilder(4096);
    SendBuf(h, WM_GETTEXT, (IntPtr)sb.Capacity, sb);
    return sb.ToString();
  }

  public static RECT Frame(IntPtr h) {
    RECT r;
    int hr = DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, out r, Marshal.SizeOf(typeof(RECT)));
    if (hr != 0 || (r.Right - r.Left) < 40 || (r.Bottom - r.Top) < 40) GetWindowRect(h, out r);
    return r;
  }

  public static List<IntPtr> TopOf(uint pid) {
    var list = new List<IntPtr>();
    EnumWindows((h, l) => {
      uint p;
      GetWindowThreadProcessId(h, out p);
      if (p == pid && IsWindowVisible(h)) list.Add(h);
      return true;
    }, IntPtr.Zero);
    return list;
  }

  public static IntPtr MainWindow(uint pid, string preferClass) {
    IntPtr preferred = IntPtr.Zero;
    IntPtr best = IntPtr.Zero;
    int bestArea = 0;
    foreach (var h in TopOf(pid)) {
      string cls = ClassOf(h);
      if (!string.IsNullOrEmpty(preferClass) && cls == preferClass) preferred = h;
      RECT r = Frame(h);
      int area = Math.Max(0, r.Right - r.Left) * Math.Max(0, r.Bottom - r.Top);
      if (area > bestArea) { bestArea = area; best = h; }
    }
    if (preferred != IntPtr.Zero) return preferred;
    if (bestArea < 320 * 240) return IntPtr.Zero;
    return best;
  }

  public static void Place(IntPtr h, int x, int y, int w, int ht) {
    if (IsZoomed(h)) PostMessage(h, WM_SYSCOMMAND, (IntPtr)SC_RESTORE, IntPtr.Zero);
    SetWindowPos(h, HWND_TOPMOST, x, y, w, ht, SWP_NOACTIVATE | SWP_SHOWWINDOW);
  }

  public static List<IntPtr> Children(IntPtr parent) {
    var list = new List<IntPtr>();
    EnumChildWindows(parent, (h, l) => { list.Add(h); return true; }, IntPtr.Zero);
    return list;
  }

  public static IntPtr FindChildId(IntPtr parent, int id) {
    IntPtr found = IntPtr.Zero;
    EnumChildWindows(parent, (h, l) => {
      if (GetDlgCtrlID(h) == id) { found = h; return false; }
      return true;
    }, IntPtr.Zero);
    return found;
  }

  public static void ClosePid(uint pid) {
    EnumWindows((h, l) => {
      uint p;
      GetWindowThreadProcessId(h, out p);
      if (p == pid) PostMessage(h, WM_CLOSE, IntPtr.Zero, IntPtr.Zero);
      return true;
    }, IntPtr.Zero);
  }

  public static string Dump(uint pid) {
    var sb = new StringBuilder();
    int n = 0;
    foreach (var h in TopOf(pid)) {
      RECT r = Frame(h);
      sb.Append("TOP ").Append(ClassOf(h)).Append(" '").Append(Title(h)).Append("' ")
        .Append(r.Right - r.Left).Append('x').Append(r.Bottom - r.Top).AppendLine();
      foreach (var c in Children(h)) {
        if (++n > 80) { sb.AppendLine("  ..."); return sb.ToString(); }
        string text = Title(c);
        if (text.Length > 80) text = text.Substring(0, 80);
        sb.Append("  ").Append(ClassOf(c)).Append(" id=").Append(GetDlgCtrlID(c))
          .Append(" '").Append(text).Append("'").AppendLine();
      }
    }
    return sb.ToString();
  }

  public class FrameInfo {
    public byte[] Full;
    public byte[] List;
    public double Std;
    public double Edge;
  }

  static byte[] Box(Bitmap bmp, Rectangle area, int dstW, int dstH) {
    if (area.Width < 2 || area.Height < 2 || dstW < 1 || dstH < 1) return new byte[] { 0 };
    var bits = bmp.LockBits(new Rectangle(0, 0, bmp.Width, bmp.Height), ImageLockMode.ReadOnly, PixelFormat.Format24bppRgb);
    int stride = bits.Stride;
    int nbytes = Math.Abs(stride) * bmp.Height;
    var buf = new byte[nbytes];
    Marshal.Copy(bits.Scan0, buf, 0, nbytes);
    bmp.UnlockBits(bits);
    var g = new byte[dstW * dstH];
    for (int y = 0; y < dstH; y++) {
      int y0 = area.Top + (int)((long)y * area.Height / dstH);
      int y1 = area.Top + (int)((long)(y + 1) * area.Height / dstH);
      if (y1 <= y0) y1 = y0 + 1;
      if (y1 > area.Bottom) y1 = area.Bottom;
      for (int x = 0; x < dstW; x++) {
        int x0 = area.Left + (int)((long)x * area.Width / dstW);
        int x1 = area.Left + (int)((long)(x + 1) * area.Width / dstW);
        if (x1 <= x0) x1 = x0 + 1;
        if (x1 > area.Right) x1 = area.Right;
        long sum = 0; int n = 0;
        for (int yy = y0; yy < y1; yy += 1) {
          int row = yy * stride;
          for (int xx = x0; xx < x1; xx += 1) {
            int i = row + xx * 3;
            if ((uint)(i + 2) >= (uint)buf.Length) continue;
            sum += (buf[i] * 29 + buf[i + 1] * 150 + buf[i + 2] * 77) >> 8;
            n++;
          }
        }
        g[y * dstW + x] = (byte)(n == 0 ? 0 : (sum / n));
      }
    }
    return g;
  }

  public static Rectangle ListArea(int w, int h) {
    // 24% skips Arke's sidebar (about 21% of this window). Maguro's name
    // column is partly left of that; the date and size columns still sit inside.
    int left = (int)(w * 0.24);
    int right = (int)(w * 0.97);
    int top = (int)(h * 0.28);
    int bot = (int)(h * 0.92);
    if (right - left < 8) { left = 0; right = w; }
    if (bot - top < 8) { top = 0; bot = h; }
    return new Rectangle(left, top, Math.Max(1, right - left), Math.Max(1, bot - top));
  }

  public static FrameInfo Analyze(Bitmap bmp) {
    var info = new FrameInfo();
    int fw = 240;
    int fh = Math.Max(1, bmp.Height * fw / Math.Max(1, bmp.Width));
    info.Full = Box(bmp, new Rectangle(0, 0, bmp.Width, bmp.Height), fw, fh);
    var area = ListArea(bmp.Width, bmp.Height);
    int lw = 200;
    int lh = Math.Max(1, area.Height * lw / Math.Max(1, area.Width));
    info.List = Box(bmp, area, lw, lh);
    int n = info.List.Length;
    long sum = 0;
    for (int i = 0; i < n; i++) sum += info.List[i];
    double mean = n == 0 ? 0 : (double)sum / n;
    double var = 0;
    for (int i = 0; i < n; i++) { double d = info.List[i] - mean; var += d * d; }
    info.Std = n == 0 ? 0 : Math.Sqrt(var / n);
    int edges = 0, samples = 0;
    int w = lw;
    int h = n / Math.Max(1, w);
    for (int y = 0; y < h; y++) {
      int row = y * w;
      for (int x = 2; x < w; x++) {
        int d = info.List[row + x] - info.List[row + x - 2];
        if (d < 0) d = -d;
        samples++;
        if (d >= 28) edges++;
      }
    }
    info.Edge = samples == 0 ? 0 : (double)edges / samples;
    return info;
  }

  public static bool IsText(FrameInfo info, double stdMin, double edgeMin, double edgeMax) {
    return info.Std >= stdMin && info.Edge >= edgeMin && info.Edge <= edgeMax;
  }

  public static bool Changed(FrameInfo prev, FrameInfo cur) {
    int n = Math.Min(prev.Full.Length, cur.Full.Length);
    int diff = 0; long abs = 0;
    for (int i = 0; i < n; i++) {
      int d = prev.Full[i] - cur.Full[i];
      if (d < 0) d = -d;
      abs += d;
      if (d >= 10) diff++;
    }
    double mad = n == 0 ? 0 : (double)abs / n;
    return diff >= 8 || mad >= 1.2;
  }

  public static bool ListDiffers(FrameInfo baseline, FrameInfo cur, double madMin) {
    int n = Math.Min(baseline.List.Length, cur.List.Length);
    int diff = 0; long abs = 0;
    for (int i = 0; i < n; i++) {
      int d = baseline.List[i] - cur.List[i];
      if (d < 0) d = -d;
      abs += d;
      if (d >= 8) diff++;
    }
    double mad = n == 0 ? 0 : (double)abs / n;
    return mad >= madMin && diff >= 12;
  }

  // Hides the Windows profile name Arke paints in its own sidebar. The two
  // rectangles were measured on a 1186x793 capture of the benchmark window
  // (favourites label, and the account row). They scale with the bitmap.
  public static void BlurProfileNames(Bitmap bmp) {
    float sx = bmp.Width / 1186f;
    float sy = bmp.Height / 793f;
    int[][] boxes = new int[][] {
      new int[] { 80, 158, 96, 40 },
      new int[] { 36, 500, 120, 44 }
    };
    foreach (var b in boxes) {
      var r = new Rectangle((int)(b[0] * sx), (int)(b[1] * sy), Math.Max(4, (int)(b[2] * sx)), Math.Max(4, (int)(b[3] * sy)));
      if (r.Right > bmp.Width) r.Width = bmp.Width - r.X;
      if (r.Bottom > bmp.Height) r.Height = bmp.Height - r.Y;
      if (r.X < 0 || r.Y < 0 || r.Width < 4 || r.Height < 4) continue;
      using (var src = bmp.Clone(r, bmp.PixelFormat))
      using (var tiny = new Bitmap(3, 2))
      using (var g1 = Graphics.FromImage(tiny))
      using (var g2 = Graphics.FromImage(bmp)) {
        g1.InterpolationMode = System.Drawing.Drawing2D.InterpolationMode.HighQualityBilinear;
        g1.DrawImage(src, new Rectangle(0, 0, tiny.Width, tiny.Height));
        g2.InterpolationMode = System.Drawing.Drawing2D.InterpolationMode.NearestNeighbor;
        g2.DrawImage(tiny, r);
      }
    }
  }

  public static Bitmap Capture(RECT r) {
    int w = r.Right - r.Left;
    int h = r.Bottom - r.Top;
    if (w < 2 || h < 2 || w > 8000 || h > 8000) return null;
    var bmp = new Bitmap(w, h, PixelFormat.Format24bppRgb);
    using (var g = Graphics.FromImage(bmp)) {
      g.CopyFromScreen(r.Left, r.Top, 0, 0, new Size(w, h), CopyPixelOperation.SourceCopy);
    }
    return bmp;
  }

  public static string MakeFiles(string root, int count) {
    if (Directory.Exists(root)) Directory.Delete(root, true);
    Directory.CreateDirectory(root);
    if (count <= 0) return "0 files, 0 dirs";
    string[] ext = new string[] { ".txt", ".jpg", ".pdf", ".docx", ".rs", ".png", ".zip" };
    byte[] payload = new byte[] { 0x6C, 0x69, 0x73, 0x74, 0x0A };
    int dirs = count / 100;
    for (int i = 0; i < dirs; i++) {
      string name = (i % 5 == 0) ? ("sub" + i.ToString("D4")) : ("sub" + i.ToString());
      Directory.CreateDirectory(Path.Combine(root, name));
    }
    for (int i = 0; i < count; i++) {
      string stem = (i % 11 == 0) ? ("f" + i.ToString("D6")) : ("f" + i.ToString());
      File.WriteAllBytes(Path.Combine(root, stem + ext[i % ext.Length]), payload);
    }
    return count + " files, " + dirs + " dirs";
  }

  public static bool FolderReady(string root, int count) {
    if (!Directory.Exists(root)) return false;
    int files = Directory.GetFiles(root).Length;
    int dirs = Directory.GetDirectories(root).Length;
    return files == count && dirs == (count / 100);
  }
}
'@

Add-Type -AssemblyName System.Windows.Forms

if (-not $Root) { $Root = Join-Path $env:TEMP 'maguro-list-bench' }
if (-not $Out) { $Out = Join-Path $Root 'results' }
if (-not $Shots) { $Shots = Join-Path $Root 'shots' }
$Root = [System.IO.Path]::GetFullPath($Root)
$Out = [System.IO.Path]::GetFullPath($Out)
$Shots = [System.IO.Path]::GetFullPath($Shots)
$MaguroExe = [System.IO.Path]::GetFullPath($MaguroExe)
if ($ArkeExe) { $ArkeExe = [System.IO.Path]::GetFullPath($ArkeExe) }

if ($Runs -lt 1) { throw '-Runs must be at least 1' }
if (-not (Test-Path -LiteralPath $MaguroExe)) { throw "Maguro exe not found: $MaguroExe" }
if ($ArkeExe -and -not (Test-Path -LiteralPath $ArkeExe)) { throw "Arke exe not found: $ArkeExe" }
foreach ($c in $Counts) { if ($c -lt 0) { throw "-Counts values must be >= 0 ($c)" } }

New-Item -ItemType Directory -Force -Path $Out, $Shots, $Root | Out-Null
$frameDir = Join-Path $Out 'frames'
New-Item -ItemType Directory -Force -Path $frameDir | Out-Null
$script:LogPath = Join-Path $Out 'bench.log'
Log ("list-bench start dpi={0}" -f $script:DpiMode)
Log ("root={0}" -f $Root)

$repoRoot = [System.IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
$gitHash = ''
$gitShort = ''
try {
    $gitHash = (git -C $repoRoot rev-parse HEAD 2>$null)
    if ($gitHash) { $gitHash = $gitHash.Trim() }
    $gitShort = (git -C $repoRoot rev-parse --short=12 HEAD 2>$null)
    if ($gitShort) { $gitShort = $gitShort.Trim() }
} catch {
    $gitHash = ''
}

$wa = [System.Windows.Forms.Screen]::PrimaryScreen.WorkingArea
$winX = $wa.X + 40
$winY = $wa.Y + 40
if (($winX + $script:WinW) -gt $wa.Right) { $script:WinW = [Math]::Max(640, $wa.Right - $winX - 8) }
if (($winY + $script:WinH) -gt $wa.Bottom) { $script:WinH = [Math]::Max(480, $wa.Bottom - $winY - 8) }
Log ("window {0},{1} {2}x{3} work={4}" -f $winX, $winY, $script:WinW, $script:WinH, $wa)

$dataRoot = Join-Path $Root 'data'
$need = New-Object System.Collections.Generic.List[int]
foreach ($c in $Counts) { $need.Add($c) }
$wantWarm = $false
foreach ($c in $Counts) { if ($c -eq 100000) { $wantWarm = $true } }
if ($wantWarm) {
    $has0 = $false
    foreach ($c in $need) { if ($c -eq 0) { $has0 = $true } }
    if (-not $has0) { $need.Add(0) }
}
Ensure-DataFolders $dataRoot @($need)

$machine = Get-MachineBlock $Root
Log ("cpu {0}" -f $machine.Cpu)
Log ("ram {0} GB  os {1}" -f $machine.RamGb, $machine.Os)
Log ("drive {0}" -f $machine.Drive)

$portable = Join-Path $Root 'run\maguro'
New-Item -ItemType Directory -Force -Path $portable | Out-Null
Copy-Item -LiteralPath $MaguroExe -Destination (Join-Path $portable 'maguro.exe') -Force
$portableTxt = Join-Path $portable 'portable.txt'
if (-not (Test-Path -LiteralPath $portableTxt)) {
    [System.IO.File]::WriteAllText($portableTxt, '')
}
$portableExe = Join-Path $portable 'maguro.exe'
foreach ($junk in @('folder-views.json')) {
    $junkPath = Join-Path $portable $junk
    if (Test-Path -LiteralPath $junkPath) { Remove-Item -LiteralPath $junkPath -Force }
}
$crashDir = Join-Path $portable 'crashes'
if (Test-Path -LiteralPath $crashDir) { Remove-Item -LiteralPath $crashDir -Recurse -Force }

$maguroVer = [System.Diagnostics.FileVersionInfo]::GetVersionInfo($portableExe)
$arkeVerText = ''
if ($ArkeExe) {
    $av = [System.Diagnostics.FileVersionInfo]::GetVersionInfo($ArkeExe)
    $arkeVerText = "Arke $($av.FileVersion) ($([System.IO.Path]::GetFileName($ArkeExe)))"
}

$arkeRoaming = Join-Path $Root 'arke-profile\Roaming'
$arkeLocal = Join-Path $Root 'arke-profile\Local'
New-Item -ItemType Directory -Force -Path $arkeRoaming, $arkeLocal | Out-Null
$arkeEnv = @{ APPDATA = $arkeRoaming; LOCALAPPDATA = $arkeLocal }
$script:ArkeSeedNote = 'Arke was not run'

$csvPath = Join-Path $Out 'runs.csv'
$header = 'app,scenario,count,run,warmup,t_window_ms,t_ready_ms,t_first_ms,ws_tree_bytes,private_tree_bytes,peak_ws_bytes,proc_count,cpu_avg_pct,cpu_max_pct,cpu_quiet,settled,path_ok,rows_at_first_frame,list_std,list_edge,title,notes'
Set-Content -Path $csvPath -Value $header -Encoding UTF8
$rows = New-Object System.Collections.Generic.List[object]

function Add-Row($Row) {
    $script:rows.Add($Row)
    $cells = @(
        (Csv-Cell $Row.app), (Csv-Cell $Row.scenario), (Csv-Cell $Row.count), (Csv-Cell $Row.run), (Csv-Cell $Row.warmup),
        (Csv-Cell $Row.t_window_ms), (Csv-Cell $Row.t_ready_ms), (Csv-Cell $Row.t_first_ms),
        (Csv-Cell $Row.ws_tree_bytes), (Csv-Cell $Row.private_tree_bytes), (Csv-Cell $Row.peak_ws_bytes),
        (Csv-Cell $Row.proc_count), (Csv-Cell $Row.cpu_avg_pct), (Csv-Cell $Row.cpu_max_pct), (Csv-Cell $Row.cpu_quiet),
        (Csv-Cell $Row.settled), (Csv-Cell $Row.path_ok), (Csv-Cell $Row.rows_at_first_frame),
        (Csv-Cell $Row.list_std), (Csv-Cell $Row.list_edge), (Csv-Cell $Row.title), (Csv-Cell $Row.notes)
    )
    Add-Content -Path $csvPath -Value ($cells -join ',') -Encoding UTF8
    Log ("{0} {1} f{2} run={3} warmup={4} tw={5} tr={6} tf={7} path={8} settled={9} {10}" -f `
        $Row.app, $Row.scenario, $Row.count, $Row.run, $Row.warmup, $Row.t_window_ms, $Row.t_ready_ms, $Row.t_first_ms, $Row.path_ok, $Row.settled, $Row.notes)
}

function Invoke-ColdSeries {
    param($AppName, $Exe, $Prefer, $WorkDir, $EnvMap, $JsonWriter)
    foreach ($count in $Counts) {
        $folder = Join-Path $dataRoot ("f{0}" -f $count)
        $bestFrame = $null
        for ($pass = 0; $pass -le $Runs; $pass++) {
            $warmup = ($pass -eq 0)
            $cpu = Wait-CpuQuiet 20 5 $CpuWaitSec
            if ($null -ne $JsonWriter) { & $JsonWriter $folder }
            $args = ''
            if ($AppName -eq 'arke') { $args = Quote-Arg $folder }
            $row = Measure-Cold -AppName $AppName -Exe $Exe -Arguments $args -WorkDir $WorkDir -EnvMap $EnvMap `
                -PreferClass $Prefer -Folder $folder -FileCount $count -RunIndex $(if ($warmup) { 0 } else { $pass }) `
                -Warmup $warmup -Scenario 'cold' -Cpu $cpu -X $winX -Y $winY -FrameDir $frameDir
            Add-Row $row
            if (-not $warmup -and $row.path_ok -eq 1 -and $row.Contains('_frame') -and $row['_frame'] -and (Test-Path -LiteralPath $row['_frame'])) {
                $bestFrame = $row['_frame']
            }
            if ($row.Contains('_bmp') -and $row['_bmp']) { $row['_bmp'].Dispose(); $row['_bmp'] = $null }
        }
        if ($bestFrame) {
            $dest = Join-Path $Shots ("{0}-f{1}.png" -f $AppName, $count)
            Copy-Item -LiteralPath $bestFrame -Destination $dest -Force
            Log ("shot {0}" -f $dest)
        }
    }
}

$restoreOk = $true
try {
    Acquire-GuiLock
    $startHash = Backup-MaguroSettings (Join-Path $Root 'appdata-backup\maguro.json')
    if ($startHash -ne $script:ExpectedHash) {
        Log 'WARNING: settings hash did not match the expected value at start'
    }

    if ($ArkeExe) {
        $seedFolder = Join-Path $dataRoot 'f0'
        $preFlags = Set-ArkeProfileFlags (Join-Path $arkeRoaming 'Arke\settings.json')
        Log ("Arke profile before seed: {0}" -f $preFlags)
        Log 'Arke seed run (throwaway profile, not timed)'
        $seed = Start-BenchProcess $ArkeExe (Quote-Arg $seedFolder) (Split-Path -Parent $ArkeExe) $arkeEnv
        $found = Find-MainWindow $seed.Proc 'ArkeWindow' $seed.Sw 25000
        $seedShot = Join-Path $Out 'arke-seed.png'
        $dump = ''
        if ($null -eq $found) {
            $script:ArkeSeedNote = 'Arke seed: no window appeared'
            try { $dump = [Lb]::Dump([uint32]$seed.Proc.Id) } catch { }
        } else {
            [void](Place-BenchWindow $found.Hwnd $winX $winY $script:WinW $script:WinH)
            Start-Sleep -Milliseconds 1500
            $dump = [Lb]::Dump([uint32]$found.Pid)
            $title = [Lb]::Title($found.Hwnd)
            try {
                $bmp = [Lb]::Capture([Lb]::Frame($found.Hwnd))
                Save-Bitmap $bmp $seedShot
                if ($bmp) { $bmp.Dispose() }
            } catch { }
            $shown = Test-FolderShown $title '' 'f0' $seedFolder
            if (-not $shown) {
                # Generic labels only. Posted to this process's buttons, not a global click.
                $words = @('OK', 'Ok', 'Skip', 'Next', 'Continue', 'Close', 'Start', 'Done', 'Yes', 'Later')
                $clicked = @()
                foreach ($kid in [Lb]::Children($found.Hwnd)) {
                    if ([Lb]::ClassOf($kid) -ne 'Button') { continue }
                    $label = [Lb]::Title($kid).Trim()
                    foreach ($word in $words) {
                        if ($label -eq $word) {
                            [void][Lb]::PostMessage($kid, 0x00F5, [IntPtr]::Zero, [IntPtr]::Zero) # BM_CLICK
                            $clicked += $label
                        }
                    }
                }
                Start-Sleep -Milliseconds 800
                $title2 = [Lb]::Title($found.Hwnd)
                $script:ArkeSeedNote = "Arke seed title='$title' after='$title2' clicked=$($clicked -join ',')"
            } else {
                $script:ArkeSeedNote = "Arke seed opened f0 (title '$title'). Profile kept for later runs."
            }
        }
        $dumpPath = Join-Path $Out 'arke-seed-windows.txt'
        Set-Content -Path $dumpPath -Value ($script:ArkeSeedNote + "`r`n" + $dump) -Encoding UTF8
        Log $script:ArkeSeedNote
        Close-Launched $seed.Proc
        Start-Sleep -Milliseconds 400
        # Arke draws one window and has no child HWNDs, so the welcome page
        # cannot be dismissed with a posted click. The keys below are the
        # profile flags a first launch writes; flipping them keeps later runs
        # on the folder list. This does not copy Arke's code.
        $arkeSettings = Join-Path $arkeRoaming 'Arke\settings.json'
        $flagNote = Set-ArkeProfileFlags $arkeSettings
        $script:ArkeSeedNote = $script:ArkeSeedNote + ' ' + $flagNote
        Log $flagNote
    }

    $writeJson = {
        param($folder)
        Write-MaguroJson (Join-Path $portable 'maguro.json') $folder $winX $winY $script:WinW $script:WinH ([bool]$NativeList)
        foreach ($junk in @('folder-views.json')) {
            $junkPath = Join-Path $portable $junk
            if (Test-Path -LiteralPath $junkPath) { Remove-Item -LiteralPath $junkPath -Force }
        }
    }
    Log 'Maguro cold series'
    Invoke-ColdSeries -AppName 'maguro' -Exe $portableExe -Prefer 'MaguroMain' -WorkDir $portable -EnvMap $null -JsonWriter $writeJson

    if ($ArkeExe) {
        Log 'Arke cold series'
        Invoke-ColdSeries -AppName 'arke' -Exe $ArkeExe -Prefer 'ArkeWindow' -WorkDir (Split-Path -Parent $ArkeExe) -EnvMap $arkeEnv -JsonWriter $null
    }

    if ($wantWarm) {
        $empty = Join-Path $dataRoot 'f0'
        $big = Join-Path $dataRoot 'f100000'
        Log 'Maguro warm navigation'
        $cpu = Wait-CpuQuiet 20 5 $CpuWaitSec
        & $writeJson $empty
        $started = Start-BenchProcess $portableExe '' $portable $null
        $warmNotes = New-Object System.Collections.Generic.List[string]
        if (-not $cpu.Ok) { $warmNotes.Add('cpu_not_quiet') | Out-Null }
        $warmRow = $null
        try {
            $found = Find-MainWindow $started.Proc 'MaguroMain' $started.Sw $script:WindowWaitMs
            if ($null -eq $found) { throw 'warm start: no window' }
            [void](Place-BenchWindow $found.Hwnd $winX $winY $script:WinW $script:WinH)
            $script:WatchFiles = 0
            $openWatch = Watch-UntilSettled -Hwnd $found.Hwnd -Sw $started.Sw -TWindow ([int]$found.TWindow) -FileCount 0 -RequireListChange $false
            if ($openWatch.Bmp) { $openWatch.Bmp.Dispose() }
            $edit = [Lb]::FindChildId($found.Hwnd, 104)
            if ($edit -eq [IntPtr]::Zero) { throw 'address edit 104 not found' }
            $navSw = [System.Diagnostics.Stopwatch]::StartNew()
            Post-AddressPath $edit $big
            $script:WatchFiles = 100000
            $nav = Watch-UntilSettled -Hwnd $found.Hwnd -Sw $navSw -TWindow 0 -FileCount 100000 -RequireListChange $true
            $remain = ([int]$nav.TReady + 2000) - [int]$navSw.ElapsedMilliseconds
            if ($remain -gt 0) { Start-Sleep -Milliseconds $remain }
            $mem = Get-TreeMemory $started.Proc.Id
            $title = [Lb]::Title($found.Hwnd)
            $editText = Read-AddressText $found.Hwnd 'maguro'
            $shown = Test-FolderShown $title $editText 'f100000' $big
            if (-not $shown) { $warmNotes.Add('path_not_shown') | Out-Null }
            if (-not $nav.Settled) { $warmNotes.Add('unsettled') | Out-Null }
            if ($null -eq $nav.TFirst) { $warmNotes.Add('no_rows_detected') | Out-Null }
            $frame = Join-Path $frameDir 'maguro-warm-f100000.png'
            Save-Bitmap $nav.Bmp $frame
            if ($nav.Bmp) { $nav.Bmp.Dispose() }
            if ($shown) {
                Copy-Item -LiteralPath $frame -Destination (Join-Path $Shots 'maguro-warm-f100000.png') -Force
            }
            $warmRow = [ordered]@{
                app = 'maguro'; scenario = 'warm'; count = 100000; run = 1; warmup = 0
                t_window_ms = 0; t_ready_ms = $nav.TReady
                t_first_ms = $(if ($null -ne $nav.TFirst) { $nav.TFirst } else { '' })
                ws_tree_bytes = $mem.Ws; private_tree_bytes = $mem.Priv; peak_ws_bytes = $mem.Peak
                proc_count = $mem.Count; cpu_avg_pct = $cpu.Avg; cpu_max_pct = $cpu.Max
                cpu_quiet = $(if ($cpu.Ok) { 1 } else { 0 })
                settled = $(if ($nav.Settled) { 1 } else { 0 })
                path_ok = $(if ($shown) { 1 } else { 0 })
                rows_at_first_frame = $(if ($nav.RowsAtFirst) { 1 } else { 0 })
                list_std = $nav.Std; list_edge = $nav.Edge; title = $title
                notes = ("t0=posted Enter on address edit 104; " + ($warmNotes -join '; '))
            }
        } catch {
            $warmNotes.Add(('error=' + $_.Exception.Message)) | Out-Null
            $warmRow = [ordered]@{
                app = 'maguro'; scenario = 'warm'; count = 100000; run = 1; warmup = 0
                t_window_ms = ''; t_ready_ms = ''; t_first_ms = ''
                ws_tree_bytes = ''; private_tree_bytes = ''; peak_ws_bytes = ''
                proc_count = ''; cpu_avg_pct = $cpu.Avg; cpu_max_pct = $cpu.Max
                cpu_quiet = $(if ($cpu.Ok) { 1 } else { 0 }); settled = 0; path_ok = 0
                rows_at_first_frame = 0; list_std = ''; list_edge = ''; title = ''
                notes = ($warmNotes -join '; ')
            }
        } finally {
            Close-Launched $started.Proc
        }
        Add-Row $warmRow

        if ($ArkeExe) {
            Log 'Arke warm navigation probe'
            $cpuA = Wait-CpuQuiet 20 5 $CpuWaitSec
            $aStarted = Start-BenchProcess $ArkeExe (Quote-Arg $empty) (Split-Path -Parent $ArkeExe) $arkeEnv
            $aNotes = 'skipped: no address Edit found to post a path to'
            $aRow = $null
            try {
                $aFound = Find-MainWindow $aStarted.Proc 'ArkeWindow' $aStarted.Sw $script:WindowWaitMs
                if ($null -eq $aFound) { throw 'no window' }
                [void](Place-BenchWindow $aFound.Hwnd $winX $winY $script:WinW $script:WinH)
                $script:WatchFiles = 0
                $aOpen = Watch-UntilSettled -Hwnd $aFound.Hwnd -Sw $aStarted.Sw -TWindow ([int]$aFound.TWindow) -FileCount 0 -RequireListChange $false
                if ($aOpen.Bmp) { $aOpen.Bmp.Dispose() }
                $aEdit = Find-ArkeAddress $aFound.Hwnd
                if ($aEdit -eq [IntPtr]::Zero) {
                    $dump = [Lb]::Dump([uint32]$aFound.Pid)
                    Set-Content -Path (Join-Path $Out 'arke-warm-windows.txt') -Value $dump -Encoding UTF8
                } else {
                    $navSw = [System.Diagnostics.Stopwatch]::StartNew()
                    Post-AddressPath $aEdit $big
                    $script:WatchFiles = 100000
                    $nav = Watch-UntilSettled -Hwnd $aFound.Hwnd -Sw $navSw -TWindow 0 -FileCount 100000 -RequireListChange $true
                    $remain = ([int]$nav.TReady + 2000) - [int]$navSw.ElapsedMilliseconds
                    if ($remain -gt 0) { Start-Sleep -Milliseconds $remain }
                    $mem = Get-TreeMemory $aStarted.Proc.Id
                    $title = [Lb]::Title($aFound.Hwnd)
                    $editText = Read-AddressText $aFound.Hwnd 'arke'
                    $shown = Test-FolderShown $title $editText 'f100000' $big
                    $frame = Join-Path $frameDir 'arke-warm-f100000.png'
                    Save-Bitmap $nav.Bmp $frame
                    if ($nav.Bmp) { $nav.Bmp.Dispose() }
                    if ($shown) {
                        Copy-Item -LiteralPath $frame -Destination (Join-Path $Shots 'arke-warm-f100000.png') -Force
                        $aNotes = 'posted WM_SETTEXT + WM_KEYDOWN Enter to the address Edit'
                    } else {
                        $aNotes = 'posted to an Edit but the folder did not change; not counted as a warm measurement'
                        $shown = $false
                    }
                    $aRow = [ordered]@{
                        app = 'arke'; scenario = 'warm'; count = 100000; run = 1; warmup = 0
                        t_window_ms = 0; t_ready_ms = $(if ($shown) { $nav.TReady } else { '' })
                        t_first_ms = $(if ($shown -and $null -ne $nav.TFirst) { $nav.TFirst } else { '' })
                        ws_tree_bytes = $(if ($shown) { $mem.Ws } else { '' })
                        private_tree_bytes = $(if ($shown) { $mem.Priv } else { '' })
                        peak_ws_bytes = $(if ($shown) { $mem.Peak } else { '' })
                        proc_count = $mem.Count; cpu_avg_pct = $cpuA.Avg; cpu_max_pct = $cpuA.Max
                        cpu_quiet = $(if ($cpuA.Ok) { 1 } else { 0 })
                        settled = $(if ($shown -and $nav.Settled) { 1 } else { 0 })
                        path_ok = $(if ($shown) { 1 } else { 0 })
                        rows_at_first_frame = $(if ($shown -and $nav.RowsAtFirst) { 1 } else { 0 })
                        list_std = $(if ($shown) { $nav.Std } else { '' })
                        list_edge = $(if ($shown) { $nav.Edge } else { '' })
                        title = $title; notes = $aNotes
                    }
                }
            } catch {
                $aNotes = 'skipped: ' + $_.Exception.Message
            } finally {
                Close-Launched $aStarted.Proc
            }
            if ($null -eq $aRow) {
                $aRow = [ordered]@{
                    app = 'arke'; scenario = 'warm'; count = 100000; run = 1; warmup = 0
                    t_window_ms = ''; t_ready_ms = ''; t_first_ms = ''
                    ws_tree_bytes = ''; private_tree_bytes = ''; peak_ws_bytes = ''
                    proc_count = ''; cpu_avg_pct = $cpuA.Avg; cpu_max_pct = $cpuA.Max
                    cpu_quiet = $(if ($cpuA.Ok) { 1 } else { 0 }); settled = 0; path_ok = 0
                    rows_at_first_frame = 0; list_std = ''; list_edge = ''; title = ''
                    notes = $aNotes
                }
            }
            Add-Row $aRow
            $script:ArkeSeedNote = $script:ArkeSeedNote + ' Warm: ' + $aNotes
        }
    }
} finally {
    try { Close-AllLaunched } catch { Log $_.Exception.Message }
    try {
        $restoreOk = Restore-MaguroSettings
    } catch {
        $restoreOk = $false
        Log ("restore failed: " + $_.Exception.Message)
    }
    try { Release-GuiLock } catch { Log $_.Exception.Message }
}

$defs = @(
    '## Definitions'
    ''
    '- **t_window**: milliseconds from `Process.Start` (stopwatch started immediately before it) until the main window is visible and at least 320x240. Maguro prefers class `MaguroMain`. Arke uses the largest visible top-level window of the process tree this script started. The window is then moved with `SetWindowPos` to the shared rect, `HWND_TOPMOST`, `SWP_NOACTIVATE` (no activation from this script).'
    '- **t_ready**: milliseconds from the same start until the last captured frame that differed from the previous one. Frames are `CopyFromScreen` of the window rect (DWM extended bounds) about every 20 ms, because Arke paints with DirectX and `PrintWindow` would miss it. A frame differs when a 240px-wide grayscale box-downsample has at least 8 pixels changed by >= 10 gray levels, or a mean absolute difference >= 1.2. The window is settled after 1500 ms with no such change. A non-empty folder that has not yet shown rows is not treated as settled during the first 8 s, so a short blank pause before the first paint does not end the run. If 1500 ms of quiet never happens within 90 s, `settled=0` and `t_ready` is the last change seen.'
    '- **t_first** (folders that contain files): milliseconds from the same start until the file-list area shows rows. The list area is the window image with the top 28%, the left 24%, the bottom 8%, and the right 3% removed. The left cut skips Arke''s sidebar, which is text even when the folder is empty. Rows mean that area has text-like variance: grayscale standard deviation >= 7 and between 1.2% and 45% of pixels differ from the pixel two columns left by >= 28. `t_first` is the first such frame. Warm navigation still requires the list area to differ from the pre-navigation frame, so the empty folder does not count. On the smoke captures, an empty folder in this crop scored about std 0-4 and under 0.5% edges; a details list scored about std 8-12 and 2-5% edges. If the first captured frame already looks like rows, `rows_at_first_frame=1`.'
    '- **t_first for the empty folder**: not applicable. An empty folder has no file rows. The column is blank and the note is `t_first_na_empty`.'
    '- **Warm navigation**: `t_window` is 0 (the window is already open). `t_ready` and `t_first` are measured from the `WM_KEYDOWN` Enter posted to the address edit, against the frame taken at that post. Maguro posts `WM_SETTEXT` of the destination plus Enter to the pane address edit (child control id 104). Arke is measured only when a descendant `Edit` already holds a path; otherwise the row is a skip.'
    '- **Working set / private bytes**: sum of `WorkingSet64` and `PrivateMemorySize64` over the main process and descendants of the PID this script started, read at `t_ready + 2 s`. **Peak working set** is `PeakWorkingSet64` of the main process at that moment.'
    '- **Warm-up**: one untimed open per app and folder (`warmup=1`, `run=0`). It is stored in the CSV and excluded from medians. Timed runs are 1..N.'
    '- **CPU gate**: before every warm-up and timed launch, total processor time must stay under 20% for 5 consecutive 1-second samples (`Win32_PerfFormattedData_PerfOS_Processor`). The samples are recorded. Waiting gives up after `-CpuWaitSec` (default 180) and the row is marked `cpu_not_quiet`.'
    '- **Maguro session**: portable copy (`portable.txt` beside the exe) and `maguro.json` with one pane, `view` `[4, 16]` (details), `tree`/`fav_panel`/`tree_panel` false, `update_check` false, `remember_folder_view` false (so a remembered icon view cannot replace details), hotkey and dialog-jump off, `single` and `one_window` false so this exe never hands off to another Maguro. The same window rect is written into the file.'
    '- **Folders**: `<Root>\data\f<count>` is created once and reused. Files cycle extensions `.txt .jpg .pdf .docx .rs .png .zip`. Every 11th name is zero-padded (`f000011.txt`) and the rest are not (`f2.jpg`), so a lexical sort and a natural sort disagree. About 1% extra subfolders (`count/100`), some zero-padded (`sub0005`). Each file is 5 bytes. Count 0 is an empty directory.'
)

$sb = New-Object System.Text.StringBuilder
[void]$sb.AppendLine('# Folder list benchmark')
[void]$sb.AppendLine('')
[void]$sb.AppendLine(('Machine: {0}' -f $machine.Cpu))
[void]$sb.AppendLine(('RAM: {0} GB' -f $machine.RamGb))
[void]$sb.AppendLine(('OS: {0}' -f $machine.Os))
[void]$sb.AppendLine(('Drive of Root: {0}' -f $machine.Drive))
[void]$sb.AppendLine(('DPI awareness: {0}' -f $script:DpiMode))
[void]$sb.AppendLine(('Window: {0},{1} {2}x{3} topmost, no activation from this script' -f $winX, $winY, $script:WinW, $script:WinH))
[void]$sb.AppendLine(('Maguro: {0} git {1} file {2}' -f $maguroVer.FileVersion, $(if ($gitHash) { $gitHash } else { 'unknown' }), $MaguroExe))
if ($arkeVerText) { [void]$sb.AppendLine($arkeVerText) }
[void]$sb.AppendLine(('Arke profile: {0}' -f $script:ArkeSeedNote))
[void]$sb.AppendLine(('Settings hash at end matches expected: {0}' -f $restoreOk))
[void]$sb.AppendLine('')
[void]$sb.AppendLine('Medians use timed cold runs only (warmup excluded). Memory is MB. Time is ms, median (min-max).')
[void]$sb.AppendLine('')
[void]$sb.AppendLine('| App | Folder | Runs | t_window ms | t_ready ms | t_first ms | Working set MB | Private MB | Peak WS MB |')
[void]$sb.AppendLine('| --- | ---: | ---: | --- | --- | --- | --- | --- | --- |')

$groups = @{}
foreach ($row in $rows) {
    if ([int]$row.warmup -eq 1) { continue }
    if ([string]$row.scenario -ne 'cold') { continue }
    $key = '{0}|{1}' -f $row.app, $row.count
    if (-not $groups.ContainsKey($key)) { $groups[$key] = New-Object System.Collections.Generic.List[object] }
    $groups[$key].Add($row)
}
foreach ($key in ($groups.Keys | Sort-Object)) {
    # @($genericList) throws in Windows PowerShell 5.1 when the list holds a dictionary.
    $set = $groups[$key].ToArray()
    $app = $set[0].app
    $count = $set[0].count
    $line = '| {0} | {1} | {2} | {3} | {4} | {5} | {6} | {7} | {8} |' -f `
        $app, $count, $set.Count, `
        (Format-Span ($set | ForEach-Object { $_.t_window_ms }) 'ms'), `
        (Format-Span ($set | ForEach-Object { $_.t_ready_ms }) 'ms'), `
        (Format-Span ($set | ForEach-Object { $_.t_first_ms }) 'ms'), `
        (Format-Span ($set | ForEach-Object { $_.ws_tree_bytes }) 'mb'), `
        (Format-Span ($set | ForEach-Object { $_.private_tree_bytes }) 'mb'), `
        (Format-Span ($set | ForEach-Object { $_.peak_ws_bytes }) 'mb')
    [void]$sb.AppendLine($line)
}

[void]$sb.AppendLine('')
[void]$sb.AppendLine('## Warm navigation')
[void]$sb.AppendLine('')
[void]$sb.AppendLine('| App | t_ready ms | t_first ms | Working set MB | Private MB | Peak WS MB | path_ok | notes |')
[void]$sb.AppendLine('| --- | ---: | ---: | ---: | ---: | ---: | ---: | --- |')
foreach ($row in $rows) {
    if ([string]$row.scenario -ne 'warm') { continue }
    $ws = ''
    $pr = ''
    $pk = ''
    if ($row.ws_tree_bytes -ne '') { $ws = ('{0:N1}' -f ([double]$row.ws_tree_bytes / 1MB)) }
    if ($row.private_tree_bytes -ne '') { $pr = ('{0:N1}' -f ([double]$row.private_tree_bytes / 1MB)) }
    if ($row.peak_ws_bytes -ne '') { $pk = ('{0:N1}' -f ([double]$row.peak_ws_bytes / 1MB)) }
    [void]$sb.AppendLine(('| {0} | {1} | {2} | {3} | {4} | {5} | {6} | {7} |' -f $row.app, $row.t_ready_ms, $row.t_first_ms, $ws, $pr, $pk, $row.path_ok, ($row.notes -replace '\|','/')))
}

[void]$sb.AppendLine('')
[void]$sb.AppendLine('## CPU before each launch')
[void]$sb.AppendLine('')
foreach ($row in $rows) {
    [void]$sb.AppendLine(('- {0} {1} f{2} run {3} warmup={4}: avg {5}% max {6}% quiet={7}' -f $row.app, $row.scenario, $row.count, $row.run, $row.warmup, $row.cpu_avg_pct, $row.cpu_max_pct, $row.cpu_quiet))
}
[void]$sb.AppendLine('')
[void]$sb.AppendLine('## Flags')
[void]$sb.AppendLine('')
$flagCount = 0
foreach ($row in $rows) {
    $bad = @()
    if ([string]$row.scenario -eq 'cold' -and [int]$row.path_ok -ne 1) { $bad += 'path_ok=0' }
    if ([string]$row.scenario -eq 'cold' -and [int]$row.settled -ne 1) { $bad += 'settled=0' }
    if ($row.notes -match 'changed_after_ready|no_rows_detected|cpu_not_quiet|error=') { $bad += $row.notes }
    if ($bad.Count -gt 0) {
        $flagCount++
        [void]$sb.AppendLine(('- {0} {1} f{2} run {3}: {4}' -f $row.app, $row.scenario, $row.count, $row.run, ($bad -join '; ')))
    }
}
if ($flagCount -eq 0) { [void]$sb.AppendLine('- none') }
[void]$sb.AppendLine('')
foreach ($line in $defs) { [void]$sb.AppendLine($line) }
[void]$sb.AppendLine('')
[void]$sb.AppendLine('Screenshots: one settled cold window per app and folder in `-Shots` (`<app>-f<count>.png`). Per-run frames are under the results `frames` directory.')

$summaryPath = Join-Path $Out 'summary.md'
[System.IO.File]::WriteAllText($summaryPath, $sb.ToString())
Log ("wrote {0}" -f $summaryPath)
Log ("wrote {0}" -f $csvPath)

if (-not $restoreOk) {
    Write-Error 'APPDATA maguro.json hash did not match after restore'
    exit 2
}

$failed = New-Object System.Collections.Generic.List[object]
foreach ($row in $rows) {
    if ([string]$row.scenario -eq 'cold' -and [int]$row.path_ok -ne 1) { [void]$failed.Add($row) }
}
if ($failed.Count -gt 0) {
    Write-Error ("{0} cold runs did not show the requested folder" -f $failed.Count)
    exit 1
}

Log 'list-bench done'
exit 0
