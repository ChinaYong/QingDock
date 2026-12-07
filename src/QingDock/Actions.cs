using System.IO;
using Shortcut = QingDock.Core.Shortcut;
using System.Diagnostics;
using System.Text;
using QingDock.Core;

namespace QingDock;

internal static class Actions
{
    internal static List<(string Name,string Path)> Apps()
    {
        var output = new Dictionary<string,string>(StringComparer.OrdinalIgnoreCase);
        foreach (var dir in new[] {Environment.GetFolderPath(Environment.SpecialFolder.Programs),Environment.GetFolderPath(Environment.SpecialFolder.CommonPrograms)})
        {
            if (!Directory.Exists(dir)) continue;
            foreach (var path in Directory.EnumerateFiles(dir,"*.lnk",new EnumerationOptions {RecurseSubdirectories=true,IgnoreInaccessible=true,AttributesToSkip=FileAttributes.ReparsePoint}))
                output.TryAdd(Path.GetFileNameWithoutExtension(path),path);
        }
        return output.Select(x=>(x.Key,x.Value)).OrderBy(x=>x.Key,StringComparer.CurrentCultureIgnoreCase).ToList();
    }

    internal static void Open(string target) => Process.Start(new ProcessStartInfo(target) { UseShellExecute = true });
    internal static void OpenWeb(string target)
    {
        if (!Uri.TryCreate(target,UriKind.Absolute,out var u) || u.Scheme != "https" || u.UserInfo.Length > 0)
            throw new InvalidDataException("浏览器预设只接受不含账号信息的 HTTPS 地址。");
        Open(u.AbsoluteUri);
    }

    internal static string ShortcutPath(Shortcut shortcut, string configDir)
    {
        string path = shortcut.Path.Replace('/',Path.DirectorySeparatorChar);
        string prefix = "@app"+Path.DirectorySeparatorChar;
        string root = Path.GetFullPath(path.StartsWith(prefix,StringComparison.Ordinal) ? AppContext.BaseDirectory : configDir);
        bool absolute = Path.IsPathFullyQualified(path);
        if (path.StartsWith(prefix,StringComparison.Ordinal)) path = path[prefix.Length..];
        path = Path.GetFullPath(path,root);
        if (!absolute && !path.StartsWith(Path.TrimEndingDirectorySeparator(root)+Path.DirectorySeparatorChar,StringComparison.OrdinalIgnoreCase))
            throw new InvalidDataException("相对指令路径不能走出指令目录。");
        if (path.StartsWith(@"\\",StringComparison.Ordinal) || !File.Exists(path))
            throw new FileNotFoundException("未找到本地指令文件。",path);
        if (!new[] {".ps1",".exe"}.Contains(Path.GetExtension(path),StringComparer.OrdinalIgnoreCase))
            throw new InvalidDataException("快捷指令支持 .ps1 与 .exe。");
        return path;
    }

    internal static async Task<(int Code,string Output)> RunAsync(Shortcut cmd,string path,string input,CancellationToken ct)
    {
        bool ps = Path.GetExtension(path).Equals(".ps1",StringComparison.OrdinalIgnoreCase);
        var start = new ProcessStartInfo(ps ? Path.Combine(Environment.SystemDirectory,"WindowsPowerShell","v1.0","powershell.exe") : path)
        {
            WorkingDirectory=Path.GetDirectoryName(path)!, UseShellExecute=false, CreateNoWindow=true,
            RedirectStandardOutput=true, RedirectStandardError=true, RedirectStandardInput=true,
            StandardOutputEncoding = Encoding.UTF8, StandardErrorEncoding = Encoding.UTF8
        };
        if (ps) foreach (var arg in new[] {"-NoLogo","-NoProfile","-NonInteractive","-File",path}) start.ArgumentList.Add(arg);
        foreach (var arg in cmd.Args ?? []) start.ArgumentList.Add(arg);
        if (cmd.UseInput) start.Environment["QINGDOCK_INPUT"] = input;
        else start.Environment.Remove("QINGDOCK_INPUT");
        using var process = Process.Start(start) ?? throw new IOException("无法启动指令。");
        process.StandardInput.Close();
        try
        {
            var stdout = ReadBounded(process.StandardOutput,ct);
            var stderr = ReadBounded(process.StandardError,ct);
            await process.WaitForExitAsync(ct);
            return (process.ExitCode,(await stdout) + (await stderr is {Length:>0} err ? "\n[stderr]\n"+err : ""));
        }
        catch (OperationCanceledException)
        {
            try { process.Kill(true); } catch (InvalidOperationException) { } catch (System.ComponentModel.Win32Exception) { }
            throw;
        }
    }

    static async Task<string> ReadBounded(StreamReader reader,CancellationToken ct)
    {
        const int cap = 100_000;
        var sb = new StringBuilder();
        var b = new char[4096];
        bool clipped = false;
        int n;
        while ((n=await reader.ReadAsync(b.AsMemory(),ct)) != 0)
        {
            int keep = Math.Min(n,cap-sb.Length);
            sb.Append(b,0,keep);
            clipped |= n > keep;
        }
        if (clipped) sb.Append("\n［超过 100,000 字符，余量已截断］");
        return sb.ToString();
    }
}
