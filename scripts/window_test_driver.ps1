param(
    [Parameter(Mandatory = $true)][int]$ProcessId,
    [ValidateSet('click', 'quick-reopen', 'close', 'metrics', 'widget', 'widget-invoke', 'widget-click', 'widget-double', 'widget-position', 'widget-menu', 'tray-visible')][string]$Action = 'metrics'
)
$ErrorActionPreference = 'Stop'

if ($Action -eq 'metrics') {
    $all = @(Get-CimInstance Win32_Process)
    $ids = @($ProcessId)
    do {
        $children = @($all | Where-Object { $_.ParentProcessId -in $ids -and $_.ProcessId -notin $ids } | ForEach-Object { [int]$_.ProcessId })
        $ids += $children
    } while ($children.Count -gt 0)
    $processes = @(Get-Process -Id $ids -ErrorAction SilentlyContinue)
    [pscustomobject]@{
        processes = $processes.Count
        webviews = @($processes | Where-Object { $_.ProcessName -eq 'msedgewebview2' }).Count
        workingSetBytes = ($processes | Measure-Object WorkingSet64 -Sum).Sum
        privateBytes = ($processes | Measure-Object PrivateMemorySize64 -Sum).Sum
    } | ConvertTo-Json -Compress
    exit
}

Add-Type @'
using System;
using System.Runtime.InteropServices;
using System.Text;
public static class TrayTestDriver {
    private delegate bool Callback(IntPtr window, IntPtr param);
    [DllImport("user32.dll")] private static extern bool EnumWindows(Callback callback, IntPtr param);
    [DllImport("user32.dll")] private static extern uint GetWindowThreadProcessId(IntPtr window, out uint processId);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] private static extern int GetClassName(IntPtr window, StringBuilder name, int count);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] private static extern int GetWindowText(IntPtr window, StringBuilder text, int count);
    public static IntPtr MainWindow(uint processId) {
        IntPtr main = IntPtr.Zero;
        EnumWindows((window, param) => {
            uint owner;
            GetWindowThreadProcessId(window, out owner);
            var title = new StringBuilder(256);
            GetWindowText(window, title, title.Capacity);
            if (owner == processId && title.ToString() == "zmk-battery-center") main = window;
            return true;
        }, IntPtr.Zero);
        return main;
    }
    public static bool Close(uint processId) {
        var main = MainWindow(processId);
        return main != IntPtr.Zero && PostMessage(main, 0x0010, UIntPtr.Zero, IntPtr.Zero);
    }
    [DllImport("user32.dll")] private static extern bool PostMessage(IntPtr window, uint message, UIntPtr wparam, IntPtr lparam);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] private static extern IntPtr FindWindowEx(IntPtr parent, IntPtr after, string name, string title);
    [DllImport("user32.dll")] private static extern bool IsWindowVisible(IntPtr window);
    public static IntPtr Taskbar() {
        return FindWindowEx(IntPtr.Zero, IntPtr.Zero, "Shell_TrayWnd", null);
    }
    public static IntPtr Widget(uint processId) {
        var bar = Taskbar();
        if (bar == IntPtr.Zero) return IntPtr.Zero;
        IntPtr child = IntPtr.Zero;
        while ((child = FindWindowEx(bar, child, "Button", null)) != IntPtr.Zero) {
            uint owner;
            GetWindowThreadProcessId(child, out owner);
            if (owner == processId && IsWindowVisible(child)) return child;
        }
        return IntPtr.Zero;
    }
    [DllImport("user32.dll")] private static extern IntPtr SetThreadDpiAwarenessContext(IntPtr context);
    [DllImport("user32.dll")] private static extern bool GetWindowRect(IntPtr hwnd, [Out] int[] rect);
    [DllImport("user32.dll")] public static extern uint GetDpiForWindow(IntPtr hwnd);
    public static int[] Bounds(IntPtr hwnd) {
        SetThreadDpiAwarenessContext(new IntPtr(-4));
        var rect = new int[4];
        if (!GetWindowRect(hwnd, rect)) throw new InvalidOperationException("Cannot read window bounds");
        return rect;
    }
    public static bool ClickWidget(IntPtr widget) {
        return PostMessage(widget, 0x0202, UIntPtr.Zero, IntPtr.Zero);
    }
    private static IntPtr Tray(uint processId) {
        IntPtr tray = IntPtr.Zero;
        EnumWindows((window, param) => {
            uint owner;
            GetWindowThreadProcessId(window, out owner);
            var name = new StringBuilder(256);
            GetClassName(window, name, name.Capacity);
            if (owner == processId && name.ToString() == "tray_icon_app") tray = window;
            return true;
        }, IntPtr.Zero);
        return tray;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct IconIdentifier {
        public uint size;
        public IntPtr window;
        public uint id;
        public Guid guid;
    }
    [DllImport("shell32.dll")] private static extern int Shell_NotifyIconGetRect(ref IconIdentifier icon, [Out] int[] rect);
    public static bool TrayVisible(uint processId) {
        // tray-icon allocates the builder ID before the native ID of the first icon.
        var icon = new IconIdentifier { window = Tray(processId), id = 2 };
        icon.size = (uint)Marshal.SizeOf(icon);
        var rect = new int[4];
        return Shell_NotifyIconGetRect(ref icon, rect) == 0 && rect[2] > rect[0] && rect[3] > rect[1];
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct ThreadInfo {
        public uint size, flags;
        public IntPtr active, focus, capture, menuOwner, moveSize, caret;
        public int left, top, right, bottom;
    }
    [DllImport("user32.dll")] private static extern bool GetGUIThreadInfo(uint id, ref ThreadInfo info);
    private static ThreadInfo Info(IntPtr window) {
        uint pid;
        var info = new ThreadInfo();
        info.size = (uint)Marshal.SizeOf(info);
        if (!GetGUIThreadInfo(GetWindowThreadProcessId(window, out pid), ref info))
            throw new InvalidOperationException("Cannot inspect GUI thread");
        return info;
    }
    private static void Key(IntPtr owner, uint key) {
        PostMessage(owner, 0x0100, new UIntPtr(key), new IntPtr(1));
        PostMessage(owner, 0x0101, new UIntPtr(key), new IntPtr(unchecked((int)0xc0000001)));
    }
    public static void CheckMenu(uint processId, IntPtr widget) {
        var tray = Tray(processId);
        PostMessage(widget, 0x0204, UIntPtr.Zero, IntPtr.Zero);
        PostMessage(widget, 0x0205, UIntPtr.Zero, IntPtr.Zero);
        if (!System.Threading.SpinWait.SpinUntil(() => Info(tray).menuOwner == tray, 3000))
            throw new InvalidOperationException("Right click did not open the widget menu");
        // Down twice to Control, Right to open it, Up to wrap to Focus taskbar widget.
        foreach (uint key in new uint[] { 0x28, 0x28, 0x27, 0x26, 0x0d }) Key(tray, key);
        if (!System.Threading.SpinWait.SpinUntil(() => Info(widget).focus == widget, 3000))
            throw new InvalidOperationException("Control > Focus taskbar widget did not focus the widget");
        PostMessage(widget, 0x007b, UIntPtr.Zero, new IntPtr(-1));
        if (!System.Threading.SpinWait.SpinUntil(() => Info(tray).menuOwner == tray, 3000))
            throw new InvalidOperationException("Keyboard menu did not open");
        Key(tray, 0x1b);
        if (!System.Threading.SpinWait.SpinUntil(() => Info(tray).menuOwner == IntPtr.Zero && Info(widget).focus == widget, 3000))
            throw new InvalidOperationException("Escape did not return focus to the widget");
    }

    public static bool Click(uint processId) {
        var widget = Widget(processId);
        if (widget != IntPtr.Zero) return ClickWidget(widget);
        var tray = Tray(processId);
        // tray-icon uses message 6002 for shell mouse events.
        return tray != IntPtr.Zero && PostMessage(tray, 6002, UIntPtr.Zero, new IntPtr(0x0202));
    }
}
'@
if ($Action -eq 'tray-visible') {
    Write-Output ([TrayTestDriver]::TrayVisible([uint32]$ProcessId))
    exit
}
if ($Action -like 'widget*') {
    $widget = [TrayTestDriver]::Widget([uint32]$ProcessId)
    if ($Action -eq 'widget') {
        if ($widget -ne [IntPtr]::Zero) { Write-Output $widget.ToInt64() }
    } elseif ($widget -eq [IntPtr]::Zero) {
        throw "No visible widget for process $ProcessId"
    } elseif ($Action -eq 'widget-menu') {
        [TrayTestDriver]::CheckMenu([uint32]$ProcessId, $widget)
    } elseif ($Action -eq 'widget-position') {
        $main = [TrayTestDriver]::MainWindow([uint32]$ProcessId)
        $bar = [TrayTestDriver]::Bounds([TrayTestDriver]::Taskbar())
        [pscustomobject]@{
            vertical = ($bar[3] - $bar[1]) -gt ($bar[2] - $bar[0])
            widget = [TrayTestDriver]::Bounds($widget)
            dpi = [TrayTestDriver]::GetDpiForWindow($widget)
            window = [TrayTestDriver]::Bounds($main)
        } | ConvertTo-Json -Compress
    } elseif ($Action -in 'widget-click', 'widget-double') {
        $clickedAt = [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()
        if (-not [TrayTestDriver]::ClickWidget($widget)) { throw "Widget click failed" }
        if ($Action -eq 'widget-double' -and -not [TrayTestDriver]::ClickWidget($widget)) {
            throw "Second widget click failed"
        }
        Write-Output $clickedAt
    } else {
        Add-Type -AssemblyName UIAutomationClient
        $button = [System.Windows.Automation.AutomationElement]::FromHandle($widget)
        if ($button.Current.Name -notlike '*ZMK Battery Center*') { throw "Missing accessible widget name" }
        $button.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke()
    }
    exit
}
$clickedAt = [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()
if ($Action -eq 'close') {
    if (-not [TrayTestDriver]::Close([uint32]$ProcessId)) {
        throw "No main window found for process $ProcessId"
    }
} else {
    if (-not [TrayTestDriver]::Click([uint32]$ProcessId)) {
        throw "No tray window found for process $ProcessId"
    }
    if ($Action -eq 'quick-reopen') {
        Start-Sleep -Milliseconds 300
        if (-not [TrayTestDriver]::Click([uint32]$ProcessId)) {
            throw "Failed to reopen main window for process $ProcessId"
        }
    }
}
Write-Output $clickedAt
