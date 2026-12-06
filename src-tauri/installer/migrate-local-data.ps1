# Moves an offline Windows data tree; never merges two directories.
[CmdletBinding()]
param([switch]$ConfirmOffline)

$ErrorActionPreference = 'Stop'
if (-not $ConfirmOffline) {
    throw 'Quit HiveDock/Vibe Assistant and all connected agents, then rerun with -ConfirmOffline.'
}

function Get-ChildNamed([string]$Base, [string]$Name) {
    # Unlike Test-Path, enumeration also sees a dangling junction.
    Get-ChildItem -LiteralPath $Base -Force | Where-Object Name -EQ $Name | Select-Object -First 1
}

function Test-Alias($Item, [string]$Expected) {
    if ($null -eq $Item -or -not ($Item.Attributes -band [IO.FileAttributes]::ReparsePoint)) { return $false }
    $target = @($Item.Target)
    if ($target.Count -ne 1 -or [string]::IsNullOrEmpty($target[0])) { return $false }
    $path = ([string]$target[0]) -replace '^\\\?\?\\|^\\\\\?\\', ''
    return [IO.Path]::IsPathRooted($path) -and ([IO.Path]::GetFullPath($path).TrimEnd('\') -ieq $Expected.TrimEnd('\'))
}

function Assert-NoHiveDockProcesses {
    $process = Get-CimInstance -ClassName Win32_Process | Where-Object {
        $_.Name -match '^(hivedock|agent-manager(?:-memory-.*)?|mcp-(launcher|relay)(?:-.*)?)\.exe$'
    } | Select-Object -First 1
    if ($process) { throw 'A HiveDock/Vibe Assistant or MCP process is still running. Quit the application and agents first.' }
}

function Get-TreeManifest([string]$Root) {
    $files = [Collections.Generic.Dictionary[string,string]]::new([StringComparer]::OrdinalIgnoreCase)
    $todo = [Collections.Generic.Stack[string]]::new()
    $todo.Push($Root)
    while ($todo.Count -gt 0) {
        foreach ($entry in (Get-ChildItem -LiteralPath ($todo.Pop()) -Force)) {
            if ($entry.Attributes -band [IO.FileAttributes]::ReparsePoint) {
                throw "Unexpected reparse point in data; nothing will be merged: $($entry.FullName)"
            }
            $relative = $entry.FullName.Substring($Root.Length + 1)
            if ($entry.PSIsContainer) {
                $files.Add($relative, 'directory')
                $todo.Push($entry.FullName)
            } else {
                $files.Add($relative, (Get-FileHash -Algorithm SHA256 -LiteralPath $entry.FullName).Hash)
            }
        }
    }
    return ,$files
}

function Assert-SameTree($Expected, $Actual) {
    if ($Expected.Count -ne $Actual.Count) { throw 'The data or its backup changed during migration; refusing to continue.' }
    foreach ($name in $Expected.Keys) {
        if (-not $Actual.ContainsKey($name) -or $Actual[$name] -ne $Expected[$name]) {
            throw 'The data or its backup changed during migration; refusing to continue.'
        }
    }
}

function Test-EmptyWebViewScaffold($Item) {
    if ($null -eq $Item -or -not $Item.PSIsContainer -or ($Item.Attributes -band [IO.FileAttributes]::ReparsePoint)) { return $false }
    $entries = @(Get-ChildItem -LiteralPath $Item.FullName -Force)
    if ($entries.Count -eq 0) { return $true }
    if ($entries.Count -ne 1) { return $false }
    $cookieJar = $entries[0]
    if ($cookieJar.Name -cne '.cookies' -or $cookieJar.PSIsContainer -or ($cookieJar.Attributes -band [IO.FileAttributes]::ReparsePoint)) { return $false }
    # The Tauri HTTP plugin creates an empty file, and may serialize its empty
    # jar as []. Do not treat a populated jar as disposable or read it here.
    return $cookieJar.Length -eq 0 -or ($cookieJar.Length -eq 2 -and [IO.File]::ReadAllText($cookieJar.FullName) -ceq '[]')
}

function New-MigrationPlan([string]$Base, [string]$OldName, [string]$NewName, [string]$MarkerName, [string]$Id, [switch]$AllowWebViewScaffold) {
    if (Get-ChildNamed $Base $MarkerName) { throw "A previous migration needs recovery: $Base/$MarkerName" }
    $previous = Get-ChildNamed $Base $OldName
    if ($null -eq $previous) { return }
    $current = Get-ChildNamed $Base $NewName
    $nextPath = Join-Path $Base $NewName
    if ($current -and $current.PSIsContainer -and -not ($current.Attributes -band [IO.FileAttributes]::ReparsePoint) -and (Test-Alias $previous $nextPath)) { return }
    $scaffold = $null
    if ($current -and $AllowWebViewScaffold -and (Test-EmptyWebViewScaffold $current)) {
        $scaffold = Join-Path $Base "$NewName-scaffold-$Id"
    }
    if (($current -and -not $scaffold) -or -not $previous.PSIsContainer -or ($previous.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw "Both data names exist or a data root is not an ordinary directory: $Base/$OldName"
    }
    [pscustomobject]@{
        Base = $Base
        OldName = $OldName
        Old = $previous.FullName
        New = $nextPath
        Backup = Join-Path $Base "$NewName-pre-migration-$Id"
        Marker = Join-Path $Base $MarkerName
        ScaffoldBackup = $scaffold
        Marked = $false
        Parked = $false
        Moved = $false
        Manifest = $null
    }
}

$local = [Environment]::GetFolderPath('LocalApplicationData')
$bases = @([Environment]::GetFolderPath('ApplicationData'), $local)
if ($bases -contains '') { throw 'Could not resolve the current Windows profile directories.' }
$id = [Guid]::NewGuid().ToString('N')
$plans = @(
    foreach ($base in ($bases | Select-Object -Unique)) {
        New-MigrationPlan $base 'agent-manager' 'hivedock' '.hivedock-local-migration' $id
    }
    New-MigrationPlan $local 'com.agentmanager.desktop' 'com.hivedock.desktop' '.hivedock-webview-migration' $id -AllowWebViewScaffold
)
if ($plans.Count -eq 0) { Write-Output 'No legacy HiveDock data needs to be moved.'; return }

$robocopy = Join-Path ([Environment]::SystemDirectory) 'robocopy.exe'
Assert-NoHiveDockProcesses
try {
    foreach ($plan in $plans) {
        $stream = [IO.File]::Open($plan.Marker, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write, [IO.FileShare]::None)
        $plan.Marked = $true
        try {
            $bytes = [Text.Encoding]::UTF8.GetBytes("backup=$($plan.Backup)`nscaffold=$($plan.ScaffoldBackup)`n")
            $stream.Write($bytes, 0, $bytes.Length)
            $stream.Flush($true)
        } finally { $stream.Dispose() }
        $plan.Manifest = Get-TreeManifest $plan.Old
        New-Item -ItemType Directory -Path $plan.Backup | Out-Null
        Set-Acl -LiteralPath $plan.Backup -AclObject (Get-Acl -LiteralPath $plan.Old)
        & $robocopy $plan.Old $plan.Backup /E /COPY:DATS /DCOPY:DAT /XJ /R:0 /W:0 /NFL /NDL /NJH /NJS /NP | Out-Null
        if ($LASTEXITCODE -ge 8) { throw "Backup copy failed: $($plan.Backup)" }
        Assert-SameTree $plan.Manifest (Get-TreeManifest $plan.Backup)
    }
    foreach ($plan in $plans) {
        Assert-NoHiveDockProcesses
        Assert-SameTree $plan.Manifest (Get-TreeManifest $plan.Old)
        if ($plan.ScaffoldBackup) {
            $current = Get-ChildNamed $plan.Base ([IO.Path]::GetFileName($plan.New))
            if (-not (Test-EmptyWebViewScaffold $current)) { throw 'The HTTP cache changed during migration.' }
            [IO.Directory]::Move($plan.New, $plan.ScaffoldBackup)
            $plan.Parked = $true
        }
        # Same-parent rename: keep the exact database, WAL and file metadata.
        # Move refuses to overwrite even if another process created the new root.
        [IO.Directory]::Move($plan.Old, $plan.New)
        $plan.Moved = $true
        New-Item -ItemType Junction -Path $plan.Old -Target $plan.New | Out-Null
        if (-not (Test-Alias (Get-ChildNamed $plan.Base $plan.OldName) $plan.New)) {
            throw 'Could not verify the legacy directory alias.'
        }
        Assert-SameTree $plan.Manifest (Get-TreeManifest $plan.New)
    }
} catch {
    for ($i = $plans.Count - 1; $i -ge 0; $i--) {
        $plan = $plans[$i]
        if (-not $plan.Marked) { continue }
        try {
            if ($plan.Moved) {
                $legacy = Get-ChildNamed $plan.Base $plan.OldName
                if ($legacy) {
                    if (-not (Test-Alias $legacy $plan.New)) { throw 'An unexpected legacy path was created.' }
                    # Non-recursive: remove the junction itself, never its target.
                    [IO.Directory]::Delete($plan.Old, $false)
                }
                [IO.Directory]::Move($plan.New, $plan.Old)
            }
            if ($plan.Parked) { [IO.Directory]::Move($plan.ScaffoldBackup, $plan.New) }
            [IO.File]::Delete($plan.Marker)
        } catch { Write-Warning "Manual recovery needed at $($plan.Base); its marker and backup were kept. $_" }
    }
    throw
}

foreach ($plan in $plans) {
    [IO.File]::Delete($plan.Marker)
    Write-Output "Moved to $($plan.New); verified backup: $($plan.Backup)"
}
