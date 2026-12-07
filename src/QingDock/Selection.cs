using System.ComponentModel;
using System.Runtime.InteropServices;
using System.Text;
using System.Windows.Automation;
using QingDock.Core;

namespace QingDock;

internal static class Selection
{
    const int MaxChars = 16_000;
    private static Task<string?>? _pendingAutomation;

    internal static async Task<(string Text, string Note)> CaptureAsync(IntPtr ourWindow, bool fallback)
    {
        nint source = GetForegroundWindow();
        if (source == 0 || source == ourWindow) return ("", "先在别的窗口选中文字，再按划词键。");
        if (_pendingAutomation is not { IsCompleted:false })
        {
            _pendingAutomation = Task.Run(() => {
                try
                {
                    var el = AutomationElement.FocusedElement;
                    if (el is null || el.Current.IsPassword) return null;
                    if (!el.TryGetCurrentPattern(TextPattern.Pattern,out var pattern)) return "";
                    var ranges = ((TextPattern)pattern).GetSelection();
                    var result = new StringBuilder();
                    foreach (var range in ranges)
                    {
                        if (result.Length >= MaxChars) break;
                        var bit = range.GetText(MaxChars - result.Length);
                        if (!string.IsNullOrWhiteSpace(bit)) result.Append(bit);
                    }
                    return result.ToString().Trim();
                }
                catch { return ""; }
            });
            var limit = Task.Delay(220);
            if (await Task.WhenAny(_pendingAutomation,limit) == _pendingAutomation)
            {
                var captured = await _pendingAutomation;
                if (captured is null) return ("","不从密码字段或未识别的输入框取词。");
                if (GetForegroundWindow() != source) return ("","前台窗口已切换，没有读取。");
                if (captured.Length != 0) return (captured,"已读取选中文字");
            }
            else return ("","读取选区超时。请手动复制，打开面板后粘贴。");
        }
        else return ("","源应用的读取仍未结束。请手动复制并粘贴。");
        if (!fallback) return ("","源应用未提供可读取的文本选区。也可以手动复制并粘贴。");

        // Do not touch the clipboard if it contains anything that cannot be preserved exactly.
        if (!Snapshot(ourWindow,out var before,out var original))
            return ("","剪贴板正忙或含非纯文本格式。为保留原内容，请手动复制并粘贴。");
        for (int i=0; i<30 && ModifiersDown(); i++) await Task.Delay(10);
        if (ModifiersDown() || GetForegroundWindow() != source || GetClipboardSequenceNumber() != before)
            return ("","请松开快捷键，在原窗口重试。");
        GetWindowThreadProcessId(source, out var sourcePid);
        if (!CopyShortcut()) return ("","无法向原窗口发送复制键。请手动复制并粘贴。");
        var until = Environment.TickCount64 + 440;
        while (Environment.TickCount64 < until)
        {
            await Task.Delay(16);
            uint seq = GetClipboardSequenceNumber();
            if (seq == before) continue;
            if (!OpenClipboard(ourWindow)) continue;
            try
            {
                GetWindowThreadProcessId(GetClipboardOwner(),out var copiedPid);
                if (GetClipboardSequenceNumber() != seq || copiedPid != sourcePid)
                    return ("","剪贴板由另一个进程修改，没有读取或覆盖。");
                string value = "";
                if (IsClipboardFormatAvailable(13))
                {
                    // Synthesize Unicode if the source only provided another text encoding.
                    var handle = GetClipboardData(13);
                    var size = (int)Math.Min((nuint)(MaxChars * 2 + 2), GlobalSize(handle));
                    var pointer = handle != 0 ? GlobalLock(handle) : 0;
                    if (pointer != 0)
                    {
                        try
                        {
                            byte[] data = new byte[size - size%2];
                            Marshal.Copy(pointer,data,0,data.Length);
                            value = Encoding.Unicode.GetString(data).Split('\0')[0].Trim();
                        }
                        finally { GlobalUnlock(handle); }
                    }
                }
                Restore(original);
                if (GetForegroundWindow() != source) return ("","窗口已切换，没有使用选区。");
                return (value,value.Length == 0 ? "没有复制到文本。可以手动粘贴。" : "已读取选中文字，并恢复原剪贴板");
            }
            finally { CloseClipboard(); }
        }
        return ("","没有复制到文本。可手动复制后粘贴到面板。");
    }

