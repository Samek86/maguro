# list-harness.ps1 - talk to Maguro's test-only list channel.
#
# The channel is off unless MAGURO_HARNESS is set. Maguro then creates
# \\.\pipe\maguro-harness-<suffix> in this process only (current user, this
# logon session, no TCP). A normal launch, including the release exe a user
# runs, does not create the pipe.
#
# GUI.lock: callers that start Maguro must hold C:\WORK\CARGO_TARGET\GUI.lock
# first (CreateNew, retry every 20s, up to 40 minutes, release in finally).
# This script does that when it launches Maguro. The production exe does not
# know about the lock. Do not send keys with SendInput / SendKeys; this script
# only writes the pipe and posts WM_CLOSE to the process it started.
#
# Examples:
#   powershell -NoProfile -ExecutionPolicy Bypass -File tools\list-harness.ps1 -Pipe case-a -Command ready
#   powershell -NoProfile -ExecutionPolicy Bypass -File tools\list-harness.ps1 -MaguroExe .\maguro.exe -Folder C:\work -NativeList -Command visible
#   powershell -NoProfile -ExecutionPolicy Bypass -File tools\list-harness.ps1 -MaguroExe .\maguro.exe -Folder C:\work -NativeList -WaitReady -Shot C:\temp\list.png
#
# -Pipe is the suffix (or the full \\.\pipe\ name's last segment). -Json sends
# one raw object and ignores -Command. -NoLaunch talks to a Maguro that is
# already running with the env var set.

