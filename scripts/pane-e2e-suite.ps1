# pane-e2e-suite.ps1 - one command that exercises Maguro's folder pane.
#
# Usage (from the repo root, or with absolute paths):
#   powershell -NoProfile -ExecutionPolicy Bypass -File scripts\pane-e2e-suite.ps1 -ExePath C:\path\to\maguro.exe
#   powershell -NoProfile -ExecutionPolicy Bypass -File scripts\pane-e2e-suite.ps1 -ExePath .\build\maguro.exe -Mode explorer -Theme light
#   powershell -NoProfile -ExecutionPolicy Bypass -File scripts\pane-e2e-suite.ps1 -ExePath .\maguro.exe -Mode native -Theme both -OutDir C:\temp\pane-e2e -KeepArtifacts
#
# -Mode both|explorer|native   default both
#     explorer = Windows Standard Explorer mode (native_list = false, hosted Shell list)
#     native   = beta Native File List mode (native_list = true)
# -Theme both|light|dark       default both
# -OutDir <dir>                summary.json, report.md, and screenshots (default: a temp folder)
# -KeepArtifacts               leave the isolated portable copies and sandbox folders
#
# The suite copies the given exe into a temp folder with portable.txt and a
# fresh maguro.json. It never writes %APPDATA%\Maguro\maguro.json, grids.ini,
# or %APPDATA%\grids, and it never talks to a Maguro that was already running.
# SHA-256 of %APPDATA%\Maguro\maguro.json is recorded before and after; a
# change fails the suite. All keys and clicks go through the MAGURO_HARNESS
# named pipe of the portable process this script started. There is no
# SendKeys and no global SendInput. Context menus are opened, inspected, and
# dismissed with Esc; menu items are never invoked.
#
# Exit code 0 only when every required test passed.

