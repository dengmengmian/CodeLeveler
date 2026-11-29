# CodeLeveler system-notification helper for unpackaged Windows.
# One JSON object on stdin, one JSON object on stdout. No profile, no prompt.
$ErrorActionPreference = 'Stop'
try {
    [Console]::InputEncoding = [System.Text.Encoding]::UTF8
    [Console]::OutputEncoding = [System.Text.Encoding]::UTF8
    $OutputEncoding = [System.Text.Encoding]::UTF8
} catch {}

$Aumid = 'CodeLeveler.Notify'
$Group = 'CodeLeveler'
$ShortcutName = 'CodeLeveler Notify.lnk'

function Emit([hashtable]$Fields) {
    if (-not $Fields.ContainsKey('ok')) { $Fields.ok = $true }
    foreach ($key in @('permission', 'delivery', 'identifier', 'detail')) {
        if (-not $Fields.ContainsKey($key)) { $Fields[$key] = '' }
    }
    if (-not $Fields.ContainsKey('accepted')) { $Fields.accepted = $false }
    $json = $Fields | ConvertTo-Json -Compress
    [Console]::Out.WriteLine($json)
}

function XmlEscape([string]$Text) {
    if ($null -eq $Text) { return '' }
    return ($Text -replace '&', '&amp;' -replace '<', '&lt;' -replace '>', '&gt;' -replace '"', '&quot;')
}

function TagFor([string]$Identifier) {
    $sha = [System.Security.Cryptography.SHA256]::Create()
    $bytes = $sha.ComputeHash([System.Text.Encoding]::UTF8.GetBytes($Identifier))
    return ([System.BitConverter]::ToString($bytes)).Replace('-', '').Substring(0, 16).ToLower()
}