    private record Clip(uint Format, byte[] Bytes);
    private static bool Snapshot(IntPtr hwnd, out uint seq, out List<Clip> saved)
    {
        seq = 0; saved = [];
        if (!OpenClipboard(hwnd)) return false;
        try
        {
            uint f = 0;
            while ((f = EnumClipboardFormats(f)) != 0)
            {
                if (f is not (1 or 7 or 13 or 16)) return false;
                var h = GetClipboardData(f);
                var n = GlobalSize(h);
                if (h == 0 || n == 0 || n > 1_048_576) return false;
                var p = GlobalLock(h);
                if (p == 0) return false;
                try
                {
                    byte[] bytes = new byte[(int)n];
                    Marshal.Copy(p,bytes,0,bytes.Length); saved.Add(new(f,bytes));
                }
                finally { GlobalUnlock(h); }
            }
            seq = GetClipboardSequenceNumber();
            return true;
        }
        finally { CloseClipboard(); }
    }

    private static void Restore(List<Clip> clips)
    {
        var blocks = new List<(uint Format, nint Handle)>();
        try
        {
            foreach (var clip in clips)
            {
                var h = GlobalAlloc(2,(nuint)clip.Bytes.Length);
                if (h == 0) throw new Win32Exception();
                blocks.Add((clip.Format,h));
                var p = GlobalLock(h);
                if (p == 0) throw new Win32Exception();
                try { Marshal.Copy(clip.Bytes,0,p,clip.Bytes.Length); } finally { GlobalUnlock(h); }
            }
            if (!EmptyClipboard()) throw new Win32Exception();
            for (int i=0; i<blocks.Count; i++)
            {
                var b = blocks[i];
                if (SetClipboardData(b.Format,b.Handle) == 0) throw new Win32Exception();
                blocks[i] = (b.Format,0);
            }
        }
        finally { foreach (var b in blocks) if (b.Handle != 0) GlobalFree(b.Handle); }
    }

    private static bool ModifiersDown() => new[] { 0x11,0x12,0x10,0x5b,0x5c }.Any(k=>(GetAsyncKeyState(k)&0x8000) != 0);
    private static bool CopyShortcut()
    {
        static Input Key(ushort v, uint flags = 0) => new() { Type=1, Data=new InputData{ Key=new KeyInput{VKey=v, Flags=flags}}};
        Input[] keys = [Key(0x11),Key(0x43),Key(0x43,2),Key(0x11,2)];
        uint sent = SendInput((uint)keys.Length,keys,Marshal.SizeOf<Input>());
        if (sent is > 0 and < 4) SendInput(2,[Key(0x43,2),Key(0x11,2)],Marshal.SizeOf<Input>());
        return sent == 4;
    }
    [StructLayout(LayoutKind.Sequential)] private struct Input { public uint Type; public InputData Data; }
    [StructLayout(LayoutKind.Explicit)] private struct InputData { [FieldOffset(0)] public KeyInput Key; [FieldOffset(0)] public MouseInput Mouse; }
    [StructLayout(LayoutKind.Sequential)] private struct KeyInput { public ushort VKey, Scan; public uint Flags, Time; public nint Extra; }
    [StructLayout(LayoutKind.Sequential)] private struct MouseInput { public int X,Y; public uint MouseData, Flags, Time; public nint Extra; }
    [DllImport("user32.dll")] internal static extern nint GetForegroundWindow();
    [DllImport("user32.dll")] private static extern uint GetWindowThreadProcessId(nint hwnd, out uint pid);
    [DllImport("user32.dll")] private static extern nint GetClipboardOwner();
    [DllImport("user32.dll",SetLastError=true)] private static extern bool OpenClipboard(nint hwnd);
    [DllImport("user32.dll")] private static extern bool CloseClipboard();
    [DllImport("user32.dll",SetLastError=true)] private static extern bool EmptyClipboard();
    [DllImport("user32.dll")] private static extern uint GetClipboardSequenceNumber();
    [DllImport("user32.dll")] private static extern uint EnumClipboardFormats(uint current);
    [DllImport("user32.dll")] private static extern bool IsClipboardFormatAvailable(uint format);
    [DllImport("user32.dll")] private static extern nint GetClipboardData(uint format);
    [DllImport("user32.dll",SetLastError=true)] private static extern nint SetClipboardData(uint format,nint value);
    [DllImport("user32.dll")] private static extern short GetAsyncKeyState(int key);
    [DllImport("user32.dll",SetLastError=true)] private static extern uint SendInput(uint count,Input[] inputs,int size);
    [DllImport("kernel32.dll",SetLastError=true)] private static extern nint GlobalAlloc(uint flags,nuint num);
    [DllImport("kernel32.dll")] private static extern nint GlobalFree(nint h);
    [DllImport("kernel32.dll")] private static extern nint GlobalLock(nint h);
    [DllImport("kernel32.dll")] private static extern bool GlobalUnlock(nint h);
    [DllImport("kernel32.dll")] private static extern nuint GlobalSize(nint h);
}
