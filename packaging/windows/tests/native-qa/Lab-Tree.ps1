# Which processes belong to the lab installer (dot-sourced by Lab.ps1).
#
# A tree starts at a process the harness launched itself, or at the Setup that a confirmed lab
# helper launched. Descendants join by parent PID and creation time. Every member keeps an open
# process handle, so Windows cannot give its PID to another process while the tree lives: a PID
# in the tree always means that member. No member is ever picked by its name or folder alone.

$script:OwnedTrees = New-Object System.Collections.Generic.List[object]

# PID and parent PID of every process in milliseconds (WMI takes a quarter of a second, longer
# than a silent Setup can be caught in).
Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
public sealed class LabProcess { public int ProcessId; public int ParentProcessId; }
public static class LabProcessList {
    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    struct Entry {
        public uint Size, Usage, ProcessId; public IntPtr Heap; public uint Module, Threads, ParentProcessId; public int Priority; public uint Flags;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 260)] public string File;
    }
    [DllImport("kernel32.dll", SetLastError = true)] static extern IntPtr CreateToolhelp32Snapshot(uint flags, uint pid);
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode)] static extern bool Process32FirstW(IntPtr h, ref Entry e);
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode)] static extern bool Process32NextW(IntPtr h, ref Entry e);
    [DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr h);
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode)] static extern bool QueryFullProcessImageNameW(IntPtr h, uint flags, System.Text.StringBuilder name, ref int size);
    public static LabProcess[] Read() {
        IntPtr snapshot = CreateToolhelp32Snapshot(2, 0);
        if (snapshot == new IntPtr(-1)) throw new InvalidOperationException("no process snapshot");
        try {
            var list = new List<LabProcess>();
            var e = new Entry(); e.Size = (uint)Marshal.SizeOf(typeof(Entry));
            for (bool more = Process32FirstW(snapshot, ref e); more; more = Process32NextW(snapshot, ref e))
                list.Add(new LabProcess { ProcessId = (int)e.ProcessId, ParentProcessId = (int)e.ParentProcessId });
            return list.ToArray();
        } finally { CloseHandle(snapshot); }
    }
    // Works for a process that was started suspended, unlike Process.MainModule.
    public static string Image(IntPtr process) {
        var name = new System.Text.StringBuilder(1024); int size = name.Capacity;
        return QueryFullProcessImageNameW(process, 0, name, ref size) ? name.ToString() : null;
    }
}
'@

function Get-StartTicks([Diagnostics.Process]$process) { $process.StartTime.ToUniversalTime().Ticks }
# WMI keeps microseconds, Process.StartTime 100 ns: the same process differs by less than 1 ms.
function Test-SameStart([long]$a, [long]$b) { [Math]::Abs($a - $b) -lt 10000 }

# With command lines, for Find-HelperSetup only.
function Get-ProcessSnapshot([string]$filter) {
    $query = @{ ClassName = 'Win32_Process' }; if ($filter) { $query.Filter = $filter }
    Get-CimInstance @query | Where-Object { $_.CreationDate } | ForEach-Object {
        [pscustomobject]@{ ProcessId = [int]$_.ProcessId; ParentProcessId = [int]$_.ParentProcessId
            Created = $_.CreationDate.ToUniversalTime().Ticks; ExecutablePath = $_.ExecutablePath; CommandLine = $_.CommandLine }
    }
}

# The process with this PID, only if it is the one that started at `$created`; $null when it has exited.
# Throws when a process holds the PID but cannot be confirmed.
function Open-Member([int]$id, [long]$created) {
    $process = Get-Process -Id $id -ErrorAction SilentlyContinue
    if (-not $process) { return $null }
    try { [void]$process.Handle; $start = Get-StartTicks $process }
    catch { if ($process.HasExited) { return $null }; throw "process $id cannot be confirmed: $($_.Exception.Message)" }
    if (-not (Test-SameStart $start $created)) { return $null }
    $process
}

function New-Tree([Diagnostics.Process]$root) {
    if (-not $root) { throw 'no root process: ownership is not confirmed' }
    try { [void]$root.Handle; $start = Get-StartTicks $root }
    catch { throw "root process $($root.Id) cannot be confirmed: $($_.Exception.Message)" }
    $tree = [pscustomobject]@{ Members = @{ ([int]$root.Id) = [pscustomobject]@{ Process = $root; Start = $start; ExecutablePath = $null } } }
    $script:OwnedTrees.Add($tree)
    $tree
}

