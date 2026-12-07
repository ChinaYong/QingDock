using System.Globalization;
using System.Net;
using System.Text;
using System.Text.Json;

namespace QingDock.Core;

public sealed record Provider(string Id, string Url, string Model, string? TokenEnv = null)
{
    public bool IsLocal => Uri.TryCreate(Url, UriKind.Absolute, out var u) && u.IsLoopback;
    public Uri Endpoint()
    {
        if (!Uri.TryCreate(Url, UriKind.Absolute, out var u) || u.UserInfo.Length > 0 || u.Fragment.Length > 0 ||
            !(u.Scheme == "https" || (u.Scheme == "http" && u.IsLoopback)))
            throw new InvalidDataException("模型地址必须是 HTTPS 或本机 HTTP，且不能在地址里写账号或密码。");
        if (string.IsNullOrWhiteSpace(Model)) throw new InvalidDataException("请填写模型名。");
        return u;
    }
}

public sealed record Preset(string Name, string Keyword, string SystemPrompt, string? Provider = null, string? WebUrl = null);
public sealed record Shortcut(string Name, string Keyword, string Path, string[]? Args = null, bool UseInput = false, bool Confirm = true);
public sealed record Settings
{
    public string LauncherHotkey { get; init; } = "Ctrl+Shift+Space";
    public string SelectionHotkey { get; init; } = "Ctrl+Alt+Q";
    public bool ClipboardFallback { get; init; } = true;
    public bool AutoTranslate { get; init; } = true;
    public bool AllowRemoteAutoTranslate { get; init; } = false;
    public string TranslationProvider { get; init; } = "local";
    public string TargetLanguage { get; init; } = "zh-CN";
    public Provider[] Providers { get; init; } = [new("local", "http://127.0.0.1:11434/v1/chat/completions", "qwen2.5:3b")];
    public Preset[] Presets { get; init; } = [
        new("翻译", "tr", "把用户给的文本翻译为简体中文，保留段落、代码和专有名词，只返回译文。", "local"),
        new("润色", "rw", "润色下方文字，保持原意和事实。输出完整改写文本，不加套话。", "local"),
        new("解释 / 总结", "ask", "用简体中文先回答要点，再补充必要细节。", "local"),
        new("在 ChatGPT 网页继续", "gpt", "", WebUrl:"https://chatgpt.com/"),
        new("在 Gemini 网页继续", "gemini", "", WebUrl:"https://gemini.google.com/")];
    public Shortcut[] Shortcuts { get; init; } = [
        new("系统资源速览", "sys", "@app/examples/system-summary.ps1", Confirm:false),
        new("统计并回显输入", "echo", "@app/examples/read-selection.ps1", UseInput:true)];
    public static readonly JsonSerializerOptions JsonOptions = new() { WriteIndented = true, PropertyNameCaseInsensitive = true, ReadCommentHandling = JsonCommentHandling.Skip, AllowTrailingCommas = true, Encoder = System.Text.Encodings.Web.JavaScriptEncoder.UnsafeRelaxedJsonEscaping };
    public static Settings Parse(string json)
    {
        var value = JsonSerializer.Deserialize<Settings>(json, JsonOptions) ?? throw new InvalidDataException("配置为空。");
        if (value.Providers is null || value.Presets is null || value.Shortcuts is null ||
            value.Providers.Any(p => p is null || string.IsNullOrWhiteSpace(p.Id)) ||
            value.Presets.Any(p => p is null || string.IsNullOrWhiteSpace(p.Name) || string.IsNullOrWhiteSpace(p.Keyword) || p.SystemPrompt is null) ||
            value.Shortcuts.Any(s => s is null || string.IsNullOrWhiteSpace(s.Name) || string.IsNullOrWhiteSpace(s.Path) || string.IsNullOrWhiteSpace(s.Keyword) || (s.Args?.Any(a => a is null) ?? false)) ||
            string.IsNullOrWhiteSpace(value.TranslationProvider) || string.IsNullOrWhiteSpace(value.TargetLanguage))
            throw new InvalidDataException("配置有缺失字段或空条目。");
        if (value.Providers.Select(p=>p.Id).Distinct(StringComparer.OrdinalIgnoreCase).Count() != value.Providers.Length)
            throw new InvalidDataException("模型连接 ID 不能重复。");
        var keywords = value.Presets.Select(p => p.Keyword).Concat(value.Shortcuts.Select(s => s.Keyword));
        if (keywords.Distinct(StringComparer.OrdinalIgnoreCase).Count() != value.Presets.Length + value.Shortcuts.Length ||
            keywords.Any(k=>k.Any(c=>char.IsWhiteSpace(c) || c == '>')))
            throw new InvalidDataException("预设和指令的关键字不能重复，也不能包含空格或 >。");
        return value;
    }
    public Provider FindProvider(string? id) => Providers.FirstOrDefault(p=>string.Equals(p.Id,id,StringComparison.OrdinalIgnoreCase))
        ?? throw new InvalidDataException("找不到模型连接，请检查配置。");
    public static bool ShouldTranslate(string text, string target)
    {
        int han = 0, latin = 0, letters = 0;
        foreach (var r in text.EnumerateRunes())
        {
            if (!Rune.IsLetter(r)) continue;
            letters++;
            if (r.Value is >= 0x3400 and <= 0x9fff or >= 0x20000 and <= 0x323af) han++;
            if (r.Value is >= 0x41 and <= 0x7a && r.Value is not (>= 0x5b and <= 0x60) || r.Value is >= 0x00c0 and <= 0x024f) latin++;
        }
        string v = text.Trim();
        if (letters < 4 || v.Length > 4000 || Uri.TryCreate(v,UriKind.Absolute,out var u) && u.Scheme is "http" or "https"
            || v.Contains("://") && !v.Any(char.IsWhiteSpace) || v.StartsWith("-----BEGIN",StringComparison.OrdinalIgnoreCase)
            || v.Contains('`') || v.StartsWith('{') || v.StartsWith('<') || v.Contains("=>") || v.Contains(@"\") ||
            v.Split('\n').Any(line=>line.TrimEnd().EndsWith(';'))) return false;
        bool hasWords = v.Any(char.IsWhiteSpace) || v.Any(c=>c >= 0x2e80);
        if (!hasWords) return false; // don't send arbitrary tokens, IDs or passwords
        if (target.StartsWith("zh",StringComparison.OrdinalIgnoreCase)) return han == 0 && (latin * 2 >= letters || letters >= 8);
        if (target.StartsWith("en",StringComparison.OrdinalIgnoreCase)) return han * 2 >= letters;
        return false; // unknown target: manual action only
    }
    public static (string key, string input) SplitKeyword(string query)
    {
        query = query.TrimStart();
        int i = 0;
        while (i < query.Length && !char.IsWhiteSpace(query[i])) i++;
        return (query[..i],i == query.Length ? "" : query[i..].TrimStart());
    }
    public static int Rank(string value, string query)
    {
        if (value.Equals(query,StringComparison.OrdinalIgnoreCase)) return 100;
        if (value.StartsWith(query,StringComparison.OrdinalIgnoreCase)) return 80;
        if (value.Contains(query,StringComparison.OrdinalIgnoreCase)) return 50;
        return -1;
    }
}
