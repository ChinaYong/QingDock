using System.Net.Http;
using System.IO;
using Shortcut = QingDock.Core.Shortcut;
using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Text;
using System.Text.Json;
using QingDock.Core;

namespace QingDock;

internal static class Program
{
    [STAThread]
    static void Main()
    {
        using var single = new Mutex(true,@"Local\QingDock.DirectLauncher",out bool acquired);
        if (!acquired) { MessageBox.Show("轻坞已在运行。请从系统托盘打开。","轻坞"); return; }
        ApplicationConfiguration.Initialize();
        Application.SetUnhandledExceptionMode(UnhandledExceptionMode.CatchException);
        Application.ThreadException += (_,e) => MessageBox.Show("操作没有完成。\n"+e.Exception.GetType().Name,"轻坞",MessageBoxButtons.OK,MessageBoxIcon.Warning);
        Application.Run(new Dock());
    }
}

internal sealed class Dock : Form
{
    static readonly Color Ink = Color.FromArgb(29,42,55), Fog = Color.FromArgb(241,246,248), Teal = Color.FromArgb(8,96,96), Mist = Color.FromArgb(215,236,230), Muted = Color.FromArgb(82,100,115);
    readonly Label _title = new() { Text="轻坞  /  QingDock", Font=new Font("Segoe UI",19,FontStyle.Bold), AutoSize=true, ForeColor=Ink,Margin=new(0,0,0,2) };
    readonly Label _sub = new() { AutoSize=false, ForeColor=Muted, Dock=DockStyle.Fill, AutoEllipsis=true, Margin=new(0,3,0,0) };
    readonly Label _status = new() { AutoSize=false, ForeColor=Muted, Dock=DockStyle.Fill,AutoEllipsis=true,Margin=new(0,3,0,0) };
    readonly TextBox _search = new() { Dock=DockStyle.Fill, BorderStyle=BorderStyle.FixedSingle, PlaceholderText="搜索应用 / 输入预设关键字 + 内容" };
    readonly TextBox _input = new() { Dock=DockStyle.Fill, Multiline=true, ScrollBars=ScrollBars.Vertical, BorderStyle=BorderStyle.FixedSingle, PlaceholderText="输入或粘贴内容", MaxLength=16_000, AcceptsReturn=true };
    readonly TextBox _answer = new() { Dock=DockStyle.Fill, Multiline=true, ScrollBars=ScrollBars.Vertical, BorderStyle=BorderStyle.FixedSingle, ReadOnly=true,BackColor=Color.White, ShortcutsEnabled=true,MaxLength=0 };
    readonly ListBox _list = new() { Dock=DockStyle.Fill, BorderStyle=BorderStyle.FixedSingle, IntegralHeight=false, BackColor=Color.White,ForeColor=Ink };
    readonly TableLayoutPanel _layout = new() { Dock=DockStyle.Fill,Padding=new Padding(20,15,20,12),RowCount=7,ColumnCount=1,BackColor=Fog };
    readonly FlowLayoutPanel _topBar = new() { Dock=DockStyle.Fill, WrapContents=false, AutoScroll=true, Margin=Padding.Empty };
    readonly FlowLayoutPanel _actionBar = new() { Dock=DockStyle.Fill, WrapContents=false, AutoScroll=true, Margin=Padding.Empty };
    readonly Panel _editor = new() { Dock=DockStyle.Fill, Margin=Padding.Empty };
    readonly Panel _body = new() { Dock=DockStyle.Fill, Margin=new(0,5,0,4) };
    readonly NotifyIcon _tray;
    readonly Icon _icon;
    readonly HttpClient _http = ChatClient.NewHttp();
    readonly string _configDir, _configFile;
    Settings _settings = new();
    List<(string Name,string Path)> _apps = [];
    bool _rebuilding, _exiting, _capturing, _registered;
    int _view;
    CancellationTokenSource? _job;
    Preset? _agent;
    string _result = "", _rawAnswer = "", _titleForResult = "结果";
    string _selectionDraft = "", _answerDraft = "";
    readonly List<ChatMessage> _history = [];
    Button _send = null!, _cancel = null!;

    enum Kind { Preset, Shortcut, App, Translate, Settings }
    sealed record Entry(string Label, Kind Kind, object Value, string Input = "") { public override string ToString()=>Label; }

