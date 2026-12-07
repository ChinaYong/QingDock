using System.Net.Http.Headers;
using System.Net.Http.Json;
using System.Text.Json;

namespace QingDock.Core;

public sealed record ChatMessage(string Role, string Content);

public sealed class ChatClient(HttpClient http)
{
    public static HttpClient NewHttp() => new(new HttpClientHandler { AllowAutoRedirect = false, UseCookies = false }) { Timeout = Timeout.InfiniteTimeSpan };
    private const int MaxAnswer = 160_000;
    public async Task<string> AskAsync(Provider provider, IReadOnlyList<ChatMessage> messages, Action<string>? onDelta, CancellationToken ct)
    {
        var endpoint = provider.Endpoint();
        using var req = new HttpRequestMessage(HttpMethod.Post, endpoint);
        if (!string.IsNullOrWhiteSpace(provider.TokenEnv))
        {
            var token = Environment.GetEnvironmentVariable(provider.TokenEnv);
            if (string.IsNullOrWhiteSpace(token)) throw new InvalidDataException($"未找到 API 密钥环境变量：{provider.TokenEnv}。");
            req.Headers.Authorization = new AuthenticationHeaderValue("Bearer", token.Trim());
        }
        req.Content = JsonContent.Create(new {model = provider.Model, stream = true, messages});
        using var response = await http.SendAsync(req, HttpCompletionOption.ResponseHeadersRead, ct);
        if (!response.IsSuccessStatusCode)
            throw new HttpRequestException($"接口返回 HTTP {(int)response.StatusCode}。检查模型、地址或授权。");
        using var stream = await response.Content.ReadAsStreamAsync(ct);
        var answer = new System.Text.StringBuilder();
        void Add(string? chunk)
        {
            if (string.IsNullOrEmpty(chunk)) return;
            if (answer.Length + chunk.Length > MaxAnswer) throw new InvalidDataException("回答超过显示上限；已保留收到的部分。");
            answer.Append(chunk);
            onDelta?.Invoke(chunk);
        }
        if (response.Content.Headers.ContentType?.MediaType == "text/event-stream")
        {
            using var reader = new StreamReader(stream);
            bool finished = false;
            while (await reader.ReadLineAsync(ct) is { } line)
            {
                if (!line.StartsWith("data:",StringComparison.Ordinal)) continue;
                var body = line[5..].Trim();
                if (body == "[DONE]") { finished = true; break; }
                if (body.Length == 0) continue;
                using var doc = JsonDocument.Parse(body);
                if (doc.RootElement.TryGetProperty("error",out _)) throw new InvalidDataException("模型在流式响应中返回错误。");
                if (doc.RootElement.TryGetProperty("choices",out var choices) && choices.GetArrayLength() > 0)
                {
                    var first = choices[0];
                    if (first.TryGetProperty("delta",out var delta) && delta.TryGetProperty("content",out var content) && content.ValueKind == JsonValueKind.String)
                        Add(content.GetString());
                    if (first.TryGetProperty("finish_reason",out var reason) && reason.ValueKind == JsonValueKind.String) finished = true;
                }
            }
            if (!finished) throw new InvalidDataException("连接在回答完成前结束；已保留收到的部分。");
        }
        else
        {
            using var reader = new StreamReader(stream);
            var buffer = new char[8192];
            var body = new System.Text.StringBuilder();
            int count;
            while ((count = await reader.ReadAsync(buffer.AsMemory(),ct)) > 0)
            {
                body.Append(buffer,0,count);
                if (body.Length > 1_000_000) throw new InvalidDataException("接口返回内容过大。");
            }
            using var doc = JsonDocument.Parse(body.ToString());
            var content = doc.RootElement.GetProperty("choices")[0].GetProperty("message").GetProperty("content");
            if (content.ValueKind == JsonValueKind.String) Add(content.GetString());
        }
        if (answer.Length == 0) throw new InvalidDataException("模型没有返回可显示的回答。");
        return answer.ToString();
    }
}