# The installed application is not part of its installer: Setup starts it when it has finished,
# and the lab stops it by its image path (Lab-Processes). The uninstaller lives there too.
function Test-InstalledApp([string]$path) {
    $path -and $path.StartsWith($Lab.Programs + '\', [StringComparison]::OrdinalIgnoreCase) -and (Split-Path $path -Leaf) -notlike 'unins*'
}

# A child found in the fast list: open it first (the PID is then pinned), and only then confirm
# that the process holding the PID is still a child of the member.
function Open-Child($entry) {
    $process = Get-Process -Id $entry.ProcessId -ErrorAction SilentlyContinue
    if (-not $process) { return $null }
    try { [void]$process.Handle; $start = Get-StartTicks $process }
    catch { if ($process.HasExited) { return $null }; throw "process $($entry.ProcessId) cannot be confirmed: $($_.Exception.Message)" }
    $again = [LabProcessList]::Read() | Where-Object { $_.ProcessId -eq $entry.ProcessId } | Select-Object -First 1
    if ($again -and $again.ParentProcessId -ne $entry.ParentProcessId) { return $null }
    [pscustomobject]@{ Process = $process; Start = $start; ExecutablePath = [LabProcessList]::Image($process.Handle) }
}

function Update-Tree($tree) {
    foreach ($member in $tree.Members.Values) {
        if (-not $member.ExecutablePath -and -not $member.Process.HasExited) { $member.ExecutablePath = [LabProcessList]::Image($member.Process.Handle) }
    }
    $list = [LabProcessList]::Read()
    do {
        $added = $false
        foreach ($p in $list) {
            if ($tree.Members.ContainsKey($p.ProcessId)) { continue }
            $parent = $tree.Members[$p.ParentProcessId]
            if (-not $parent) { continue }
            $child = Open-Child $p
            # Older than its "parent": the parent PID belonged to somebody else before.
            if (-not $child -or $child.Start -lt ($parent.Start - 10000) -or (Test-InstalledApp $child.ExecutablePath)) { continue }
            $tree.Members[$p.ProcessId] = $child
            $added = $true
        }
    } while ($added)
}

function Get-TreePids($tree) { if ($tree) { $tree.Members.GetEnumerator() | Where-Object { -not $_.Value.Process.HasExited } | ForEach-Object { [int]$_.Key } } }
# "pid:startTicks;..." for a child PowerShell, which confirms every entry again.
function Format-Owned($tree) { (@(Get-TreePids $tree) | ForEach-Object { "{0}:{1}" -f $_, $tree.Members[$_].Start }) -join ';' }
function Resolve-Owned([string]$owned) {
    if ($owned -notmatch '^\d+:\d+(;\d+:\d+)*$') { throw "ownership is not confirmed: bad process list '$owned'" }
    foreach ($entry in $owned -split ';') {
        $id = [int]($entry -split ':')[0]; $start = [long]($entry -split ':')[1]
        $process = Get-Process -Id $id -ErrorAction SilentlyContinue
        if (-not $process) { continue }
        if (-not (Open-Member $id $start)) { if ($process.HasExited) { continue }; throw "ownership is not confirmed: PID $id is another process" }
        $id
    }
}

# Freezes the whole tree first, then kills it: no member can finish or spawn in between.
function Stop-Tree($tree) {
    if (-not $tree) { throw 'no tree: ownership is not confirmed' }
    $frozen = @{}
    do {
        $new = $false
        Update-Tree $tree
        foreach ($id in @(Get-TreePids $tree)) {
            if ($frozen.ContainsKey($id)) { continue }
            [void][LabNative]::NtSuspendProcess($tree.Members[$id].Process.Handle); $frozen[$id] = $true; $new = $true
        }
    } while ($new)
    foreach ($id in $frozen.Keys) {
        $process = $tree.Members[$id].Process
        try { $process.Kill(); [void]$process.WaitForExit(10000) } catch { if (-not $process.HasExited) { throw } }
    }
}

# The Setup that a lab helper launched with the updater's switches. $null while there is none.
function Find-HelperSetup($helpers, $snapshot, [string[]]$roots) {
    $found = @(foreach ($helper in $helpers) {
        $since = $helper.CreationDate.ToUniversalTime().Ticks - 10000
        $snapshot | Where-Object {
            $p = $_
            $p.ParentProcessId -eq [int]$helper.ProcessId -and $p.Created -ge $since -and $p.ExecutablePath -and
            @($roots | Where-Object { $p.ExecutablePath.StartsWith($_ + '\', [StringComparison]::OrdinalIgnoreCase) }).Count -and
            $p.CommandLine -match '/SILENT' -and $p.CommandLine -match '/LOG='
        }
    })
    if ($found.Count -gt 1) { throw "ownership is not confirmed: $($found.Count) Setup candidates under the lab helper" }
    if ($found.Count) { $found[0] }
}