function Ensure-Identity {
    $programs = Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs'
    if (-not (Test-Path $programs)) {
        New-Item -ItemType Directory -Force -Path $programs | Out-Null
    }
    $shortcut = Join-Path $programs $ShortcutName
    $target = Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\powershell.exe'
    if (-not (Test-Path $shortcut)) {
        $shell = New-Object -ComObject WScript.Shell
        $link = $shell.CreateShortcut($shortcut)
        $link.TargetPath = $target
        $link.Arguments = '-NoProfile -WindowStyle Hidden -Command "exit 0"'
        $link.WindowStyle = 7
        $link.Description = 'CodeLeveler notifications'
        $link.Save()
    }
    if (-not ('LevelerAumid' -as [type])) {
        Add-Type -Language CSharp @"
using System;
using System.Runtime.InteropServices;

public static class LevelerAumid {
    [StructLayout(LayoutKind.Sequential, Pack = 4)]
    public struct PropertyKey {
        public Guid fmtid;
        public uint pid;
    }

    [StructLayout(LayoutKind.Explicit)]
    public struct PropVariant {
        [FieldOffset(0)] public ushort vt;
        [FieldOffset(8)] public IntPtr pointer;
    }

    [ComImport, Guid("886D8EEB-8CF2-4446-8D02-CDBA1DBDCF99"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    interface IPropertyStore {
        uint GetCount(out uint count);
        uint GetAt(uint index, out PropertyKey key);
        uint GetValue(ref PropertyKey key, out PropVariant value);
        uint SetValue(ref PropertyKey key, ref PropVariant value);
        uint Commit();
    }

    [DllImport("shell32.dll", CharSet = CharSet.Unicode, PreserveSig = true)]
    static extern int SHGetPropertyStoreFromParsingName(
        string path, IntPtr bind, uint flags, ref Guid iid, [MarshalAs(UnmanagedType.Interface)] out IPropertyStore store);

    public static void Set(string path, string aumid) {
        Guid iid = typeof(IPropertyStore).GUID;
        IPropertyStore store;
        int hr = SHGetPropertyStoreFromParsingName(path, IntPtr.Zero, 2, ref iid, out store);
        if (hr != 0) throw new System.ComponentModel.Win32Exception(hr);
        PropertyKey key = new PropertyKey();
        key.fmtid = new Guid("9F4C2855-9F79-4B39-A8D0-E1D42DE1D5F3");
        key.pid = 5;
        PropVariant value = new PropVariant();
        value.vt = 31;
        value.pointer = Marshal.StringToCoTaskMemUni(aumid);
        try {
            store.SetValue(ref key, ref value);
            store.Commit();
        } finally {
            if (value.pointer != IntPtr.Zero) Marshal.FreeCoTaskMem(value.pointer);
        }
    }
}
"@
    }
    [LevelerAumid]::Set($shortcut, $Aumid)
}

function Load-Toast {
    $null = [Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime]
    $null = [Windows.Data.Xml.Dom.XmlDocument, Windows.Data.Xml.Dom.XmlDocument, ContentType = WindowsRuntime]
}

function Notifier {
    return [Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier($Aumid)
}

function PermissionName($Setting) {
    $name = [string]$Setting
    if ($name -eq 'Enabled') { return 'authorized' }
    if ($name -like 'Disabled*') { return 'denied' }
    return 'unknown'
}

function ToastXml([string]$Title, [string]$Body) {
    $xml = New-Object Windows.Data.Xml.Dom.XmlDocument
    $text = '<toast><visual><binding template="ToastGeneric"><text>' + (XmlEscape $Title) + '</text><text>' + (XmlEscape $Body) + '</text></binding></visual></toast>'
    $xml.LoadXml($text)
    return $xml
}

try {
    $raw = [Console]::In.ReadToEnd()
    if ([string]::IsNullOrWhiteSpace($raw)) {
        Emit @{ ok = $false; permission = 'unknown'; delivery = 'unavailable'; accepted = $false; identifier = ''; detail = 'the notification helper received an empty request' }
        exit 2
    }
    $request = $raw | ConvertFrom-Json
    $op = [string]$request.op
    Ensure-Identity
    Load-Toast
    $notifier = Notifier
    $permission = PermissionName $notifier.Setting

    switch ($op) {
        'permission' {
            Emit @{ ok = $true; permission = $permission; delivery = 'unavailable'; accepted = $false; identifier = ''; detail = $permission }
        }
        'request' {
            $detail = if ($permission -eq 'authorized') {
                'notifications are enabled for CodeLeveler'
            } else {
                'Windows has no permission prompt for this app; enable notifications for CodeLeveler in Settings'
            }
            Emit @{ ok = $true; permission = $permission; delivery = 'unavailable'; accepted = $false; identifier = ''; detail = $detail }
        }
        { $_ -in 'schedule', 'deliver' } {
            $identifier = [string]$request.id
            $title = [string]$request.title
            $body = [string]$request.body
            if ([string]::IsNullOrWhiteSpace($identifier) -or [string]::IsNullOrWhiteSpace($title)) {
                Emit @{ ok = $false; permission = $permission; delivery = 'unavailable'; accepted = $false; identifier = $identifier; detail = 'a notification needs an identifier and a title' }
                exit 0
            }
            if ($permission -ne 'authorized') {
                $detail = if ($permission -eq 'denied') { 'system notifications are turned off for CodeLeveler' } else { "system notifications are not available ($permission)" }
                Emit @{ ok = $false; permission = $permission; delivery = 'unavailable'; accepted = $false; identifier = $identifier; detail = $detail }
                exit 0
            }
            $xml = ToastXml $title $body
            $tag = TagFor $identifier
            if ($op -eq 'deliver') {
                $toast = [Windows.UI.Notifications.ToastNotification]::new($xml)
                $toast.Tag = $tag
                $toast.Group = $Group
                $notifier.Show($toast)
                Emit @{ ok = $true; permission = $permission; delivery = 'submitted'; accepted = $true; identifier = $identifier; detail = 'the system accepted an immediate notification' }
            } else {
                $at = [double]$request.at
                $when = [DateTimeOffset]::FromUnixTimeMilliseconds([int64]([math]::Round($at * 1000)))
                if ($when -le [DateTimeOffset]::UtcNow.AddSeconds(1)) {
                    Emit @{ ok = $false; permission = $permission; delivery = 'unavailable'; accepted = $false; identifier = $identifier; detail = 'the notification time is not in the future' }
                    exit 0
                }
                foreach ($existing in @($notifier.GetScheduledToastNotifications())) {
                    if ($existing.Tag -eq $tag -and $existing.Group -eq $Group) {
                        $notifier.RemoveFromSchedule($existing)
                    }
                }
                $scheduled = [Windows.UI.Notifications.ScheduledToastNotification]::new($xml, $when)
                $scheduled.Tag = $tag
                $scheduled.Group = $Group
                # Windows drops a scheduled toast that cannot be presented inside
                # this window. A long outage must not surface the reminder later.
                $scheduled.ExpirationTime = $when.AddMinutes(15)
                $notifier.AddToSchedule($scheduled)
                Emit @{
                    ok = $true
                    permission = $permission
                    delivery = 'os_scheduled'
                    accepted = $true
                    identifier = $identifier
                    detail = 'Windows accepted a scheduled toast. If it cannot present the toast within 15 minutes of the scheduled time, Windows drops it. Whether it was shown is not known.'
                }
            }
        }
        'cancel' {
            $identifier = [string]$request.id
            if ([string]::IsNullOrWhiteSpace($identifier)) {
                Emit @{ ok = $false; permission = $permission; delivery = 'unavailable'; accepted = $false; identifier = ''; detail = 'cancel needs an identifier' }
                exit 0
            }
            $tag = TagFor $identifier
            foreach ($existing in @($notifier.GetScheduledToastNotifications())) {
                if ($existing.Tag -eq $tag -and $existing.Group -eq $Group) {
                    $notifier.RemoveFromSchedule($existing)
                }
            }
            try {
                [Windows.UI.Notifications.ToastNotificationManager]::History.Remove($tag, $Group, $Aumid)
            } catch {}
            Emit @{ ok = $true; permission = $permission; delivery = 'unavailable'; accepted = $true; identifier = $identifier; detail = 'pending notification removed' }
        }
        'pending' {
            $ids = @()
            foreach ($existing in @($notifier.GetScheduledToastNotifications())) {
                if ($existing.Group -eq $Group) { $ids += [string]$existing.Tag }
            }
            Emit @{ ok = $true; permission = $permission; delivery = 'unavailable'; accepted = $true; identifier = ''; detail = ($ids -join "`n") }
        }
        default {
            Emit @{ ok = $false; permission = 'unknown'; delivery = 'unavailable'; accepted = $false; identifier = ''; detail = 'unknown notification operation' }
            exit 2
        }
    }
} catch {
    Emit @{ ok = $false; permission = 'unknown'; delivery = 'unavailable'; accepted = $false; identifier = ''; detail = $_.Exception.Message }
    exit 1
}