[CmdletBinding()]
param(
    [string]$MaguroExe = '',
    [string]$Folder = '',
    [string]$Pipe = '',
    [string]$Command = 'ready',
    [string]$Json = '',
    [string]$Shot = '',
    [int]$TimeoutSec = 30,
    [switch]$NativeList,
    [switch]$WaitReady,
    [switch]$NoLaunch,
    [switch]$IdleCheck,
    [switch]$NoChannel
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 2

$script:ExpectedHash = 'FCAF3AD2451209C4E6919861FEC2A9A0B86CFC93F344EB2D222B5B1AF8EFA95A'
$script:LockPath = 'C:\WORK\CARGO_TARGET\GUI.lock'
$script:Lock = $null
$script:Launched = $null
$script:SettingsPath = $null
$script:Backup = $null

function Write-Line([string]$Message) {
    Write-Host $Message
}

function Get-PipeLeaf([string]$Value) {
    if ([string]::IsNullOrWhiteSpace($Value)) { throw 'pipe suffix is empty' }
    $leaf = $Value
    if ($leaf.StartsWith('\\.\pipe\')) { $leaf = $leaf.Substring(9) }
    elseif ($leaf.StartsWith('\\?\pipe\')) { $leaf = $leaf.Substring(9) }
    if ($leaf.StartsWith('maguro-harness-')) { return $leaf }
    return ('maguro-harness-' + $leaf)
}

function Send-Harness([string]$PipeLeaf, [string]$Body, [int]$TimeoutMs) {
    $client = New-Object System.IO.Pipes.NamedPipeClientStream '.', $PipeLeaf, ([System.IO.Pipes.PipeDirection]::InOut), ([System.IO.Pipes.PipeOptions]::None)
    try {
        $client.Connect($TimeoutMs)
        $payload = [System.Text.Encoding]::UTF8.GetBytes($Body.Trim() + "`n")
        $client.Write($payload, 0, $payload.Length)
        $client.Flush()
        $buf = New-Object System.Collections.Generic.List[byte]
        $one = New-Object byte[] 1
        while ($true) {
            $wait = $client.BeginRead($one, 0, 1, $null, $null)
            if (-not $wait.AsyncWaitHandle.WaitOne($TimeoutMs)) { throw 'timed out waiting for a reply' }
            $n = $client.EndRead($wait)
            if ($n -le 0) { break }
            if ($one[0] -eq 10) { break }
            if ($one[0] -ne 13) { [void]$buf.Add($one[0]) }
            if ($buf.Count -gt 4000000) { throw 'reply is too long' }
        }
        if ($buf.Count -eq 0) { throw 'empty reply' }
        return [System.Text.Encoding]::UTF8.GetString($buf.ToArray())
    } finally {
        $client.Dispose()
    }
}

function Convert-Command([string]$CommandName, [string]$RawJson, [string]$ShotPath, [int]$TimeoutSec) {
    if (-not [string]::IsNullOrWhiteSpace($RawJson)) { return $RawJson.Trim() }
    $body = @{ v = 1; cmd = $CommandName }
    if ($CommandName -like 'view *') {
        $body.cmd = 'view'
        $body.mode = $CommandName.Substring(5).Trim()
    }
    if ($CommandName -like 'group *') {
        $body.cmd = 'group'
        $body.key = $CommandName.Substring(6).Trim()
    }
    if ($CommandName -like 'toggle-group *') {
        $body.cmd = 'toggle-group'
        $body.id = $CommandName.Substring(13).Trim()
    }
    if ($CommandName -like 'open *') {
        $body.cmd = 'open'
        $body.index = [int]$CommandName.Substring(5).Trim()
    }
    if ($CommandName -eq 'copy' -or $CommandName -eq 'cut' -or $CommandName -eq 'paste') {
        $body.cmd = $CommandName
    }
    if ($CommandName -like 'delete*') {
        $parts = @($CommandName.Split(' ', [System.StringSplitOptions]::RemoveEmptyEntries))
        $body.cmd = 'delete'
        $body.shift = $parts -contains 'shift'
    }
    if ($CommandName -like 'key *') {
        $parts = @($CommandName.Split(' ', [System.StringSplitOptions]::RemoveEmptyEntries))
        if ($parts.Count -lt 2) { throw 'key needs a virtual-key code' }
        $body.cmd = 'key'
        $body.vk = [int]$parts[1]
        $body.shift = $parts -contains 'shift'
        $body.ctrl = $parts -contains 'ctrl'
        $body.alt = $parts -contains 'alt'
        $body.target = 'list'
    }
    if ($CommandName -like 'char *') {
        $body.cmd = 'char'
        $body.text = $CommandName.Substring(5)
    }
    if ($CommandName -like 'menu*') {
        $parts = @($CommandName.Split(' ', [System.StringSplitOptions]::RemoveEmptyEntries))
        $body.cmd = 'menu'
        $body.shift = $parts -contains 'shift'
        $body.kbd = $parts -contains 'kbd'
        $body.bg = $parts -contains 'bg'
        $itemAt = [array]::IndexOf($parts, 'item')
        if ($itemAt -ge 0 -and ($itemAt + 1) -lt $parts.Count) {
            $body.index = [int]$parts[$itemAt + 1]
        }
        if (-not [string]::IsNullOrWhiteSpace($ShotPath)) { $body.shot = $ShotPath }
    }
    if ($CommandName -like 'click *') {
        $parts = @($CommandName.Split(' ', [System.StringSplitOptions]::RemoveEmptyEntries))
        $body.cmd = 'click'
        $body.index = [int]$parts[1]
        $body.ctrl = $parts -contains 'ctrl'
        $body.shift = $parts -contains 'shift'
    }
    if ($CommandName -like 'band *') {
        $parts = @($CommandName.Split(' ', [System.StringSplitOptions]::RemoveEmptyEntries))
        if ($parts.Count -lt 5) { throw 'band needs x1 y1 x2 y2' }
        $body.cmd = 'band'
        $body.x1 = [int]$parts[1]
        $body.y1 = [int]$parts[2]
        $body.x2 = [int]$parts[3]
        $body.y2 = [int]$parts[4]
        $body.ctrl = $parts -contains 'ctrl'
    }
    if ($CommandName -eq 'rename' -or $CommandName -eq 'new-folder' -or $CommandName -eq 'new-file') { $body.cmd = $CommandName }
    if ($CommandName -like 'ime *') {
        $body.cmd = 'ime'
        $body.text = $CommandName.Substring(4)
    }
    if ($CommandName -eq 'select-all') { $body.cmd = 'select-all' }
    if ($CommandName -eq 'clear') { $body.cmd = 'clear' }
    if ($CommandName -eq 'shot') {
        if ([string]::IsNullOrWhiteSpace($ShotPath)) { throw '-Shot is required with -Command shot' }
        $body.path = $ShotPath
        $body.target = 'main'
    } elseif ($CommandName -eq 'wait' -or $CommandName -eq 'wait-quiet') {
        $body.timeout_ms = [Math]::Max(1, $TimeoutSec) * 1000
    }
    return ($body | ConvertTo-Json -Compress -Depth 5)
}

function Acquire-GuiLock {
    $deadline = (Get-Date).AddMinutes(40)
    while ($true) {
        try {
            $fs = [System.IO.File]::Open($script:LockPath, 'CreateNew', 'Write', 'None')
            $bytes = [System.Text.Encoding]::ASCII.GetBytes("$PID`n")
            $fs.Write($bytes, 0, $bytes.Length)
            $fs.Flush()
            $script:Lock = $fs
            Write-Line 'acquired GUI.lock'
            return
        } catch {
            if ((Get-Date) -ge $deadline) { throw "GUI.lock still held after 40 minutes ($($script:LockPath))" }
            Write-Line 'GUI.lock busy, retry in 20 s'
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
    Write-Line 'released GUI.lock'
}

function Backup-Settings {
    $json = Join-Path $env:APPDATA 'Maguro\maguro.json'
    if (-not (Test-Path -LiteralPath $json)) { throw "missing $json" }
    $script:SettingsPath = $json
    $script:Backup = Join-Path $env:TEMP ("maguro-json-" + [guid]::NewGuid().ToString('n') + '.json')
    Copy-Item -LiteralPath $json -Destination $script:Backup -Force
    $hash = (Get-FileHash -Algorithm SHA256 -LiteralPath $json).Hash
    $copy = (Get-FileHash -Algorithm SHA256 -LiteralPath $script:Backup).Hash
    if ($hash -ne $copy) { throw 'settings backup hash does not match' }
    Write-Line ("settings sha256 {0}" -f $hash)
}

function Restore-SettingsIfNeeded {
    if (-not $script:SettingsPath) { return }
    if (-not (Test-Path -LiteralPath $script:SettingsPath)) { return }
    $hash = (Get-FileHash -Algorithm SHA256 -LiteralPath $script:SettingsPath).Hash
    if ($hash -eq $script:ExpectedHash) {
        Write-Line 'APPDATA maguro.json hash unchanged'
        return
    }
    Write-Line ("APPDATA maguro.json hash is {0}; restoring" -f $hash)
    if ($script:Backup -and (Test-Path -LiteralPath $script:Backup)) {
        Copy-Item -LiteralPath $script:Backup -Destination $script:SettingsPath -Force
    }
}

if (-not ([System.Management.Automation.PSTypeName]'ListHarnessClose').Type) {
    Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using System.Text;
public static class ListHarnessClose {
  public const uint WM_CLOSE = 0x0010;
  public delegate bool EnumProc(IntPtr h, IntPtr l);
  [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc cb, IntPtr l);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr h, uint msg, IntPtr w, IntPtr l);
  public static void ClosePid(uint pid) {
    EnumWindows((h, l) => {
      uint p;
      GetWindowThreadProcessId(h, out p);
      if (p == pid) PostMessage(h, WM_CLOSE, IntPtr.Zero, IntPtr.Zero);
      return true;
    }, IntPtr.Zero);
  }
}
'@
}

function Get-ChildIds([int]$Root) {
    $found = New-Object System.Collections.Generic.List[int]
    $queue = New-Object System.Collections.Generic.Queue[int]
    $queue.Enqueue($Root)
    while ($queue.Count -gt 0) {
        $id = $queue.Dequeue()
        $kids = @(Get-CimInstance Win32_Process -Filter "ParentProcessId=$id" -ErrorAction SilentlyContinue)
        foreach ($kid in $kids) {
            $child = [int]$kid.ProcessId
            if (-not $found.Contains($child)) {
                $found.Add($child)
                $queue.Enqueue($child)
            }
        }
    }
    return ,@($found.ToArray())
}

function Stop-One([int]$ProcessId) {
    if ($ProcessId -le 0) { return }
    Stop-Process -Id $ProcessId -Force -ErrorAction SilentlyContinue
}

function Close-Launched {
    $proc = $script:Launched
    if ($null -eq $proc) { return }
    $script:Launched = $null
    $root = 0
    try { $root = [int]$proc.Id } catch { return }
    $alive = $true
    try { $alive = -not $proc.HasExited } catch { $alive = $false }
    if (-not $alive) { return }
    $kids = @()
    foreach ($id in @(Get-ChildIds $root)) {
        if ($id -is [int] -and $id -gt 0) { $kids += $id }
    }
    try { [ListHarnessClose]::ClosePid([uint32]$root) } catch { }
    $exited = $false
    try { $exited = $proc.WaitForExit(8000) } catch { $exited = $true }
    if (-not $exited) {
        foreach ($id in $kids) { Stop-One $id }
        Stop-One $root
        try { [void]$proc.WaitForExit(4000) } catch { }
    }
}

function Write-PortableJson([string]$Dir, [string]$Path, [bool]$Native) {
    $fp = $Path.Replace('\', '\\')
    $flag = 'false'
    if ($Native) { $flag = 'true' }
    $json = @"
{
  "version": 1,
  "native_list": $flag,
  "window": { "left": 40, "top": 40, "right": 1280, "bottom": 860, "maximized": false },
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
    $utf8 = New-Object System.Text.UTF8Encoding $false
    [System.IO.File]::WriteAllText((Join-Path $Dir 'maguro.json'), $json.Trim() + "`n", $utf8)
    [System.IO.File]::WriteAllText((Join-Path $Dir 'portable.txt'), "portable`n", $utf8)
}

function Start-Portable([string]$Exe, [string]$Work, [string]$Suffix, [bool]$WithChannel) {
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $Exe
    $psi.WorkingDirectory = $Work
    $psi.UseShellExecute = $false
    if ($WithChannel) { $psi.EnvironmentVariables['MAGURO_HARNESS'] = $Suffix }
    else { [void]$psi.EnvironmentVariables.Remove('MAGURO_HARNESS') }
    $psi.EnvironmentVariables['MAGURO_SKIP_FOLDERAPP_REPAIR'] = '1'
    $proc = [System.Diagnostics.Process]::Start($psi)
    if ($null -eq $proc) { throw "failed to start $Exe" }
    $script:Launched = $proc
    return $proc
}

$ownsProcess = -not $NoLaunch -and -not [string]::IsNullOrWhiteSpace($MaguroExe)
if ([string]::IsNullOrWhiteSpace($Pipe)) {
    $Pipe = 'case-' + $PID
}
$leaf = Get-PipeLeaf $Pipe

try {
    if ($ownsProcess) {
        if ([string]::IsNullOrWhiteSpace($Folder)) { throw '-Folder is required when launching Maguro' }
        if (-not (Test-Path -LiteralPath $MaguroExe)) { throw "missing $MaguroExe" }
        Acquire-GuiLock
        Backup-Settings
        $work = Split-Path -Parent $MaguroExe
        Write-PortableJson $work $Folder ([bool]$NativeList)
        Start-Portable $MaguroExe $work $Pipe (-not $NoChannel) | Out-Null
        if ($NoChannel) {
            Start-Sleep -Seconds 2
            if ($script:Launched.HasExited) { throw 'Maguro exited during the channel-off check' }
            $refused = $false
            try {
                $null = Send-Harness $leaf '{"v":1,"cmd":"ready"}' 2000
            } catch {
                $refused = $true
                Write-Line ("channel off: connect refused ({0})" -f $_.Exception.Message)
            }
            if (-not $refused) { throw 'the pipe answered while MAGURO_HARNESS was unset' }
            return
        }
        $deadline = (Get-Date).AddSeconds(20)
        $connected = $false
        while ((Get-Date) -lt $deadline) {
            try {
                $ping = Send-Harness $leaf '{"v":1,"cmd":"ready"}' 2000
                Write-Line $ping
                $connected = $true
                break
            } catch {
                if ($script:Launched.HasExited) { throw 'Maguro exited before the channel answered' }
                Start-Sleep -Milliseconds 200
            }
        }
        if (-not $connected) { throw 'the channel did not answer' }
    }

    if ($WaitReady -or $Command -eq 'wait') {
        $waitBody = (@{ v = 1; cmd = 'wait'; timeout_ms = [Math]::Max(1, $TimeoutSec) * 1000 } | ConvertTo-Json -Compress)
        $waitReply = Send-Harness $leaf $waitBody (($TimeoutSec + 5) * 1000)
        Write-Line $waitReply
    }

    if ($Command -ne 'wait' -or -not [string]::IsNullOrWhiteSpace($Json)) {
        $body = Convert-Command $Command $Json $Shot $TimeoutSec
        $reply = Send-Harness $leaf $body (($TimeoutSec + 5) * 1000)
        Write-Line $reply
    }

    if (-not [string]::IsNullOrWhiteSpace($Shot) -and $Command -ne 'shot' -and $Command -notlike 'menu*') {
        $shotBody = (@{ v = 1; cmd = 'shot'; path = $Shot; target = 'main' } | ConvertTo-Json -Compress)
        $shotReply = Send-Harness $leaf $shotBody (($TimeoutSec + 5) * 1000)
        Write-Line $shotReply
    }

    if ($IdleCheck) {
        $before = Send-Harness $leaf '{"v":1,"cmd":"counters"}' 5000
        Write-Line $before
        $reset = Send-Harness $leaf '{"v":1,"cmd":"counters_reset"}' 5000
        Write-Line $reset
        Start-Sleep -Seconds 5
        $after = Send-Harness $leaf '{"v":1,"cmd":"counters"}' 5000
        Write-Line $after
    }
} finally {
    if ($ownsProcess) {
        try { Close-Launched } catch { Write-Line $_.Exception.Message }
        try { Restore-SettingsIfNeeded } catch { Write-Line $_.Exception.Message }
        Release-GuiLock
    }
}