[CmdletBinding()]
param(
    [string]$ExePath = '',
    [ValidateSet('both', 'explorer', 'native')]
    [string]$Mode = 'both',
    [ValidateSet('both', 'light', 'dark')]
    [string]$Theme = 'both',
    [string]$OutDir = '',
    [switch]$KeepArtifacts
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 2

$script:Started = Get-Date
$script:Results = New-Object System.Collections.Generic.List[object]
$script:Launched = New-Object System.Collections.Generic.List[object]
$script:TempRoots = New-Object System.Collections.Generic.List[string]
$script:PrePids = @()
$script:AppDataJson = Join-Path $env:APPDATA 'Maguro\maguro.json'
$script:AppDataHashBefore = $null
$script:Failed = $false

function Write-Line([string]$Message) {
    Write-Host $Message
}

function Get-Prop($Object, [string]$Name) {
    if ($null -eq $Object) { return $null }
    $prop = $Object.PSObject.Properties[$Name]
    if ($null -eq $prop) { return $null }
    return $prop.Value
}

function Get-FileSha256([string]$Path) {
    if (-not (Test-Path -LiteralPath $Path)) { return $null }
    return (Get-FileHash -Algorithm SHA256 -LiteralPath $Path).Hash
}

function Get-MaguroPids {
    @(Get-Process -Name 'maguro' -ErrorAction SilentlyContinue | ForEach-Object { [int]$_.Id })
}

function Resolve-Exe([string]$Path) {
    if (-not [string]::IsNullOrWhiteSpace($Path)) {
        if (-not (Test-Path -LiteralPath $Path)) { throw "missing exe: $Path" }
        return (Resolve-Path -LiteralPath $Path).Path
    }
    $candidates = @(
        (Join-Path (Get-Location) 'maguro.exe'),
        (Join-Path (Get-Location) 'build\maguro.exe'),
        (Join-Path (Get-Location) 'target\release\maguro.exe')
    )
    foreach ($candidate in $candidates) {
        if (Test-Path -LiteralPath $candidate) { return (Resolve-Path -LiteralPath $candidate).Path }
    }
    throw 'pass -ExePath with the maguro.exe to test'
}

function Get-PipeLeaf([string]$Suffix) {
    return ('maguro-harness-' + $Suffix)
}

function Send-Harness([string]$PipeLeaf, [hashtable]$Body, [int]$TimeoutMs = 20000) {
    $json = ($Body + @{ v = 1 } | ConvertTo-Json -Compress -Depth 8)
    $client = New-Object System.IO.Pipes.NamedPipeClientStream '.', $PipeLeaf, ([System.IO.Pipes.PipeDirection]::InOut), ([System.IO.Pipes.PipeOptions]::None)
    try {
        $client.Connect($TimeoutMs)
        $payload = [System.Text.Encoding]::UTF8.GetBytes($json.Trim() + "`n")
        $client.Write($payload, 0, $payload.Length)
        $client.Flush()
        $buf = New-Object System.Collections.Generic.List[byte]
        $one = New-Object byte[] 1
        while ($true) {
            $wait = $client.BeginRead($one, 0, 1, $null, $null)
            if (-not $wait.AsyncWaitHandle.WaitOne($TimeoutMs)) { throw "timed out waiting for $($Body.cmd)" }
            $n = $client.EndRead($wait)
            if ($n -le 0) { break }
            if ($one[0] -eq 10) { break }
            if ($one[0] -ne 13) { [void]$buf.Add($one[0]) }
            if ($buf.Count -gt 4000000) { throw 'reply is too long' }
        }
        if ($buf.Count -eq 0) { throw "empty reply for $($Body.cmd)" }
        $text = [System.Text.Encoding]::UTF8.GetString($buf.ToArray())
        return ($text | ConvertFrom-Json)
    } finally {
        $client.Dispose()
    }
}

function Invoke-H([string]$Pipe, [hashtable]$Body, [int]$TimeoutMs = 20000) {
    $reply = Send-Harness $Pipe $Body $TimeoutMs
    if (-not $reply.ok) {
        $err = $reply.error
        if ([string]::IsNullOrWhiteSpace($err)) { $err = 'harness command failed' }
        throw $err
    }
    return $reply
}

function Wait-Ready([string]$Pipe, [int]$TimeoutSec = 25) {
    $deadline = (Get-Date).AddSeconds($TimeoutSec)
    $last = $null
    while ((Get-Date) -lt $deadline) {
        try {
            $last = Send-Harness $Pipe @{ cmd = 'wait'; timeout_ms = 2000 } 8000
            if ($last.ok -and $last.ready) { return $last }
        } catch {
            Start-Sleep -Milliseconds 200
        }
        Start-Sleep -Milliseconds 150
    }
    throw 'the folder list did not become ready'
}

function Get-State([string]$Pipe) {
    return (Invoke-H $Pipe @{ cmd = 'state' })
}

function Wait-RenameOpen([string]$Pipe, [int]$Tries = 25) {
    for ($n = 0; $n -lt $Tries; $n++) {
        Start-Sleep -Milliseconds 120
        $edit = Invoke-H $Pipe @{ cmd = 'rename-hwnd' }
        if ($edit.open) { return $true }
        if ($n -eq 10) { try { [void](Invoke-H $Pipe @{ cmd = 'rename' }) } catch { } }
    }
    return $false
}

function Wait-RenameClosed([string]$Pipe, [int]$Tries = 25) {
    for ($n = 0; $n -lt $Tries; $n++) {
        $edit = Invoke-H $Pipe @{ cmd = 'rename-hwnd' }
        if (-not $edit.open) { return $true }
        Start-Sleep -Milliseconds 120
    }
    return $false
}

function Close-Rename([string]$Pipe) {
    try {
        $edit = Invoke-H $Pipe @{ cmd = 'rename-hwnd' }
        if ($edit.open) {
            try { [void](Invoke-H $Pipe @{ cmd = 'rename-cancel' }) } catch { }
        }
    } catch { }
    if (-not (Wait-RenameClosed $Pipe 10)) {
        try { [void](Invoke-H $Pipe @{ cmd = 'focus-list' }) } catch { }
        try { [void](Invoke-H $Pipe @{ cmd = 'key'; vk = 27; target = 'list' }) } catch { }
        [void](Wait-RenameClosed $Pipe)
    }
}

function Get-Info([string]$Pipe) {
    return (Invoke-H $Pipe @{ cmd = 'info' })
}

function Get-Folder([string]$Pipe) {
    return (Invoke-H $Pipe @{ cmd = 'folder' })
}

function Read-Scroll($State) {
    $pos = 0
    $y = 0
    $pct = 0
    $top = 0
    $focus = ''
    if ($null -ne (Get-Prop $State 'scroll_pos')) { $pos = [int]$State.scroll_pos }
    if ($null -ne (Get-Prop $State 'item0_y')) { $y = [int]$State.item0_y }
    if ($null -ne (Get-Prop $State 'scroll_percent')) { $pct = [int][double]$State.scroll_percent }
    if ($null -ne (Get-Prop $State 'top')) { $top = [int]$State.top }
    if ($null -ne (Get-Prop $State 'focus_name')) { $focus = [string]$State.focus_name }
    elseif ($null -ne (Get-Prop $State 'focus')) { $focus = [string]$State.focus }
    return [pscustomobject]@{ pos = $pos; y = $y; pct = $pct; top = $top; focus = $focus }
}

function Find-RowIndex($State, [string]$Name) {
    $rows = @($State.rows)
    for ($i = 0; $i -lt $rows.Count; $i++) {
        $row = $rows[$i]
        if ($row.name -and ($row.name -eq $Name -or $row.name -like "$Name*")) { return [int]$row.index }
    }
    $visible = $null
    return -1
}

function Go-Sandbox([string]$Pipe, [string]$Folder) {
    try { [void](Invoke-H $Pipe @{ cmd = 'dismiss-confirm' }) } catch { }
    [void](Invoke-H $Pipe @{ cmd = 'navigate'; path = $Folder })
    [void](Wait-Ready $Pipe)
    Start-Sleep -Milliseconds 200
}

function Reset-ListTop([string]$Pipe) {
    try { [void](Invoke-H $Pipe @{ cmd = 'focus-list' }) } catch { }
    try { [void](Invoke-H $Pipe @{ cmd = 'key'; vk = 36; target = 'list' }) } catch { }
    try { [void](Invoke-H $Pipe @{ cmd = 'scroll'; index = 0 }) } catch { }
    Start-Sleep -Milliseconds 200
}

function Find-RowIndexFresh([string]$Pipe, [string]$Name) {
    Reset-ListTop $Pipe
    $state = Get-State $Pipe
    $idx = Find-RowIndex $state $Name
    if ($idx -ge 0) {
        try { [void](Invoke-H $Pipe @{ cmd = 'scroll'; name = $Name }) } catch { }
        try { [void](Invoke-H $Pipe @{ cmd = 'focus'; name = $Name }) } catch { }
        return $idx
    }
    $visible = Invoke-H $Pipe @{ cmd = 'visible' }
    foreach ($row in @($visible.rows)) {
        if ($row.name -and ($row.name -eq $Name -or $row.name -like "$Name*")) { return [int]$row.index }
    }
    try {
        [void](Invoke-H $Pipe @{ cmd = 'scroll'; name = $Name })
        $focused = Invoke-H $Pipe @{ cmd = 'focus'; name = $Name }
        if ($null -ne (Get-Prop $focused 'index')) { return [int]$focused.index }
    } catch { }
    throw "row not found: $Name"
}

function Save-Shot([string]$Pipe, [string]$Path) {
    $dir = Split-Path -Parent $Path
    if (-not (Test-Path -LiteralPath $dir)) { New-Item -ItemType Directory -Path $dir | Out-Null }
    [void](Invoke-H $Pipe @{ cmd = 'shot'; path = $Path; target = 'main' })
}

function Add-Result([string]$ModeName, [string]$ThemeName, [string]$Id, [string]$Status, [string]$Detail) {
    $script:Results.Add([pscustomobject]@{
        mode = $ModeName
        theme = $ThemeName
        id = $Id
        status = $Status
        detail = $Detail
    }) | Out-Null
    $mark = $Status.PadRight(4)
    Write-Line ("  [{0}] {1}/{2} {3} {4}" -f $mark, $ModeName, $ThemeName, $Id, $Detail)
    if ($Status -eq 'FAIL') { $script:Failed = $true }
}

function Invoke-Case([string]$ModeName, [string]$ThemeName, [string]$Id, [scriptblock]$Body) {
    try {
        $detail = & $Body
        if ($null -eq $detail) { $detail = '' }
        Add-Result $ModeName $ThemeName $Id 'PASS' ([string]$detail)
    } catch {
        Add-Result $ModeName $ThemeName $Id 'FAIL' $_.Exception.Message
    }
}

function Write-PortableJson([string]$Dir, [string]$Folder, [bool]$Native, [string]$ThemeName) {
    $fp = $Folder.Replace('\', '\\')
    $flag = if ($Native) { 'true' } else { 'false' }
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
  "theme": "$ThemeName",
  "ev_asked": true,
  "remote_asked": true,
  "ctx_win11_pack_migrated": true,
  "remember_folder_view": false,
  "confirm": false,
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

function New-Sandbox([string]$Root) {
    New-Item -ItemType Directory -Path $Root | Out-Null
    New-Item -ItemType Directory -Path (Join-Path $Root 'inbox') | Out-Null
    New-Item -ItemType Directory -Path (Join-Path $Root 'dest') | Out-Null
    New-Item -ItemType Directory -Path (Join-Path $Root 'folder-a') | Out-Null
    New-Item -ItemType Directory -Path (Join-Path $Root 'folder-b') | Out-Null
    $utf8 = New-Object System.Text.UTF8Encoding $false
    $files = @{
        'alpha.txt' = "alpha`n"
        'bravo.csv' = "name,qty`nbravo,1`n"
        'charlie.md' = "# charlie`n"
        'delta.json' = "{`"ok`":true}`n"
        'echo.jpg' = 'jpeg-placeholder'
        'rename-me.txt' = "rename`n"
        'copy-me.txt' = "copy`n"
        'cut-me.txt' = "cut`n"
        'delete-me.txt' = "delete`n"
        'zebra-type.txt' = "zebra`n"
        '한글이름.txt' = "korean`n"
        '日本語.txt' = "japanese`n"
    }
    foreach ($name in $files.Keys) {
        [System.IO.File]::WriteAllText((Join-Path $Root $name), $files[$name], $utf8)
    }
    1..48 | ForEach-Object {
        $n = '{0:d2}' -f $_
        [System.IO.File]::WriteAllText((Join-Path $Root "item-$n.txt"), "item $n`n", $utf8)
    }
    [System.IO.File]::WriteAllText((Join-Path $Root 'folder-a\nested.txt'), "nested`n", $utf8)
}

function Start-Portable([string]$Exe, [string]$Work, [string]$Suffix) {
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $Exe
    $psi.WorkingDirectory = $Work
    $psi.UseShellExecute = $false
    $psi.EnvironmentVariables['MAGURO_HARNESS'] = $Suffix
    $psi.EnvironmentVariables['MAGURO_SKIP_FOLDERAPP_REPAIR'] = '1'
    $proc = [System.Diagnostics.Process]::Start($psi)
    if ($null -eq $proc) { throw "failed to start $Exe" }
    $script:Launched.Add($proc) | Out-Null
    return $proc
}

if (-not ([System.Management.Automation.PSTypeName]'PaneE2EClose').Type) {
    Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class PaneE2EClose {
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

function Close-Launched {
    $ids = New-Object System.Collections.Generic.List[int]
    try {
        foreach ($proc in $script:Launched) {
            if ($null -eq $proc) { continue }
            try { [void]$ids.Add([int]$proc.Id) } catch { }
        }
    } catch { }
    try { $script:Launched.Clear() } catch {
        $script:Launched = New-Object System.Collections.Generic.List[object]
    }
    foreach ($root in $ids) {
        if ($root -le 0) { continue }
        if ($script:PrePids -contains $root) { continue }
        $alive = $true
        try {
            $live = Get-Process -Id $root -ErrorAction SilentlyContinue
            if ($null -eq $live) { $alive = $false }
        } catch { $alive = $false }
        if (-not $alive) { continue }
        try { [PaneE2EClose]::ClosePid([uint32]$root) } catch { }
        $deadline = (Get-Date).AddSeconds(8)
        while ((Get-Date) -lt $deadline) {
            $still = Get-Process -Id $root -ErrorAction SilentlyContinue
            if ($null -eq $still) { break }
            Start-Sleep -Milliseconds 200
        }
        if ($null -ne (Get-Process -Id $root -ErrorAction SilentlyContinue)) {
            try { Stop-Process -Id $root -Force -ErrorAction SilentlyContinue } catch { }
        }
        try { Wait-Process -Id $root -Timeout 5 -ErrorAction SilentlyContinue } catch { }
    }
}

function Connect-Pipe([string]$Leaf, $Proc) {
    $deadline = (Get-Date).AddSeconds(25)
    while ((Get-Date) -lt $deadline) {
        try {
            $ping = Send-Harness $Leaf @{ cmd = 'ready' } 2000
            if ($ping.ok) { return }
        } catch {
            if ($Proc.HasExited) { throw 'Maguro exited before the channel answered' }
            Start-Sleep -Milliseconds 200
        }
    }
    throw 'the harness pipe did not answer'
}

function Test-FoldersFirst($State) {
    $rows = @($State.rows)
    $seenFile = $false
    foreach ($row in $rows) {
        if ($row.kind -and $row.kind -ne 'item') { continue }
        $folder = $false
        if ($row.PSObject.Properties.Name -contains 'folder') { $folder = [bool]$row.folder }
        if ($folder) {
            if ($seenFile) { return $false }
        } else {
            $seenFile = $true
        }
    }
    return $true
}

function Invoke-ModeTheme([string]$SourceExe, [string]$ModeName, [string]$ThemeName, [string]$OutRoot) {
    $native = $ModeName -eq 'native'
    $stamp = [guid]::NewGuid().ToString('n').Substring(0, 10)
    $work = Join-Path $env:TEMP ("maguro-pane-e2e-" + $ModeName + '-' + $ThemeName + '-' + $stamp)
    $sandbox = Join-Path $work 'sandbox'
    $run = Join-Path $work 'run'
    New-Item -ItemType Directory -Path $run | Out-Null
    New-Sandbox $sandbox
    $script:TempRoots.Add($work) | Out-Null
    Copy-Item -LiteralPath $SourceExe -Destination (Join-Path $run 'maguro.exe') -Force
    Write-PortableJson $run $sandbox $native $ThemeName
    $suffix = 'e2e-' + $stamp
    $leaf = Get-PipeLeaf $suffix
    $shotDir = Join-Path $OutRoot ("shots\" + $ModeName + '\' + $ThemeName)
    New-Item -ItemType Directory -Path $shotDir -Force | Out-Null
    $proc = Start-Portable (Join-Path $run 'maguro.exe') $run $suffix
    Connect-Pipe $leaf $proc
    [void](Wait-Ready $leaf)
    [void](Invoke-H $leaf @{ cmd = 'navigate'; path = $sandbox })
    Start-Sleep -Milliseconds 400
    [void](Wait-Ready $leaf)
    $info = Get-Info $leaf
    if ($native -and $info.kind -ne 'native') { throw "expected native list, got $($info.kind)" }
    if (-not $native -and $info.kind -ne 'explorer') { throw "expected explorer list, got $($info.kind)" }
    if ($info.theme -ne $ThemeName) {
        [void](Invoke-H $leaf @{ cmd = 'theme'; name = $ThemeName })
        Start-Sleep -Milliseconds 300
        $info = Get-Info $leaf
    }

    Invoke-Case $ModeName $ThemeName 'ui.details' {
        [void](Invoke-H $leaf @{ cmd = 'view'; mode = 'details' })
        Start-Sleep -Milliseconds 250
        $info = Get-Info $leaf
        $state = Get-State $leaf
        if ((Get-Prop $info 'view') -ne 'details' -and (Get-Prop $state 'view') -ne 'details') { throw "view is $((Get-Prop $info 'view'))/$((Get-Prop $state 'view'))" }
        $header = $false
        if ((Get-Prop $info 'header') -eq $true) { $header = $true }
        if ((Get-Prop $state 'header') -eq $true) { $header = $true }
        $hh = Get-Prop $info 'header_height'
        if ($null -ne $hh -and [int]$hh -gt 0) { $header = $true }
        if (-not $header) { throw 'Details view has no column header' }
        Save-Shot $leaf (Join-Path $shotDir 'details.png')
        "header ok, view details"
    }

    foreach ($viewName in @('list', 'tiles', 'medium', 'large', 'extra')) {
        $vn = $viewName
        Invoke-Case $ModeName $ThemeName "ui.view.$vn" {
            [void](Invoke-H $leaf @{ cmd = 'view'; mode = $vn })
            Start-Sleep -Milliseconds 300
            $info = Get-Info $leaf
            $state = Get-State $leaf
            $got = [string](Get-Prop $info 'view')
            if ([string]::IsNullOrWhiteSpace($got)) { $got = [string](Get-Prop $state 'view') }
            if ($got -ne $vn) { throw "view is $got" }
            $headerH = 0
            $hh = Get-Prop $info 'header_height'
            if ($null -ne $hh) { $headerH = [int]$hh }
            $headerOn = Get-Prop $info 'header'
            if ($vn -ne 'details' -and $headerH -gt 0 -and $headerOn -eq $true) {
                throw "$vn still shows a column header"
            }
            Save-Shot $leaf (Join-Path $shotDir "$vn.png")
            "view $got"
        }
    }

    Invoke-Case $ModeName $ThemeName 'ui.theme' {
        $info = Get-Info $leaf
        if ($info.theme -ne $ThemeName) { throw "theme is $($info.theme)" }
        Save-Shot $leaf (Join-Path $shotDir "theme-$ThemeName.png")
        "theme $($info.theme)"
    }

    Invoke-Case $ModeName $ThemeName 'ui.status' {
        [void](Invoke-H $leaf @{ cmd = 'view'; mode = 'details' })
        $idx = Find-RowIndexFresh $leaf 'alpha.txt'
        [void](Invoke-H $leaf @{ cmd = 'click'; index = $idx })
        $status = Invoke-H $leaf @{ cmd = 'status' }
        $state = Get-State $leaf
        if ([int]$state.selected -lt 1) { throw 'status selection count is 0' }
        if ([string]::IsNullOrWhiteSpace([string]$status.status)) { throw 'status bar text is empty' }
        "selected $($state.selected); $($status.status)"
    }

    Invoke-Case $ModeName $ThemeName 'ui.chrome.nav' {
        $chrome = Invoke-H $leaf @{ cmd = 'chrome' }
        if ([string]::IsNullOrWhiteSpace([string]$chrome.path)) { throw 'address path is empty' }
        if ($chrome.path -notlike "*sandbox*") { throw "path is $($chrome.path)" }
        [void](Invoke-H $leaf @{ cmd = 'nav-up' })
        Start-Sleep -Milliseconds 300
        [void](Wait-Ready $leaf)
        $up = Get-Folder $leaf
        if ($up.path -eq $sandbox) { throw 'Up did not leave the sandbox' }
        [void](Invoke-H $leaf @{ cmd = 'nav-back' })
        Start-Sleep -Milliseconds 300
        [void](Wait-Ready $leaf)
        $back = Get-Folder $leaf
        if ($back.path -ne $sandbox -and $back.path -notlike "*sandbox") { throw "Back landed on $($back.path)" }
        [void](Invoke-H $leaf @{ cmd = 'navigate'; path = $sandbox })
        [void](Wait-Ready $leaf)
        "path $($chrome.path)"
    }

    Invoke-Case $ModeName $ThemeName 'ui.filter' {
        try {
            [void](Invoke-H $leaf @{ cmd = 'filter'; text = 'alpha' })
            $ok = $false
            for ($n = 0; $n -lt 20; $n++) {
                Start-Sleep -Milliseconds 200
                $state = Get-State $leaf
                $names = @($state.rows | ForEach-Object { $_.name })
                $hit = $names | Where-Object { $_ -like 'alpha*' }
                $other = $names | Where-Object { $_ -like 'bravo*' }
                if ($hit -and -not $other) { $ok = $true; break }
            }
            if (-not $ok) { throw 'filter still shows bravo.csv' }
            'filter alpha then clear'
        } finally {
            try { [void](Invoke-H $leaf @{ cmd = 'filter'; text = '' }) } catch { }
            for ($n = 0; $n -lt 15; $n++) {
                Start-Sleep -Milliseconds 200
                try {
                    $state = Get-State $leaf
                    $names = @($state.rows | ForEach-Object { $_.name })
                    if ($names | Where-Object { $_ -like 'bravo*' }) { break }
                } catch { }
            }
        }
    }

    Invoke-Case $ModeName $ThemeName 'ui.sort.name' {
        [void](Invoke-H $leaf @{ cmd = 'view'; mode = 'details' })
        [void](Invoke-H $leaf @{ cmd = 'sort'; id = 'name'; dir = 'asc' })
        Start-Sleep -Milliseconds 250
        $state = Get-State $leaf
        if (-not (Test-FoldersFirst $state)) { throw 'folders-first order was lost after name sort' }
        if ($state.sort -and $state.sort -ne 'name') { throw "sort is $($state.sort)" }
        'sorted by name, folders first'
    }

    Invoke-Case $ModeName $ThemeName 'ui.sort.date' {
        [void](Invoke-H $leaf @{ cmd = 'sort'; id = 'date'; dir = 'desc' })
        Start-Sleep -Milliseconds 250
        $state = Get-State $leaf
        if ($state.sort -and $state.sort -ne 'date') { throw "sort is $($state.sort)" }
        'sorted by date'
    }

    Invoke-Case $ModeName $ThemeName 'ui.sort.size' {
        [void](Invoke-H $leaf @{ cmd = 'sort'; id = 'size'; dir = 'asc' })
        Start-Sleep -Milliseconds 250
        $state = Get-State $leaf
        if ($state.sort -and $state.sort -ne 'size') { throw "sort is $($state.sort)" }
        [void](Invoke-H $leaf @{ cmd = 'sort'; id = 'name'; dir = 'asc' })
        'sorted by size'
    }

    Invoke-Case $ModeName $ThemeName 'ui.group' {
        [void](Invoke-H $leaf @{ cmd = 'view'; mode = 'details' })
        [void](Invoke-H $leaf @{ cmd = 'group'; key = 'name' })
        Start-Sleep -Milliseconds 400
        $state = Get-State $leaf
        if ($state.group -and $state.group -eq 'none') { throw 'group by name did not stick' }
        $gid = '0'
        if ($state.groups -and @($state.groups).Count -gt 0) {
            $gid = [string](@($state.groups)[0].id)
        }
        try {
            [void](Invoke-H $leaf @{ cmd = 'toggle-group'; id = $gid })
            Start-Sleep -Milliseconds 250
            [void](Invoke-H $leaf @{ cmd = 'toggle-group'; id = $gid })
        } catch {
            throw "group collapse/expand failed: $($_.Exception.Message)"
        }
        [void](Invoke-H $leaf @{ cmd = 'group'; key = 'none' })
        Start-Sleep -Milliseconds 300
        $state = Get-State $leaf
        if (-not (Test-FoldersFirst $state)) { throw 'folders-first order was not restored after clearing Group by' }
        Save-Shot $leaf (Join-Path $shotDir 'group.png')
        'grouped, collapsed, restored'
    }

    Invoke-Case $ModeName $ThemeName 'mouse.click' {
        [void](Invoke-H $leaf @{ cmd = 'view'; mode = 'details' })
        $idx = Find-RowIndexFresh $leaf 'bravo.csv'
        $state = Invoke-H $leaf @{ cmd = 'click'; index = $idx }
        if ([int]$state.selected -lt 1) { throw 'single click selected nothing' }
        'single click selected bravo.csv'
    }

    Invoke-Case $ModeName $ThemeName 'mouse.ctrl-click' {
        $a = Find-RowIndexFresh $leaf 'alpha.txt'
        $b = Find-RowIndexFresh $leaf 'charlie.md'
        [void](Invoke-H $leaf @{ cmd = 'click'; index = $a })
        $state = Invoke-H $leaf @{ cmd = 'click'; index = $b; ctrl = $true }
        if ([int]$state.selected -lt 2) { throw "ctrl-click selected $($state.selected)" }
        "ctrl-click selected $($state.selected)"
    }

    Invoke-Case $ModeName $ThemeName 'mouse.shift-click' {
        $a = Find-RowIndexFresh $leaf 'alpha.txt'
        $b = Find-RowIndexFresh $leaf 'delta.json'
        [void](Invoke-H $leaf @{ cmd = 'click'; index = $a })
        $anchor = Get-State $leaf
        if ([int]$anchor.selected -lt 1) { throw 'shift-click anchor was not selected' }
        Start-Sleep -Milliseconds 150
        $state = Invoke-H $leaf @{ cmd = 'click'; index = $b; shift = $true }
        if ([int]$state.selected -lt 2) { throw "shift-click selected $($state.selected)" }
        "shift-click selected $($state.selected)"
    }

    Invoke-Case $ModeName $ThemeName 'mouse.dblclick-folder' {
        $idx = Find-RowIndexFresh $leaf 'folder-a'
        [void](Invoke-H $leaf @{ cmd = 'dblclick'; index = $idx })
        Start-Sleep -Milliseconds 400
        [void](Wait-Ready $leaf)
        $folder = Get-Folder $leaf
        if ($folder.path -notlike '*folder-a*') { throw "double-click opened $($folder.path)" }
        [void](Invoke-H $leaf @{ cmd = 'nav-up' })
        Start-Sleep -Milliseconds 300
        [void](Wait-Ready $leaf)
        [void](Invoke-H $leaf @{ cmd = 'navigate'; path = $sandbox })
        [void](Wait-Ready $leaf)
        'opened folder-a and went back'
    }

    Invoke-Case $ModeName $ThemeName 'mouse.empty-clear' {
        try {
            Go-Sandbox $leaf (Join-Path $sandbox 'folder-a')
            [void](Invoke-H $leaf @{ cmd = 'view'; mode = 'details' })
            $state = Get-State $leaf
            if ([int]$state.total -lt 1) { throw 'folder-a is empty' }
            [void](Invoke-H $leaf @{ cmd = 'click'; index = 0 })
            $state = Invoke-H $leaf @{ cmd = 'click'; empty = $true; right = $true }
            if ([int]$state.selected -ne 0) {
                $state = Invoke-H $leaf @{ cmd = 'click'; empty = $true }
            }
            if ([int]$state.selected -ne 0) { throw "empty click left $($state.selected) selected" }
            'empty space cleared selection'
        } finally {
            Go-Sandbox $leaf $sandbox
        }
    }

    Invoke-Case $ModeName $ThemeName 'mouse.marquee' {
        [void](Invoke-H $leaf @{ cmd = 'view'; mode = 'details' })
        $state = Get-State $leaf
        $info = Get-Info $leaf
        $w = 400
        $h = 300
        if ($state.client_w) { $w = [int]$state.client_w }
        if ($state.client_h) { $h = [int]$state.client_h }
        $header = 24
        if ($info.header_height) { $header = [int]$info.header_height }
        $x1 = [Math]::Max(8, $w - 10)
        $y1 = $header + 8
        $x2 = 12
        $y2 = [Math]::Min($h - 12, $header + 90)
        $shot = Join-Path $shotDir 'marquee.png'
        $state = Invoke-H $leaf @{ cmd = 'band'; x1 = $x1; y1 = $y1; x2 = $x2; y2 = $y2; shot = $shot }
        if ([int]$state.selected -lt 1) { throw 'marquee from the right strip selected nothing' }
        $yBelow = [Math]::Max($header + 40, $h - 16)
        $state2 = Invoke-H $leaf @{ cmd = 'band'; x1 = 6; y1 = $yBelow; x2 = 80; y2 = ($header + 10) }
        Save-Shot $leaf (Join-Path $shotDir 'marquee-left.png')
        "marquee selected $($state.selected) then $($state2.selected)"
    }

    Invoke-Case $ModeName $ThemeName 'mouse.wheel' {
        [void](Invoke-H $leaf @{ cmd = 'view'; mode = 'details' })
        [void](Invoke-H $leaf @{ cmd = 'focus-list' })
        $before = Get-State $leaf
        $b = Read-Scroll $before
        1..5 | ForEach-Object { [void](Invoke-H $leaf @{ cmd = 'wheel'; delta = -120 }) }
        Start-Sleep -Milliseconds 250
        $down = Get-State $leaf
        $d = Read-Scroll $down
        1..5 | ForEach-Object { [void](Invoke-H $leaf @{ cmd = 'wheel'; delta = 120 }) }
        Start-Sleep -Milliseconds 250
        $up = Get-State $leaf
        $u = Read-Scroll $up
        $log = "before pos=$($b.pos) y=$($b.y) pct=$($b.pct) focus=$($b.focus); down pos=$($d.pos) y=$($d.y) pct=$($d.pct) focus=$($d.focus); up pos=$($u.pos) y=$($u.y) pct=$($u.pct) focus=$($u.focus)"
        $movedDown = ($d.pos -gt $b.pos) -or ($d.y -lt $b.y) -or ($d.pct -gt $b.pct) -or ($d.top -gt $b.top)
        $movedUp = ($u.pos -lt $d.pos) -or ($u.y -gt $d.y) -or ($u.pct -lt $d.pct) -or ($u.top -lt $d.top)
        if (-not $movedDown) { throw "scroll offset stayed at 0; $log" }
        if (-not $movedUp) { throw "scroll up did not restore; $log" }
        "wheel $log"
    }

    function Open-MenuCase([string]$Pipe, [hashtable]$MenuBody, [string]$ShotPath, [string]$Need) {
        $MenuBody.shot = $ShotPath
        $reply = Invoke-H $Pipe $MenuBody 50000
        if ([int]$reply.count -lt 1) { throw 'context menu had no items' }
        $labels = @($reply.labels | ForEach-Object { [string]$_ })
        $joined = ($labels -join ' | ')
        $headerMenu = $labels | Where-Object { $_ -match 'Size Column|Size All Columns|해당 열|모든 열|列の幅|すべての列' }
        $itemVerb = $labels | Where-Object { $_ -match 'Open|Copy|Cut|Paste|Rename|Delete|열기|복사|잘라내기|붙여넣기|이름 바꾸기|삭제|開く|コピー|切り取り|貼り付け|名前の変更|削除' }
        if ($headerMenu -and -not $itemVerb) {
            throw "right-click opened the column header menu: $joined"
        }
        if ($Need -and -not ($labels | Where-Object { $_ -match $Need }) -and -not $itemVerb) {
            throw "menu labels: $joined"
        }
        if (-not $reply.closed) { throw 'menu did not close' }
        return $joined
    }

    Invoke-Case $ModeName $ThemeName 'mouse.menu.file' {
        $idx = Find-RowIndexFresh $leaf 'alpha.txt'
        [void](Invoke-H $leaf @{ cmd = 'click'; index = $idx })
        $labels = Open-MenuCase $leaf @{ cmd = 'menu'; index = $idx } (Join-Path $shotDir 'menu-file.png') 'Open|Copy|Cut'
        $labels
    }

    Invoke-Case $ModeName $ThemeName 'mouse.menu.folder' {
        $idx = Find-RowIndexFresh $leaf 'folder-a'
        [void](Invoke-H $leaf @{ cmd = 'click'; index = $idx })
        Open-MenuCase $leaf @{ cmd = 'menu'; index = $idx } (Join-Path $shotDir 'menu-folder.png') 'Open|Copy'
    }

    Invoke-Case $ModeName $ThemeName 'mouse.menu.multi' {
        $a = Find-RowIndexFresh $leaf 'alpha.txt'
        $b = Find-RowIndexFresh $leaf 'bravo.csv'
        [void](Invoke-H $leaf @{ cmd = 'click'; index = $a })
        [void](Invoke-H $leaf @{ cmd = 'click'; index = $b; ctrl = $true })
        Open-MenuCase $leaf @{ cmd = 'menu'; index = $b } (Join-Path $shotDir 'menu-multi.png') 'Copy|Cut'
    }

    Invoke-Case $ModeName $ThemeName 'mouse.menu.background' {
        try {
            Go-Sandbox $leaf (Join-Path $sandbox 'folder-a')
            [void](Invoke-H $leaf @{ cmd = 'view'; mode = 'details' })
            [void](Invoke-H $leaf @{ cmd = 'click'; empty = $true })
            $labels = Open-MenuCase $leaf @{ cmd = 'menu'; bg = $true } (Join-Path $shotDir 'menu-background.png') 'Paste|New|View|새로|보기|정렬|貼り付け|新規|表示'
            if ($labels -match '열기|Open|開く' -and $labels -notmatch '새로|New|新規|보기|View|表示|정렬|Sort') {
                throw "background click opened a file menu: $labels"
            }
            $labels
        } finally {
            Go-Sandbox $leaf $sandbox
        }
    }

    Invoke-Case $ModeName $ThemeName 'key.nav' {
        [void](Invoke-H $leaf @{ cmd = 'view'; mode = 'details' })
        [void](Invoke-H $leaf @{ cmd = 'click'; index = 0 })
        $start = Get-State $leaf
        [void](Invoke-H $leaf @{ cmd = 'key'; vk = 40; target = 'list' }) # Down
        $down = Get-State $leaf
        [void](Invoke-H $leaf @{ cmd = 'key'; vk = 38; target = 'list' }) # Up
        [void](Invoke-H $leaf @{ cmd = 'key'; vk = 35; target = 'list' }) # End
        $end = Get-State $leaf
        [void](Invoke-H $leaf @{ cmd = 'key'; vk = 36; target = 'list' }) # Home
        $homeState = Get-State $leaf
        [void](Invoke-H $leaf @{ cmd = 'key'; vk = 34; target = 'list' }) # PageDown
        [void](Invoke-H $leaf @{ cmd = 'key'; vk = 33; target = 'list' }) # PageUp
        [void](Invoke-H $leaf @{ cmd = 'key'; vk = 39; target = 'list' }) # Right
        [void](Invoke-H $leaf @{ cmd = 'key'; vk = 37; target = 'list' }) # Left
        if ($null -eq $down.focus -and $null -eq $down.focus_name) { throw 'Down did not move focus' }
        "home=$($homeState.focus_name) end=$($end.focus_name) start=$($start.focus_name)"
    }

    Invoke-Case $ModeName $ThemeName 'key.shift-arrows' {
        [void](Invoke-H $leaf @{ cmd = 'click'; index = 0 })
        [void](Invoke-H $leaf @{ cmd = 'key'; vk = 40; shift = $true; target = 'list' })
        $state = Get-State $leaf
        if ([int]$state.selected -lt 2) { throw "Shift+Down selected $($state.selected)" }
        [void](Invoke-H $leaf @{ cmd = 'key'; vk = 38; shift = $true; target = 'list' })
        "Shift+Down selected $($state.selected)"
    }

    Invoke-Case $ModeName $ThemeName 'key.ctrl-a' {
        $state = Invoke-H $leaf @{ cmd = 'select-all' }
        if ([int]$state.selected -lt 2) {
            [void](Invoke-H $leaf @{ cmd = 'key'; vk = 65; ctrl = $true; target = 'list' })
            $state = Get-State $leaf
        }
        if ([int]$state.selected -lt 2) { throw "Ctrl+A selected $($state.selected)" }
        "selected $($state.selected)"
    }

    Invoke-Case $ModeName $ThemeName 'key.typeahead' {
        [void](Invoke-H $leaf @{ cmd = 'click'; empty = $true })
        [void](Invoke-H $leaf @{ cmd = 'focus-list' })
        [void](Invoke-H $leaf @{ cmd = 'char'; text = 'zeb' })
        Start-Sleep -Milliseconds 250
        $state = Get-State $leaf
        $name = [string]$state.focus_name
        if ($name -notlike 'zebra*') { throw "type-ahead focused $name" }
        "focused $name"
    }

    Invoke-Case $ModeName $ThemeName 'key.folder-nav' {
        $idx = Find-RowIndexFresh $leaf 'folder-b'
        [void](Invoke-H $leaf @{ cmd = 'click'; index = $idx })
        [void](Invoke-H $leaf @{ cmd = 'key'; vk = 13; target = 'list' }) # Enter
        Start-Sleep -Milliseconds 400
        [void](Wait-Ready $leaf)
        $inside = Get-Folder $leaf
        if ($inside.path -notlike '*folder-b*') { throw "Enter opened $($inside.path)" }
        [void](Invoke-H $leaf @{ cmd = 'key'; vk = 8; target = 'list' }) # Backspace
        Start-Sleep -Milliseconds 400
        [void](Wait-Ready $leaf)
        $up = Get-Folder $leaf
        if ($up.path -like '*folder-b*') { throw 'Backspace did not leave folder-b' }
        [void](Invoke-H $leaf @{ cmd = 'navigate'; path = (Join-Path $sandbox 'folder-a') })
        [void](Wait-Ready $leaf)
        [void](Invoke-H $leaf @{ cmd = 'key'; vk = 37; alt = $true; target = 'main' }) # Alt+Left
        Start-Sleep -Milliseconds 400
        [void](Wait-Ready $leaf)
        [void](Invoke-H $leaf @{ cmd = 'key'; vk = 39; alt = $true; target = 'main' }) # Alt+Right
        Start-Sleep -Milliseconds 400
        [void](Invoke-H $leaf @{ cmd = 'navigate'; path = $sandbox })
        [void](Wait-Ready $leaf)
        'Enter, Backspace, Alt+Left, Alt+Right'
    }

    Invoke-Case $ModeName $ThemeName 'key.rename.invalid' {
        try {
            $idx = Find-RowIndexFresh $leaf 'rename-me.txt'
            [void](Invoke-H $leaf @{ cmd = 'click'; index = $idx })
            [void](Invoke-H $leaf @{ cmd = 'rename' })
            if (-not (Wait-RenameOpen $leaf)) { throw 'inline rename did not open' }
            [void](Invoke-H $leaf @{ cmd = 'rename-set'; text = 'rename-me:.txt' })
            try { [void](Invoke-H $leaf @{ cmd = 'rename-commit' }) } catch { }
            Start-Sleep -Milliseconds 250
            if (-not (Test-Path -LiteralPath (Join-Path $sandbox 'rename-me.txt'))) { throw 'invalid rename changed the file on disk' }
            'invalid character did not rename the file'
        } finally {
            try { [void](Invoke-H $leaf @{ cmd = 'rename-cancel' }) } catch { }
            try { [void](Invoke-H $leaf @{ cmd = 'dismiss-confirm' }) } catch { }
            [void](Wait-RenameClosed $leaf)
        }
    }

    Invoke-Case $ModeName $ThemeName 'key.rename.cancel' {
        try {
            $idx = Find-RowIndexFresh $leaf 'rename-me.txt'
            [void](Invoke-H $leaf @{ cmd = 'click'; index = $idx })
            [void](Invoke-H $leaf @{ cmd = 'rename' })
            if (-not (Wait-RenameOpen $leaf)) { throw 'inline rename did not open' }
            [void](Invoke-H $leaf @{ cmd = 'rename-set'; text = 'zzz.txt' })
            [void](Invoke-H $leaf @{ cmd = 'rename-cancel' })
            if (-not (Wait-RenameClosed $leaf)) { throw 'rename edit stayed open after Esc' }
            if (-not (Test-Path -LiteralPath (Join-Path $sandbox 'rename-me.txt'))) { throw 'Esc rename removed the original file' }
            if (Test-Path -LiteralPath (Join-Path $sandbox 'zzz.txt')) { throw 'Esc rename applied the new name' }
            'Esc cancelled rename'
        } finally {
            Close-Rename $leaf
        }
    }

    Invoke-Case $ModeName $ThemeName 'key.rename.apply' {
        try {
            $idx = Find-RowIndexFresh $leaf 'rename-me.txt'
            [void](Invoke-H $leaf @{ cmd = 'click'; index = $idx })
            [void](Invoke-H $leaf @{ cmd = 'rename' })
            $opened = $false
            for ($n = 0; $n -lt 25; $n++) {
                Start-Sleep -Milliseconds 120
                $edit = Invoke-H $leaf @{ cmd = 'rename-hwnd' }
                if ($edit.open) { $opened = $true; break }
                if ($n -eq 10) { try { [void](Invoke-H $leaf @{ cmd = 'rename' }) } catch { } }
            }
            if (-not $opened) { throw 'inline rename did not open' }
            [void](Invoke-H $leaf @{ cmd = 'rename-set'; text = 'renamed-ok.txt' })
            $edit = Invoke-H $leaf @{ cmd = 'rename-hwnd' }
            if (-not $edit.open) { throw 'rename edit closed before Enter' }
            [void](Invoke-H $leaf @{ cmd = 'rename-commit' })
            [void](Wait-RenameClosed $leaf)
            $deadline = (Get-Date).AddSeconds(4)
            while ((Get-Date) -lt $deadline -and -not (Test-Path -LiteralPath (Join-Path $sandbox 'renamed-ok.txt'))) {
                Start-Sleep -Milliseconds 150
            }
            if (-not (Test-Path -LiteralPath (Join-Path $sandbox 'renamed-ok.txt'))) { throw 'rename did not create renamed-ok.txt' }
            $idx = Find-RowIndexFresh $leaf 'renamed-ok.txt'
            [void](Invoke-H $leaf @{ cmd = 'click'; index = $idx })
            [void](Invoke-H $leaf @{ cmd = 'rename' })
            Start-Sleep -Milliseconds 250
            $edit = Invoke-H $leaf @{ cmd = 'rename-hwnd' }
            if (-not $edit.open) { throw 'rename back edit did not open' }
            [void](Invoke-H $leaf @{ cmd = 'rename-set'; text = 'rename-me.txt' })
            [void](Invoke-H $leaf @{ cmd = 'rename-commit' })
            [void](Wait-RenameClosed $leaf)
            $deadline = (Get-Date).AddSeconds(4)
            while ((Get-Date) -lt $deadline -and -not (Test-Path -LiteralPath (Join-Path $sandbox 'rename-me.txt'))) {
                Start-Sleep -Milliseconds 150
            }
            if (-not (Test-Path -LiteralPath (Join-Path $sandbox 'rename-me.txt'))) { throw 'rename back failed' }
            'renamed and restored'
        } finally {
            Close-Rename $leaf
        }
    }

    Invoke-Case $ModeName $ThemeName 'key.copy-paste' {
        Go-Sandbox $leaf $sandbox
        $idx = Find-RowIndexFresh $leaf 'copy-me.txt'
        [void](Invoke-H $leaf @{ cmd = 'click'; index = $idx })
        [void](Invoke-H $leaf @{ cmd = 'copy' })
        [void](Invoke-H $leaf @{ cmd = 'navigate'; path = (Join-Path $sandbox 'inbox') })
        [void](Wait-Ready $leaf)
        [void](Invoke-H $leaf @{ cmd = 'paste' })
        Start-Sleep -Milliseconds 600
        [void](Invoke-H $leaf @{ cmd = 'refresh' })
        Start-Sleep -Milliseconds 300
        if (-not (Test-Path -LiteralPath (Join-Path $sandbox 'inbox\copy-me.txt'))) { throw 'paste did not copy into inbox' }
        if (-not (Test-Path -LiteralPath (Join-Path $sandbox 'copy-me.txt'))) { throw 'copy removed the original' }
        Go-Sandbox $leaf $sandbox
        'copied into inbox'
    }

    Invoke-Case $ModeName $ThemeName 'key.cut-paste' {
        Go-Sandbox $leaf $sandbox
        $idx = Find-RowIndexFresh $leaf 'cut-me.txt'
        [void](Invoke-H $leaf @{ cmd = 'click'; index = $idx })
        [void](Invoke-H $leaf @{ cmd = 'cut' })
        [void](Invoke-H $leaf @{ cmd = 'navigate'; path = (Join-Path $sandbox 'dest') })
        [void](Wait-Ready $leaf)
        [void](Invoke-H $leaf @{ cmd = 'paste' })
        Start-Sleep -Milliseconds 700
        [void](Invoke-H $leaf @{ cmd = 'refresh' })
        Start-Sleep -Milliseconds 300
        if (-not (Test-Path -LiteralPath (Join-Path $sandbox 'dest\cut-me.txt'))) { throw 'cut/paste did not move into dest' }
        Go-Sandbox $leaf $sandbox
        'moved into dest'
    }

    Invoke-Case $ModeName $ThemeName 'key.delete' {
        Go-Sandbox $leaf $sandbox
        $idx = Find-RowIndexFresh $leaf 'delete-me.txt'
        [void](Invoke-H $leaf @{ cmd = 'click'; index = $idx })
        [void](Invoke-H $leaf @{ cmd = 'delete'; shift = $true })
        Start-Sleep -Milliseconds 300
        try { [void](Invoke-H $leaf @{ cmd = 'dismiss-confirm' }) } catch { }
        $deadline = (Get-Date).AddSeconds(5)
        while ((Get-Date) -lt $deadline -and (Test-Path -LiteralPath (Join-Path $sandbox 'delete-me.txt'))) {
            try { [void](Invoke-H $leaf @{ cmd = 'dismiss-confirm' }) } catch { }
            Start-Sleep -Milliseconds 200
        }
        [void](Invoke-H $leaf @{ cmd = 'refresh' })
        Start-Sleep -Milliseconds 300
        if (Test-Path -LiteralPath (Join-Path $sandbox 'delete-me.txt')) { throw 'Shift+Delete left delete-me.txt on disk' }
        Go-Sandbox $leaf $sandbox
        'deleted sandbox file'
    }

    Invoke-Case $ModeName $ThemeName 'key.f5' {
        Go-Sandbox $leaf $sandbox
        try { [void](Invoke-H $leaf @{ cmd = 'dismiss-confirm' }) } catch { }
        [void](Invoke-H $leaf @{ cmd = 'key'; vk = 116; target = 'list' })
        Start-Sleep -Milliseconds 300
        [void](Invoke-H $leaf @{ cmd = 'refresh' })
        $state = Get-State $leaf
        if ([int]$state.total -lt 5) { throw 'refresh lost the listing' }
        'F5/refresh kept the listing'
    }

    Invoke-Case $ModeName $ThemeName 'key.menu.shift-f10' {
        Go-Sandbox $leaf $sandbox
        $idx = Find-RowIndexFresh $leaf 'alpha.txt'
        [void](Invoke-H $leaf @{ cmd = 'click'; index = $idx })
        Open-MenuCase $leaf @{ cmd = 'menu'; kbd = $true; shift = $true; index = $idx } (Join-Path $shotDir 'menu-shift-f10.png') 'Open|Copy'
    }

    Invoke-Case $ModeName $ThemeName 'key.pane-focus' {
        Go-Sandbox $leaf $sandbox
        try { [void](Invoke-H $leaf @{ cmd = 'dismiss-confirm' }) } catch { }
        $before = Invoke-H $leaf @{ cmd = 'chrome' }
        try {
            [void](Invoke-H $leaf @{ cmd = 'key'; vk = 117; target = 'main' }) # F6
        } catch {
            [void](Invoke-H $leaf @{ cmd = 'pane-focus' })
        }
        Start-Sleep -Milliseconds 200
        $after = Invoke-H $leaf @{ cmd = 'chrome' }
        try {
            [void](Invoke-H $leaf @{ cmd = 'key'; vk = 9; target = 'main' }) # Tab
        } catch {
            [void](Invoke-H $leaf @{ cmd = 'pane-focus' })
        }
        Start-Sleep -Milliseconds 150
        $tab = Invoke-H $leaf @{ cmd = 'chrome' }
        "focus $($before.focus_class) -> $($after.focus_class) -> $($tab.focus_class)"
    }

    try { [void](Invoke-H $leaf @{ cmd = 'filter'; text = '' }) } catch { }
    try { [PaneE2EClose]::ClosePid([uint32]$proc.Id) } catch { }
    try { [void]$proc.WaitForExit(8000) } catch { }
    if (-not $proc.HasExited) {
        try { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue } catch { }
    }
}

function Write-Reports([string]$OutRoot) {
    $ids = @($script:Results | Select-Object -ExpandProperty id -Unique)
    $modes = @($script:Results | Select-Object -ExpandProperty mode -Unique)
    $lines = New-Object System.Collections.Generic.List[string]
    $lines.Add('# Maguro folder pane E2E') | Out-Null
    $lines.Add('') | Out-Null
    $lines.Add(('Duration: {0:n1}s' -f ((Get-Date) - $script:Started).TotalSeconds)) | Out-Null
    $lines.Add('') | Out-Null
    $header = '| Test | ' + (($modes | ForEach-Object { $_ }) -join ' | ') + ' |'
    $sep = '| --- | ' + (($modes | ForEach-Object { '---' }) -join ' | ') + ' |'
    $lines.Add($header) | Out-Null
    $lines.Add($sep) | Out-Null
    foreach ($id in $ids) {
        $cells = @()
        foreach ($modeName in $modes) {
            $rows = @($script:Results | Where-Object { $_.id -eq $id -and $_.mode -eq $modeName })
            if ($rows.Count -eq 0) { $cells += 'SKIP'; continue }
            if ($rows | Where-Object { $_.status -eq 'FAIL' }) { $cells += 'FAIL' }
            elseif ($rows | Where-Object { $_.status -eq 'SKIP' }) { $cells += 'SKIP' }
            else { $cells += 'PASS' }
        }
        $lines.Add(('| {0} | {1} |' -f $id, ($cells -join ' | '))) | Out-Null
    }
    $pass = @($script:Results | Where-Object { $_.status -eq 'PASS' }).Count
    $fail = @($script:Results | Where-Object { $_.status -eq 'FAIL' }).Count
    $skip = @($script:Results | Where-Object { $_.status -eq 'SKIP' }).Count
    $lines.Add('') | Out-Null
    $lines.Add(("Totals: PASS {0}  FAIL {1}  SKIP {2}" -f $pass, $fail, $skip)) | Out-Null
    $report = Join-Path $OutRoot 'report.md'
    $utf8 = New-Object System.Text.UTF8Encoding $false
    [System.IO.File]::WriteAllLines($report, $lines, $utf8)
    $summary = [pscustomobject]@{
        started = $script:Started.ToString('o')
        duration_sec = [Math]::Round(((Get-Date) - $script:Started).TotalSeconds, 2)
        pass = $pass
        fail = $fail
        skip = $skip
        appdata_sha256_before = $script:AppDataHashBefore
        appdata_sha256_after = (Get-FileSha256 $script:AppDataJson)
        results = $script:Results
    }
    $utf8 = New-Object System.Text.UTF8Encoding $false
    [System.IO.File]::WriteAllText((Join-Path $OutRoot 'summary.json'), ($summary | ConvertTo-Json -Depth 6), $utf8)
    Write-Line ''
    Write-Line ($lines -join "`n")
}

# ---- main ----
$exe = Resolve-Exe $ExePath
if ([string]::IsNullOrWhiteSpace($OutDir)) {
    $OutDir = Join-Path $env:TEMP ('maguro-pane-e2e-out-' + [guid]::NewGuid().ToString('n').Substring(0, 8))
}
New-Item -ItemType Directory -Path $OutDir -Force | Out-Null
$script:PrePids = Get-MaguroPids
$script:AppDataHashBefore = Get-FileSha256 $script:AppDataJson
Write-Line ("exe {0}" -f $exe)
Write-Line ("out {0}" -f $OutDir)
if ($script:AppDataHashBefore) { Write-Line ("APPDATA maguro.json sha256 {0}" -f $script:AppDataHashBefore) }
else { Write-Line 'APPDATA maguro.json is absent' }

$modes = @()
if ($Mode -eq 'both') { $modes = @('explorer', 'native') } else { $modes = @($Mode) }
$themes = @()
if ($Theme -eq 'both') { $themes = @('light', 'dark') } else { $themes = @($Theme) }

try {
    foreach ($modeName in $modes) {
        foreach ($themeName in $themes) {
            Write-Line ("== {0} / {1} ==" -f $modeName, $themeName)
            try {
                Invoke-ModeTheme $exe $modeName $themeName $OutDir
            } catch {
                Add-Result $modeName $themeName 'launch' 'FAIL' $_.Exception.Message
            } finally {
                try { Close-Launched } catch { Add-Result $modeName $themeName 'cleanup' 'FAIL' $_.Exception.Message }
            }
        }
    }
} finally {
    try { Close-Launched } catch { Add-Result 'cleanup' '-' 'close' 'FAIL' $_.Exception.Message }
    $after = Get-FileSha256 $script:AppDataJson
    if ($script:AppDataHashBefore -ne $after) {
        Add-Result 'isolation' '-' 'appdata.hash' 'FAIL' "APPDATA maguro.json hash changed ($($script:AppDataHashBefore) -> $after)"
    } else {
        Add-Result 'isolation' '-' 'appdata.hash' 'PASS' 'APPDATA maguro.json unchanged'
    }
    $now = Get-MaguroPids
    $leftover = @($now | Where-Object { $script:PrePids -notcontains $_ })
    foreach ($procId in $leftover) {
        try { Stop-Process -Id $procId -Force -ErrorAction SilentlyContinue } catch { }
    }
    Write-Reports $OutDir
    if (-not $KeepArtifacts) {
        foreach ($root in $script:TempRoots) {
            for ($try = 0; $try -lt 10; $try++) {
                try { Remove-Item -LiteralPath $root -Recurse -Force -ErrorAction SilentlyContinue } catch { }
                if (-not (Test-Path -LiteralPath $root)) { break }
                Start-Sleep -Milliseconds 500
            }
        }
    }
}

if ($script:Failed) { exit 1 }
exit 0