    public Dock()
    {
        Text = "轻坞 · QingDock"; AutoScaleMode=AutoScaleMode.Dpi; ClientSize=new(730,580); MinimumSize=new(610,490);
        StartPosition=FormStartPosition.CenterScreen; KeyPreview=true; ShowInTaskbar=false; TopMost=true;
        Font = new Font("Microsoft YaHei UI",10); BackColor=Fog; ForeColor=Ink; DoubleBuffered=true;
        _configDir=File.Exists(Path.Combine(AppContext.BaseDirectory,"portable.flag")) ? AppContext.BaseDirectory :
            Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),"QingDock");
        _configFile=Path.Combine(_configDir,"config.json");
        _icon = new Icon(typeof(Dock).Assembly.GetManifestResourceStream("QingDock.icon")!);
        Icon = _icon;
        var menu = new ContextMenuStrip();
        menu.Items.Add("打开启动器",null,(_,_)=>ShowLauncher(true));
        menu.Items.Add("打开配置",null,(_,_)=>Safe(ShowConfig));
        menu.Items.Add("重载配置与应用列表",null,(_,_)=>Reload(true));
        menu.Items.Add("退出轻坞",null,(_,_)=>{ _exiting=true; Close(); });
        _tray=new NotifyIcon { Icon=_icon, Visible=true, Text="轻坞 QingDock",ContextMenuStrip=menu };
        _tray.DoubleClick+=(_,_)=>ShowLauncher(true);
        _layout.RowStyles.Add(new(SizeType.Absolute,42)); // title
        _layout.RowStyles.Add(new(SizeType.Absolute,42)); // navigation
        _layout.RowStyles.Add(new(SizeType.Absolute,30)); // hint
        _layout.RowStyles.Add(new(SizeType.Absolute,40)); // input
        _layout.RowStyles.Add(new(SizeType.Percent,100)); // main content
        _layout.RowStyles.Add(new(SizeType.Absolute,46)); // actions
        _layout.RowStyles.Add(new(SizeType.Absolute,24)); // status
        _layout.Controls.Add(_title,0,0); _layout.Controls.Add(_topBar,0,1); _layout.Controls.Add(_sub,0,2);
        _editor.Controls.Add(_input); _editor.Controls.Add(_search); _layout.Controls.Add(_editor,0,3); _layout.Controls.Add(_body,0,4);
        _layout.Controls.Add(_actionBar,0,5); _layout.Controls.Add(_status,0,6); Controls.Add(_layout);
        _body.Controls.Add(_answer); _body.Controls.Add(_list);
        AddButton(_topBar,"启动器",()=>ShowLauncher());
        AddButton(_topBar,"选区 / 输入",()=>ShowSelection(_view == 1 ? _input.Text : _selectionDraft, "在这里粘贴文本，或在其他窗口按划词快捷键。"));
        AddButton(_topBar,"结果",()=>ShowResult());
        AddButton(_topBar,"设置",ShowConfig);
        _search.TextChanged+=(_,_)=>{if (!_rebuilding && _view==0) RebuildList();};
        _list.DoubleClick+=(_,_)=>_ = ActivateEntry();
        _list.KeyDown+=(_,e)=>{if(e.KeyCode==Keys.Enter){ e.SuppressKeyPress=true; _=ActivateEntry();}};
        _search.KeyDown+=(_,e)=>{
            if(e.KeyCode is Keys.Up or Keys.Down && _list.Items.Count>0)
            { _list.SelectedIndex=Math.Clamp(_list.SelectedIndex+(e.KeyCode==Keys.Down?1:-1),0,_list.Items.Count-1);e.SuppressKeyPress=true; }
            if(e.KeyCode==Keys.Enter){e.SuppressKeyPress=true; _=ActivateEntry();}
        };
        KeyDown+=(_,e)=>{
            if(e.KeyCode==Keys.Escape){Hide();e.SuppressKeyPress=true;}
            else if(e.Control && e.KeyCode==Keys.Enter && _view==2 && _input.Focused)
            {e.SuppressKeyPress=true; _=SendFollowup();}
        };
        FormClosing+=(_,e)=>{if(!_exiting && e.CloseReason==CloseReason.UserClosing){e.Cancel=true;Hide();}};
        Reload(false);
        ShowLauncher();
    }

    protected override void OnHandleCreated(EventArgs e) { base.OnHandleCreated(e); if(_tray != null) Bind(); }
    protected override void OnHandleDestroyed(EventArgs e) { if(_registered) Unbind(); base.OnHandleDestroyed(e); }
    protected override void OnShown(EventArgs e) {base.OnShown(e); if (!_registered) Bind();}
    protected override void Dispose(bool disposing)
    {
        if(disposing)
        {
            Unbind(); _job?.Cancel(); _tray.Visible=false; var menu=_tray.ContextMenuStrip; _tray.Dispose(); menu?.Dispose(); _icon.Dispose(); _http.Dispose();
        }
        base.Dispose(disposing);
    }

    static bool ParseHotkey(string? raw,out uint mods,out uint vk)
    {
        mods=0x4000; vk=0;
        var parts=(raw??"").Split('+',StringSplitOptions.TrimEntries|StringSplitOptions.RemoveEmptyEntries);
        if(parts.Length<2) return false;
        foreach(string p in parts[..^1])
        {
            uint m=p.ToUpperInvariant() switch { "CTRL"=>2u,"ALT"=>1u,"SHIFT"=>4u,"WIN"=>8u,_=>0u};
            if(m==0 || (mods&m)!=0) return false; mods|=m;
        }
        if(!Enum.TryParse<Keys>(parts[^1],true,out var key)) return false;
        if (!(key is >= Keys.A and <= Keys.Z or >= Keys.D0 and <= Keys.D9 or >= Keys.F1 and <= Keys.F24 or Keys.Space)) return false;
        vk=(uint)key; return true;
    }
    void Bind()
    {
        if(!IsHandleCreated)return;
        Unbind();
        bool a=ParseHotkey(_settings.LauncherHotkey,out uint am,out uint ak) && RegisterHotKey(Handle,1,am,ak);
        bool b=ParseHotkey(_settings.SelectionHotkey,out uint bm,out uint bk) && RegisterHotKey(Handle,2,bm,bk);
        _registered=true;
        if(!a || !b) SetStatus("部分快捷键无效或被占用。可用托盘打开，或在配置中修改。");
    }
    void Unbind() {if(_registered && IsHandleCreated){UnregisterHotKey(Handle,1);UnregisterHotKey(Handle,2);} _registered=false;}
    protected override void WndProc(ref Message m)
    {
        if(m.Msg==0x0312)
        {
            if(m.WParam.ToInt64()==1) { if(Visible && ContainsFocus && _view==0) Hide(); else ShowLauncher(true); }
            if(m.WParam.ToInt64()==2) _=CaptureSelection();
        }
        base.WndProc(ref m);
    }
    [DllImport("user32.dll",SetLastError=true)] static extern bool RegisterHotKey(nint h,int id,uint mods,uint key);
    [DllImport("user32.dll",SetLastError=true)] static extern bool UnregisterHotKey(nint h,int id);
    void Reload(bool report)
    {
        try
        {
            Directory.CreateDirectory(_configDir);
            if(File.Exists(_configFile)) _settings=Settings.Parse(File.ReadAllText(_configFile,Encoding.UTF8));
            if(report) SetStatus("配置与应用列表已重载。");
        }
        catch(Exception e){SetStatus("配置未重载，继续使用旧配置："+e.Message);}
        if(IsHandleCreated) Bind();
        try{_apps=Actions.Apps();}catch{_apps=[];SetStatus("未能读取开始菜单；AI 和快捷指令仍可用。");}
        RebuildList();
    }
    void ShowConfig()
    {
        Directory.CreateDirectory(_configDir);
        if(!File.Exists(_configFile)) File.WriteAllText(_configFile,JsonSerializer.Serialize(_settings,Settings.JsonOptions),new UTF8Encoding(false));
        var windows = Environment.GetFolderPath(Environment.SpecialFolder.Windows);
        var start=new ProcessStartInfo(Path.Combine(windows,"notepad.exe")){UseShellExecute=true};
        start.ArgumentList.Add(_configFile);Process.Start(start);
        SetStatus("编辑并保存后，在轻坞点「重载」；密钥请放环境变量。");
    }

    void Safe(Action action) {try{action();}catch(Exception e){SetStatus(e.Message);}}
    void SetStatus(string text){_status.Text=text;}
    Button AddButton(FlowLayoutPanel parent,string text, Action action,bool accent=false)
    {
        var b=new Button { Text=text, AutoSize=true, Height=34, MinimumSize=new(72,33), FlatStyle=FlatStyle.Flat,UseVisualStyleBackColor=false,Margin=new(0,3,8,3),
            BackColor=accent?Teal:Mist,ForeColor=accent?Color.White:Ink, Padding=new(5,0,5,0)};
        b.FlatAppearance.BorderSize=0;
        b.Click+=(_,_)=>Safe(action);parent.Controls.Add(b);return b;
    }
    void ClearButtons(){foreach(var c in _actionBar.Controls.Cast<Control>().ToArray()) c.Dispose();}
    void Reveal(Control focus)
    {
        if(!Visible) { var w=Screen.FromPoint(Cursor.Position).WorkingArea;
            Location=new Point(Math.Max(w.Left,w.Left+(w.Width-Width)/2),Math.Max(w.Top,w.Top+(w.Height-Height)/3));Show(); }
        if(WindowState==FormWindowState.Minimized) WindowState=FormWindowState.Normal;
        Activate();focus.Focus();
    }
    void SetView(int view)
    {
        if(_view==1) _selectionDraft=_input.Text;
        if(_view==2) _answerDraft=_input.Text;
        _view=view; _layout.RowStyles[3].Height=view==0?40:106;
        _search.Visible=view==0; _input.Visible=view!=0; _list.Visible=view!=2; _answer.Visible=view==2;
        if(view==0) _search.BringToFront(); else _input.BringToFront();
        ClearButtons();
    }
    void ShowLauncher(bool reset=false)
    {
        if(reset){_rebuilding=true;_search.Clear();_rebuilding=false;}
        SetView(0);_sub.Text=$"应用、AI 预设、脚本  ·  启动 {_settings.LauncherHotkey}  /  划词 {_settings.SelectionHotkey}";
        AddButton(_actionBar,"打开 / 运行",()=>_ = ActivateEntry(),true);
        AddButton(_actionBar,"重载",()=>Reload(true));RebuildList();
        if(reset) Reveal(_search);else if(Visible)_search.Focus();
    }
    void ShowSelection(string text,string note)
    {
        SetView(1);_input.Text=text;_selectionDraft=text;
        _sub.Text="选区 / 输入  ·  确认文本后，选择翻译、AI 预设、网页或指令";
        SetStatus(note);
        AddButton(_actionBar,"执行所选",()=>_ = ActivateEntry(),true);
        AddButton(_actionBar,"复制输入",()=>Copy(_input.Text,"已复制输入"));
        RebuildList();
        Reveal(text.Length>0?(Control)_list:_input);
    }
    async Task CaptureSelection()
    {
        if(_capturing || _exiting)return;
        _capturing=true;
        try
        {
            var capture=await Selection.CaptureAsync(Handle,_settings.ClipboardFallback);
            ShowSelection(capture.Text,capture.Note);
            if(capture.Text.Length==0 || !_settings.AutoTranslate || !Settings.ShouldTranslate(capture.Text,_settings.TargetLanguage)) return;
            var provider=_settings.Providers.FirstOrDefault(p=>string.Equals(p.Id,_settings.TranslationProvider,StringComparison.OrdinalIgnoreCase));
            if(provider is null){SetStatus("检测到可能需要翻译，但未配置翻译连接。");return;}
            if(!provider.IsLocal && !_settings.AllowRemoteAutoTranslate){SetStatus("检测到可能需要翻译；远程自动发送未启用，点「翻译」即可。");return;}
            await Translate(capture.Text,true);
        }
        catch(Exception e){ShowSelection("","无法读取选区："+e.Message);}
        finally{_capturing=false;}
    }

    void RebuildList()
    {
        if(_view==2)return;
        string query=_view==0?_search.Text.Trim():"";
        var (key,inline)=Settings.SplitKeyword(query.StartsWith('>')?query[1..]:query);
        var entries=new List<(int Rank,Entry Item)>();
        if(_view==1) entries.Add((200,new("自动检测 / 翻译成 "+_settings.TargetLanguage,Kind.Translate,"")));
        foreach(var p in _settings.Presets)
        {
            int rank = Math.Max(Settings.Rank(p.Keyword,key),Settings.Rank(p.Name,query));
            if(rank>=0 && (inline.Length==0 || p.Keyword.Equals(key,StringComparison.OrdinalIgnoreCase) || !query.StartsWith('>')))
                entries.Add((rank+(p.Keyword.Equals(key,StringComparison.OrdinalIgnoreCase)?30:0),new($"AI  ·  {p.Name}    [{p.Keyword}]",Kind.Preset,p,inline)));
        }
        foreach(var s in _settings.Shortcuts)
        {
            int rank=Math.Max(Settings.Rank(s.Keyword,key),Settings.Rank(s.Name,query));
            if(rank>=0)entries.Add((rank+(s.Keyword.Equals(key,StringComparison.OrdinalIgnoreCase)?30:0),new($"指令  ·  {s.Name}    [{s.Keyword}]",Kind.Shortcut,s,inline)));
        }
        if(_view==0 && !query.StartsWith('>'))
        {
            foreach(var app in _apps)
            {
                int rank=Settings.Rank(app.Name,query);
                if(rank>=0) entries.Add((rank+(query.Length==0?40:0),new($"应用  ·  {app.Name}",Kind.App,app.Path)));
            }
            if ("设置 config".Contains(query,StringComparison.OrdinalIgnoreCase))entries.Add((20,new("轻坞  ·  打开配置",Kind.Settings,"")));
        }
        _list.BeginUpdate();
        try
        {
            _list.Items.Clear();
            foreach(var e in entries.OrderByDescending(x=>x.Rank).Take(160)) _list.Items.Add(e.Item);
            if(_list.Items.Count>0)_list.SelectedIndex=0;
        }
        finally{_list.EndUpdate();}
    }
    async Task ActivateEntry()
    {
        if(_list.SelectedItem is not Entry e)return;
        try
        {
            string input=_view==1?_input.Text:e.Input;
            switch(e.Kind)
            {
                case Kind.App: Actions.Open((string)e.Value);Hide();break;
                case Kind.Settings: ShowConfig();break;
                case Kind.Translate: await Translate(input,false);break;
                case Kind.Preset:
                    var p=(Preset)e.Value;
                    if(p.WebUrl is not null)
                    {
                        Actions.OpenWeb(p.WebUrl);
                        if(input.Length>0){Copy(string.IsNullOrEmpty(p.SystemPrompt)?input:p.SystemPrompt+"\r\n\r\n"+input,"已复制。切到网页输入框后按 Ctrl+V。");Hide();}
                        break;
                    }
                    StartAgent(p,input,sendNow:input.Trim().Length>0);break;
                case Kind.Shortcut: await RunShortcut((Shortcut)e.Value,input);break;
            }
        }
        catch(Exception ex){SetStatus(ex.Message);}
    }
    void StartAgent(Preset preset,string input,bool sendNow)
    {
        if(_job is not null){SetStatus("当前仍在执行。请先取消或等结果。");return;}
        _agent=preset; _history.Clear();_result="";_rawAnswer="";_titleForResult=preset.Name;
        if(preset.SystemPrompt.Length>0)_history.Add(new("system",preset.SystemPrompt));
        ShowResult(input);
        if(sendNow) _=SendFollowup();
    }
    async Task Translate(string text,bool auto)
    {
        if(string.IsNullOrWhiteSpace(text)){SetStatus("没有可翻译的文本。");return;}
        var p=new Preset("翻译","translate","把用户内容翻译为 "+_settings.TargetLanguage+"。保留结构和专有名词，只输出译文。",_settings.TranslationProvider);
        if(_job is not null){SetStatus("另一个任务仍在执行；可稍后手动翻译。");return;}
        StartAgent(p,text,false);
        await SendFollowup(auto);
    }
    void ShowResult(string? input=null)
    {
        SetView(2);_input.Text=input??_answerDraft;_answer.Text=WindowsLines(_result);
        _sub.Text=$"{_titleForResult}  ·  完整结果可滚动、选中和复制";
        _send=AddButton(_actionBar,"发送 / 追问",()=>_ = SendFollowup(),true);
        _cancel=AddButton(_actionBar,"取消",()=>_job?.Cancel());
        AddButton(_actionBar,"复制整段",()=>Copy(_rawAnswer,"已复制最近回答"));
        AddButton(_actionBar,"保存",SaveAnswer);
        _send.Enabled=_agent is not null && _job is null;_cancel.Enabled=_job is not null;
        if(input is not null)Reveal(_input);else if (Visible) _input.Focus();
    }
    static string WindowsLines(string s)=>s.Replace("\r\n","\n").Replace("\n","\r\n");
    void Copy(string text,string status)
    {
        if(string.IsNullOrWhiteSpace(text)){SetStatus("没有内容可复制。");return;}
        Clipboard.SetText(WindowsLines(text));SetStatus(status);
    }
    void SaveAnswer()
    {
        if(_result.Length==0)return;
        using var dialog=new SaveFileDialog{Filter="Markdown (*.md)|*.md|文本 (*.txt)|*.txt",FileName="QingDock-result.md",OverwritePrompt=true};
        if(dialog.ShowDialog(this)==DialogResult.OK){File.WriteAllText(dialog.FileName,_result,new UTF8Encoding(false));SetStatus("已保存结果。");}
    }
    void SetRunning(bool running)
    {
        if(_view!=2)return;
        _send.Enabled=!running && _agent is not null; _cancel.Enabled=running;
    }
    async Task SendFollowup(bool automatic=false)
    {
        if(_job is not null || _agent is null || _view!=2)return;
        string input=_input.Text.Trim();
        if(input.Length==0){SetStatus("输入问题后按 Ctrl+Enter。");return;}
        Provider provider;
        try {provider=_settings.FindProvider(_agent.Provider); _=provider.Endpoint();}
        catch(Exception e){SetStatus(e.Message);return;}
        if(automatic && !provider.IsLocal && !_settings.AllowRemoteAutoTranslate)return;
        // Explicit click / Enter invokes a configured endpoint. No cross-provider background calls.
        var messages = _history.Take(1).Where(x=>x.Role=="system").Concat(_history.Where(x=>x.Role!="system").TakeLast(12)).Append(new ChatMessage("user",input)).ToArray();
        using var cancel=new CancellationTokenSource(automatic?TimeSpan.FromSeconds(30):TimeSpan.FromSeconds(100));
        _job=cancel; SetRunning(true);_input.Clear();
        if(_result.Length>0) _result+="\n\n";
        _result += (_history.Any(x=>x.Role=="user") ? "追问：":"输入：")+input+"\n\n回答：\n";
        _rawAnswer="";
        if(_view==2) _answer.Text=WindowsLines(_result);
        SetStatus($"连接 {provider.Id}  ·  可以取消");
        var buffer=new StringBuilder();
        using var timer=new System.Windows.Forms.Timer{Interval=80};
        void Flush()
        {
            if(buffer.Length==0)return;
            var part=buffer.ToString();buffer.Clear();
            _result+=part;_rawAnswer+=part;
            if(_view==2)_answer.AppendText(WindowsLines(part));
        }
        timer.Tick+=(_,_)=>Flush();timer.Start();
        bool failed=false;
        try
        {
            string answer=await new ChatClient(_http).AskAsync(provider,messages,s=>buffer.Append(s),cancel.Token);
            _history.Add(new("user",input));_history.Add(new("assistant",answer));
            // Keep stale turns bounded even during very long sessions.
            while(_history.Count>17) _history.RemoveRange(_history[0].Role=="system"?1:0,2);
            SetStatus("回答完成。可查看、复制整段或继续追问。");
        }
        catch(OperationCanceledException){failed=true;SetStatus("已取消或等待超时；已收到的结果会保留。");}
        catch(Exception e)
        {
            failed=true;
            SetStatus(provider.IsLocal && e is HttpRequestException { InnerException:not null }
                ?"无法连接本机模型。先启动 Ollama 并安装配置中的模型，或改用自己的兼容接口。"
                :e is HttpRequestException or InvalidDataException ? e.Message : "接口响应无法读取。请检查它是否兼容 Chat Completions。");
        }
        finally
        {
            timer.Stop();Flush(); _job=null; SetRunning(false);
            if(failed && _view==2 && _input.Text.Length==0) _input.Text=input;
        }
    }
    async Task RunShortcut(Shortcut cmd,string input)
    {
        if(_job is not null){SetStatus("当前仍有任务在运行。");return;}
        var path=Actions.ShortcutPath(cmd,_configDir);
        if(cmd.Confirm && MessageBox.Show(this,$"运行本地指令「{cmd.Name}」？\n\n{path}"+(cmd.UseInput?"\n\n所选文字将传给该指令。":""),
            "确认快捷指令",MessageBoxButtons.OKCancel,MessageBoxIcon.Question,MessageBoxDefaultButton.Button2)!=DialogResult.OK)return;
        _agent=null;_history.Clear();_result="";_rawAnswer="";_titleForResult=cmd.Name;ShowResult("");
        using var cancel=new CancellationTokenSource(TimeSpan.FromSeconds(60));
        _job=cancel;SetRunning(true);SetStatus("正在运行本地指令…");
        try
        {
            var (code,output)=await Actions.RunAsync(cmd,path,input,cancel.Token);
            _result=_rawAnswer=output.Length==0?"（指令没有输出）":output;
            if(_view==2)_answer.Text=WindowsLines(_result);
            SetStatus($"指令退出码：{code}");
        }
        catch(OperationCanceledException){SetStatus("指令已取消或超时。");}
        catch(Exception e){SetStatus("指令无法运行："+e.Message);}
        finally{_job=null;SetRunning(false);}
    }
}
