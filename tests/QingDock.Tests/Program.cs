using System.Net;
using System.Text;
using System.Text.Json;
using QingDock.Core;

int passed = 0;
void Check(bool valid,string name)
{
    if (!valid) throw new Exception("FAIL " + name);
    passed++; Console.WriteLine("PASS "+name);
}
async Task Throws<T>(Func<Task> operation,string name) where T:Exception
{
    try {await operation();}catch(T){Check(true,name);return;}
    throw new Exception("FAIL "+name+" (missing "+typeof(T).Name+")");
}
Check(Settings.ShouldTranslate("The package has shipped.","zh-CN"),"English to Chinese");
Check(!Settings.ShouldTranslate("联系人主要使用中文和 English","zh-CN"),"mixed Han already readable");
Check(!Settings.ShouldTranslate("https://example.com/account","zh-CN"),"skip URL");
Check(!Settings.ShouldTranslate("ABC12345-KEY","zh-CN"),"skip token");
Check(!Settings.ShouldTranslate("var url = get();","zh-CN"),"skip simple code");
Check(Settings.ShouldTranslate("这个模型有点慢。","en-US"),"Chinese to English");
Check(!Settings.ShouldTranslate("The package has shipped.","fr"),"unknown target requires manual action");
Check(Settings.SplitKeyword("rw   好好写") == ("rw","好好写"),"launcher keyword + input");
Check(Settings.Rank("Notepad","note") == 80 && Settings.Rank("notepad","NOTEPAD") == 100,"launcher prioritizes exact match");
var settings=new Settings();
var parsed=Settings.Parse(JsonSerializer.Serialize(settings,Settings.JsonOptions));
Check(parsed.FindProvider("LOCAL").IsLocal && parsed.Providers.Length==1 && !parsed.AllowRemoteAutoTranslate,"round trip, remote auto off");
await Throws<InvalidDataException>(()=>Task.FromResult(Settings.Parse("""{"Presets":[null]}""")),"reject malformed entries");
await Throws<InvalidDataException>(()=>Task.FromResult(Settings.Parse("""{"Presets":[{"name":"same","keyword":"sys","systemPrompt":""}]}""")),"reject duplicate keywords");
await Throws<InvalidDataException>(()=>Task.FromResult(new Provider("x","http://example.com/v1","m").Endpoint()),"deny cleartext remote");
await Throws<InvalidDataException>(()=>Task.FromResult(new Provider("x","https://a:b@example.com/v1","m").Endpoint()),"reject credentials in URL");
var local=parsed.FindProvider("local");
var msgs = new ChatMessage[] {new("system","Translate."),new("user","hello")};
using var fake = new HttpClient(new Fake(async (req,ct)=>{
    using var json=JsonDocument.Parse(await req.Content!.ReadAsStringAsync(ct));
    Check(req.Method==HttpMethod.Post && req.RequestUri==local.Endpoint() && json.RootElement.GetProperty("messages")[1].GetProperty("content").GetString()=="hello", "posts typed message to configured endpoint");
    return new HttpResponseMessage(HttpStatusCode.OK){Content=new StringContent(
        "data: {\"choices\":[{\"delta\":{\"content\":\"你好\"}}]}\n\ndata: {\"choices\":[{\"delta\":{\"content\":\"，世界\"}}]}\n\ndata: [DONE]\n\n",Encoding.UTF8,"text/event-stream")};
}));
var chunks=new List<string>();
Check(await new ChatClient(fake).AskAsync(local,msgs,chunks.Add,default)=="你好，世界" && chunks.Count==2,"full result and streaming callback");
using var jsonReply=new HttpClient(new Fake((_,_)=>Task.FromResult(new HttpResponseMessage(HttpStatusCode.OK){Content=new StringContent("""{"choices":[{"message":{"content":"完整文本"}}]}""",Encoding.UTF8,"application/json")})));
Check(await new ChatClient(jsonReply).AskAsync(local,msgs,null,default)=="完整文本","JSON fallback");
using var deny=new HttpClient(new Fake((_,_)=>Task.FromResult(new HttpResponseMessage(HttpStatusCode.Unauthorized))));
await Throws<HttpRequestException>(()=>new ChatClient(deny).AskAsync(local,msgs,null,default),"non-OK response");
using var shortReply=new HttpClient(new Fake((_,_)=>Task.FromResult(new HttpResponseMessage(HttpStatusCode.OK){Content=new StringContent("data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n",Encoding.UTF8,"text/event-stream")})));
await Throws<InvalidDataException>(()=>new ChatClient(shortReply).AskAsync(local,msgs,null,default),"incomplete stream cannot be counted as success");
using var wait=new HttpClient(new Fake(async (_,ct)=>{await Task.Delay(Timeout.Infinite,ct);return new HttpResponseMessage(HttpStatusCode.OK);}));
using var cancel=new CancellationTokenSource(TimeSpan.FromMilliseconds(30));
await Throws<OperationCanceledException>(()=>new ChatClient(wait).AskAsync(local,msgs,null,cancel.Token),"cancellation propagated");
Console.WriteLine($"{passed} checks passed.");
sealed class Fake(Func<HttpRequestMessage,CancellationToken,Task<HttpResponseMessage>> handle):HttpMessageHandler
{
    protected override Task<HttpResponseMessage> SendAsync(HttpRequestMessage req,CancellationToken ct)=>handle(req,ct);
}
