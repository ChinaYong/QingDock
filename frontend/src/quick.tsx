import { invoke } from "@tauri-apps/api/core"
import { listen } from "@tauri-apps/api/event"
import { useEffect, useRef, useState, type CSSProperties, type ReactNode } from "react"
import { Icon } from "./icons"
import "./quick.css"

type Source = "Launcher" | "Selection"
type RuleKind = "Keyword" | "Regex" | "Url" | "AnyText" | "NoInput" | "Image" | "Files"
type Rule = { Kind: RuleKind; Value: string | null; Capture: number | null; Surfaces: Source[] | null }
type Draft = {
  Name: string; Keyword: string; Path: string; Args: string[]; UseInput: boolean;
  Confirm: boolean; Match: Rule[]; FileExtensions: string[];
}
type RecordRow = { id: number; title: string; timestamp: number; succeeded: boolean }
type Sample = { receipt: number; home: string | null; pick: string | null; singleLine: boolean }
type Confirmation = { receipt: number; title: string; program: string; args: string[]; input: string | null; trial: boolean }
type Output = { id: number; title: string; text: string; status: string; running: boolean; cancelling: boolean; trial: boolean }
type Snapshot = {
  version: number; catalog: number; visible: boolean; enabled: boolean; screen: "library" | "detail" | "edit" | "output";
  selected: number | null; editId: number | null; draft: Draft | null; commands: Draft[];
  checked: Sample | null; confirmation: Confirmation | null; output: Output | null;
  latest: number | null; latestTrial: number | null; running: boolean; history: RecordRow[];
  theme: "Light" | "Dark" | "System"; fontFamily: string; fontSize: number; status: string; pickedPath: string | null;
}
type Request = { type: string; [key: string]: unknown }
type Category = "all" | "text" | "files" | "rules"
type Tab = "program" | "rules" | "behavior" | "sample"
type Modal = { type: "history" } | { type: "variables" } | { type: "delete"; row: number; catalog: number; name: string }

const categories: [Category, string, string][] = [
  ["all", "全部指令", "grid"], ["text", "文本指令", "text"], ["files", "文件指令", "folder"], ["rules", "自定义规则", "settings"],
]
const tabs: [Tab, string][] = [["program", "脚本"], ["rules", "匹配规则"], ["behavior", "执行与输出"], ["sample", "试匹配"]]
const ruleNames: Record<RuleKind, string> = {
  Keyword: "关键字", Regex: "正则表达式", Url: "网址", AnyText: "选中文字", NoInput: "无输入", Image: "图片", Files: "文件",
}
const newRules: RuleKind[] = ["AnyText", "Regex", "Url", "Keyword"]

function Button({ children, icon, label, onClick, disabled, primary }: {
  children?: ReactNode; icon?: string; label?: string; primary?: boolean; disabled?: boolean; onClick: () => void;
}) {
  return <button type="button" title={label} aria-label={label} onClick={onClick} disabled={disabled}
    className={`quick-button${primary ? " primary" : ""}${children ? "" : " icon-only"}`}>
    {icon && <Icon name={icon} size={16} />}{children}
  </button>
}

function Dialog({ title, children, buttons, cancel }: { title: string; children: ReactNode; buttons: ReactNode; cancel: () => void }) {
  const dialog = useRef<HTMLDialogElement>(null)
  useEffect(() => { dialog.current?.showModal() }, [])
  return <dialog className="quick-dialog" aria-label={title} ref={dialog}
    onCancel={event => { event.preventDefault(); cancel() }}>
    <div className="quick-row modal-title"><h2>{title}</h2><Button label="关闭对话框" icon="close" onClick={cancel} /></div>
    <div className="quick-modal-content">{children}</div>
    <div className="quick-footer">{buttons}</div>
  </dialog>
}

function Field({ label, value, change, placeholder, area, limit }: {
  label: string; value: string; change: (value: string) => void; placeholder?: string; area?: boolean; limit?: number;
}) {
  return <label className="quick-field"><span>{label}</span>
    {area ? <textarea value={value} onChange={event => change(event.target.value)} placeholder={placeholder} maxLength={limit} />
      : <input value={value} onChange={event => change(event.target.value)} placeholder={placeholder} maxLength={limit} spellCheck={false} />}
  </label>
}

function ruleCaption(rule: Rule) {
  const value = rule.Value ? ` · ${rule.Value}` : ""
  const capture = rule.Kind === "Regex" && rule.Capture != null ? ` · 捕获组 ${rule.Capture}` : ""
  const scope = rule.Surfaces?.length === 1 ? (rule.Surfaces[0] === "Launcher" ? " · 首页" : " · 超级面板") : ""
  return ruleNames[rule.Kind] + value + capture + scope
}

function programType(path: string) { return path.split(".").at(-1)?.toUpperCase() || "程序" }
function identity(matchers: Rule[], draft: Draft) {
  return JSON.stringify([draft.Keyword, draft.UseInput, draft.FileExtensions, matchers])
}

export function QuickWorkbench() {
  const [model, setModel] = useState<Snapshot | null>(null)
  const current = useRef<Snapshot | null>(null)
  const [edited, setEdited] = useState<{ id: number; draft: Draft } | null>(null)
  const [category, setCategory] = useState<Category>("all")
  const [query, setQuery] = useState("")
  const [tab, setTab] = useState<Tab>("program")
  const [extensionText, setExtensionText] = useState<string | null>(null)
  const [samples, setSamples] = useState<Record<string, string>>({})
  const [checkStamp, setCheckStamp] = useState<{ key: string; sample: string; matcher: string } | null>(null)
  const [modal, setModal] = useState<Modal | null>(null)
  const [menu, setMenu] = useState<number | null>(null)
  const [error, setError] = useState("")
  const [busy, setBusy] = useState(false)
  const committing = useRef(false)
  const composing = useRef(false)

  function receive(next: Snapshot | null) {
    if (!next || next.version <= (current.current?.version ?? 0)) return
    const previous = current.current
    current.current = next
    if (previous?.editId !== next.editId) {
      setEdited(null)
      setTab("program")
      setExtensionText(null)
    }
    if (previous?.catalog !== next.catalog || previous?.screen !== next.screen || !next.visible) setMenu(null)
    if (!next.visible) { setModal(null); composing.current = false }
    setModel(next)
  }

  async function request(input: Request) {
    const next = await invoke<Snapshot | null>("quick_request", { input })
    receive(next)
    return next
  }

  async function send(input: Request, done?: (state: Snapshot) => void) {
    if (committing.current || composing.current) return
    committing.current = true
    setBusy(true)
    setError("")
    try {
      const value = await request(input)
      if (value) done?.(value)
    } catch (reason) {
      setError(typeof reason === "string" ? reason : "无法连接快捷指令宿主。")
    } finally {
      committing.current = false
      setBusy(false)
    }
  }

  useEffect(() => {
    let active = true
    const subscription = listen<Snapshot>("quick-state", event => { if (active) receive(event.payload) })
    void subscription.then(() => { if (active) return request({ type: "snapshot" }) }).catch(() => setError("无法读取指令库。"))
    return () => { active = false; void subscription.then(unlisten => unlisten(), () => {}) }
  }, [])

  const draft = edited?.id === model?.editId ? edited?.draft ?? model?.draft : model?.draft
  const dirty = Boolean(model?.editId && edited?.id === model.editId && JSON.stringify(edited.draft) !== JSON.stringify(model.draft))
  useEffect(() => {
    if (model?.editId != null) void invoke("quick_request", { input: { type: "dirty", edit: model.editId, value: dirty } }).catch(() => {})
  }, [dirty, model?.editId])

  if (!model) return <main className="launcher quick-window" data-theme="system"><div className="quick-loading">{error || "正在读取快捷指令…"}</div></main>

  const style = { "--font-size": `${model.fontSize}px`, "--user-font": model.fontFamily ? JSON.stringify(model.fontFamily) : "Segoe UI Variable Text" } as CSSProperties
  const command = model.selected === null ? null : model.commands[model.selected]
  const active = model.screen === "edit" ? draft : command
  const key = model.screen === "edit" ? `edit/${model.editId}` : `detail/${command?.Keyword ?? ""}`
  const sample = samples[key] ?? ""
  const checked = active && checkStamp?.key === key && checkStamp.sample === sample
    && checkStamp.matcher === identity(active.Match, active) ? model.checked : null
  const view = model.screen === "edit" ? model.editId : model.catalog

  function update(fields: Partial<Draft>) {
    if (model!.editId === null || !draft) return
    setEdited({ id: model!.editId, draft: { ...draft, ...fields } })
    setError("")
  }

  function edit(row: number | null, duplicate = false) {
    setMenu(null)
    void send({ type: "edit", catalog: model!.catalog, row, duplicate })
  }

  function pickProgram() {
    void send({ type: "browse", edit: model!.editId }, state => {
      if (state.pickedPath) update({ Path: state.pickedPath })
    })
  }

  function check() {
    if (!active) return
    setCheckStamp(null)
    void send({ type: "check", view, row: model!.selected, draft: model!.screen === "edit" ? draft : null, sample },
      () => setCheckStamp({ key, sample, matcher: identity(active.Match, active) }))
  }

  function run(trial: Source | null) {
    void send({ type: "prepare", view, row: model!.selected, draft: model!.screen === "edit" ? draft : null, sample, trial, check: checked?.receipt ?? null })
  }

  function decline() {
    if (model!.confirmation) void send({ type: "decline", receipt: model!.confirmation.receipt })
  }

  function selectedCard(row: number) {
    setMenu(null)
    void send({ type: "detail", catalog: model!.catalog, row })
  }

  function library() {
    const needle = query.trim().toLocaleLowerCase()
    const visible = model!.commands.map((item, row) => ({ item, row })).filter(({ item }) => {
      if (category === "text" && item.FileExtensions.length) return false
      if (category === "files" && !item.FileExtensions.length) return false
      if (category === "rules" && !item.Match.length) return false
      return `${item.Name} ${item.Keyword} ${item.Path}`.toLocaleLowerCase().includes(needle)
    })
    return <div className="quick-columns">
      <aside className="quick-rail">
        <nav aria-label="指令分类">{categories.map(([id, label, icon]) =>
          <button type="button" key={id} aria-current={category === id ? "page" : undefined}
            onClick={() => { setCategory(id); setMenu(null) }}><Icon name={icon} />{label}</button>)}</nav>
        <div className="quick-rail-footer">
          {model!.editId !== null && <Button icon="edit" onClick={() => send({ type: "resume" })}>返回草稿</Button>}
          <Button icon="clock" onClick={() => setModal({ type: "history" })}>运行记录</Button>
          {model!.latestTrial !== null && <Button icon="terminal" onClick={() =>
            send({ type: "output", id: model!.latestTrial, trial: true })}>上次试运行</Button>}
        </div>
      </aside>
      <div className="quick-content quick-library">
        <div className="quick-row quick-library-head">
          <div className="quick-inline"><h1>{categories.find(([id]) => category === id)![1]}</h1><small className="quick-tag">{visible.length}</small></div>
          <label className="quick-search"><Icon name="search" /><input aria-label="搜索指令" type="search" value={query}
            placeholder="搜索指令、关键字或路径" onChange={event => { setQuery(event.target.value); setMenu(null) }} /></label>
        </div>
        {visible.length > 0 ? <div className="quick-cards">{visible.map(({ item, row }) => <article className="quick-card-wrap" key={row}>
          <button type="button" className="quick-card" onClick={() => selectedCard(row)}>
            <div className="quick-inline"><span className={`quick-icon ${item.FileExtensions.length ? "files" : ""}`}><Icon name={item.FileExtensions.length ? "folder" : "terminal"} size={21} /></span>
              <div className="quick-cut"><h2>{item.Name}</h2><small>{item.FileExtensions.length ? "文件指令" : "文本指令"}</small></div></div>
            <p>{item.Match.length ? item.Match.map(ruleCaption).join(" / ") : "关键字匹配"}</p>
            <div className="quick-row"><kbd>{item.Keyword}</kbd><small>{programType(item.Path)}</small></div>
          </button>
          <Button icon="more" label={`${item.Name} 的指令操作`} onClick={() => setMenu(menu === row ? null : row)} />
          {menu === row && <div className="quick-menu" role="group" aria-label="指令操作">
            <Button icon="edit" onClick={() => edit(row)}>编辑指令</Button>
            <Button icon="copy" onClick={() => edit(row, true)}>创建副本</Button>
            <Button icon="trash" onClick={() => {
              setMenu(null); setModal({ type: "delete", row, catalog: model!.catalog, name: item.Name })
            }}>移除指令</Button>
          </div>}
        </article>)}</div> : <div className="quick-empty"><Icon name="search" size={28} /><p>{needle ? "未找到匹配指令" : "此分类还没有指令"}</p></div>}
      </div>
    </div>
  }

  function samplePanel(detail: boolean) {
    return <section className="quick-card-panel quick-stack">
      <div className="quick-row"><h2>输入样本</h2><span className="quick-tag">文本</span></div>
      <Field label="样本文字" area value={sample} limit={512} change={value =>
        setSamples(previous => ({ ...previous, [key]: value }))} placeholder="例如：echo 轻坞" />
      <small>试匹配使用原样文字。主页按原有规则匹配，超级面板使用同一份样本模拟划词。</small>
      {detail && <small>正式运行使用输入框里的单行文字进行匹配。留空时使用指令关键字。</small>}
      {checked && <div className="quick-match" role="status">
        {([["首页", checked.home], ["超级面板", checked.pick]] as const).map(([label, value]) =>
          <div key={label}><b>{label}</b><small>{value === null ? label === "首页" && !checked.singleLine ? "主页搜索框为单行" : "未匹配"
            : active?.UseInput ? "匹配 · 实际传入" : "匹配 · 此指令未勾选传入"}</small>
            {value !== null && active?.UseInput && <pre>{value}</pre>}</div>)}
      </div>}
      <div className="quick-actions"><Button icon="flask" onClick={check} disabled={busy || !sample.trim()}>试匹配</Button>
        {checked?.home != null && <Button icon="play" disabled={busy || model!.running || !model!.enabled} onClick={() => run("Launcher")}>试运行首页样本</Button>}
        {checked?.pick != null && <Button icon="play" disabled={busy || model!.running || !model!.enabled} onClick={() => run("Selection")}>试运行面板样本</Button>}
      </div>
    </section>
  }

  function detail() {
    if (!command || model!.selected === null) return <div className="quick-empty">指令已改变，请返回指令库。</div>
    const row = model!.selected
    return <><div className="quick-content quick-stack quick-detail">
      <div className="quick-row"><div className="quick-inline"><span className="quick-icon"><Icon name="terminal" size={23} /></span>
        <div><h1>{command.Name}</h1><small>{command.Keyword}</small></div></div>
        <div className="quick-actions"><Button icon="copy" onClick={() => edit(row, true)}>创建副本</Button>
          <Button icon="edit" onClick={() => edit(row)}>编辑指令</Button></div>
      </div>
      <div className="quick-actions"><span className="quick-tag">{programType(command.Path)}</span>
        <span className="quick-tag">{command.Confirm ? "执行前确认" : "直接运行"}</span>
        <span className="quick-tag">{command.UseInput ? "传入文字" : "不传入文字"}</span></div>
      <div className="quick-detail-grid">
        <section className="quick-card-panel quick-stack"><h2>执行内容</h2>
          <pre>{command.Path}</pre>
          {command.Args.length > 0 && <><small>固定参数</small><pre>{JSON.stringify(command.Args, null, 2)}</pre></>}
          <h2>匹配规则</h2><ul className="quick-rules-summary"><li>首页触发关键字：{command.Keyword}</li>
            {command.Match.map((rule, index) => <li key={index}>{ruleCaption(rule)}</li>)}
            {command.FileExtensions.length > 0 && <li>面板文件后缀：{command.FileExtensions.join("、")}</li>}</ul>
          <Button icon="code" onClick={() => setModal({ type: "variables" })}>查看脚本变量</Button>
        </section>
        {samplePanel(true)}
      </div>
    </div><div className="quick-footer">
      <Button icon="back" onClick={() => send({ type: "library" })}>指令库</Button>
      <Button icon="play" primary disabled={busy || model!.running || !model!.enabled} onClick={() => run(null)}>运行指令</Button>
    </div></>
  }

  function programFields(value: Draft) {
    return <><div className="quick-field-grid">
      <Field label="指令名称" value={value.Name} limit={512} change={Name => update({ Name })} placeholder="例如：统计字数" />
      <Field label="关键字" value={value.Keyword} limit={512} change={Keyword => update({ Keyword })} placeholder="例如：len" />
    </div>
    <div className="quick-field-grid path-field"><Field label="本地程序或脚本" value={value.Path}
      change={Path => update({ Path })} placeholder="例如 D:\\Tools\\example.ps1" />
      <Button icon="folder" onClick={pickProgram}>选择文件</Button></div>
    <section className="quick-card-panel quick-stack">
      <div className="quick-row"><h2>固定参数</h2><Button icon="plus" onClick={() => update({ Args: [...value.Args, ""] })}>添加参数</Button></div>
      {value.Args.map((arg, index) => <div className="quick-row arg-row" key={index}>
        <Field label={`参数 ${index + 1}`} area value={arg} change={text => update({
          Args: value.Args.map((old, n) => n === index ? text : old),
        })} />
        <Button icon="trash" label={`移除参数 ${index + 1}`} onClick={() => update({ Args: value.Args.filter((_, n) => n !== index) })} />
      </div>)}
      {value.Args.length === 0 && <small>未设置固定参数。</small>}
    </section></>
  }

  function rules(value: Draft) {
    function changeRule(index: number, fields: Partial<Rule>) {
      update({ Match: value.Match.map((rule, n) => n === index ? { ...rule, ...fields } : rule) })
    }
    function moveRule(index: number, direction: number) {
      const next = value.Match.slice()
      const other = index + direction
      if (other < 0 || other >= next.length) return
      ;[next[index], next[other]] = [next[other], next[index]]
      update({ Match: next })
    }
    return <>
      <div className="quick-row"><h2>匹配规则</h2><small>按顺序检查，使用首个可用命中</small></div>
      <div className="quick-actions">{newRules.map(Kind => <Button key={Kind} icon="plus" onClick={() =>
        update({ Match: [...value.Match, { Kind, Value: null, Capture: null, Surfaces: null }] })}>{ruleNames[Kind]}</Button>)}</div>
      {value.Match.map((rule, index) => <section className="quick-card-panel quick-stack" key={index}>
        <div className="quick-row"><b>{index + 1} · {ruleNames[rule.Kind]}</b><div className="quick-actions">
          <Button icon="up" label={`上移规则 ${index + 1}`} disabled={index === 0} onClick={() => moveRule(index, -1)} />
          <Button icon="down" label={`下移规则 ${index + 1}`} disabled={index === value.Match.length - 1} onClick={() => moveRule(index, 1)} />
          <Button icon="trash" label={`移除规则 ${index + 1}`} onClick={() => update({ Match: value.Match.filter((_, n) => n !== index) })} />
        </div></div>
        {(rule.Kind === "Keyword" || rule.Kind === "Regex") &&
          <Field label={rule.Kind === "Regex" ? "正则表达式" : "触发关键字"} value={rule.Value ?? ""}
            change={text => changeRule(index, { Value: text || null })} />}
        {rule.Kind === "Regex" && <label className="quick-field">捕获组
          <input type="number" min="0" value={rule.Capture ?? ""} placeholder="留空使用原规则"
            onChange={event => changeRule(index, { Capture: event.target.value === "" ? null : Number(event.target.value) })} /></label>}
        <label className="quick-field">适用入口<select value={rule.Surfaces === null ? "both"
          : JSON.stringify(rule.Surfaces)} onChange={event => changeRule(index, { Surfaces: event.target.value === "both"
            ? null : JSON.parse(event.target.value) as Source[] })}>
          <option value="both">两个入口</option><option value='["Launcher"]'>首页</option>
          <option value='["Selection"]'>超级面板</option>
          {rule.Surfaces?.length !== 1 && rule.Surfaces !== null &&
            <option value={JSON.stringify(rule.Surfaces)}>保留当前范围</option>}
        </select></label>
      </section>)}
      <Field label="面板文件后缀" value={extensionText ?? value.FileExtensions.join(", ")} placeholder="例如 png, jpg"
        change={input => {
          setExtensionText(input)
          update({ FileExtensions: input.split(/[\s,，、]+/).filter(Boolean) })
        }} />
      <small>面板文件指令支持 .ps1 和 .exe，整组选区都要符合规则。</small>
    </>
  }

  function editor(value: Draft) {
    return <>
      <div className="quick-edit-tabs" role="tablist" aria-label="编辑分区">
        {tabs.map(([id, label]) => <button type="button" role="tab" aria-selected={tab === id} key={id} onClick={() => setTab(id)}>{label}</button>)}
        <small className="quick-tag">草稿</small>
      </div>
      <div className="quick-content quick-stack quick-editor" role="tabpanel" aria-label={tabs.find(([id]) => tab === id)![1]}>
        {tab === "program" ? programFields(value) : tab === "rules" ? rules(value) : tab === "sample" ? samplePanel(false) :
          <section className="quick-card-panel quick-stack">
            <label className="quick-check"><span><b>传入匹配内容</b><small>文本通过 QINGDOCK_INPUT 交付</small></span>
              <input type="checkbox" checked={value.UseInput} onChange={event => update({ UseInput: event.target.checked })} /></label>
            <label className="quick-check"><span><b>执行前确认</b><small>文件指令与样本试运行始终需要确认</small></span>
              <input type="checkbox" checked={value.Confirm} onChange={event => update({ Confirm: event.target.checked })} /></label>
            <div className="quick-row"><div><h2>输出方式</h2><small>显示程序文本输出，可复制或保存</small></div>
              <Button icon="code" onClick={() => setModal({ type: "variables" })}>查看脚本变量</Button></div>
          </section>}
      </div>
      <div className="quick-footer"><Button onClick={() => send({ type: "cancelEdit", edit: model!.editId })}>取消</Button>
        <div className="quick-actions">{tab !== "sample" && <Button icon="flask" onClick={() => setTab("sample")}>试匹配</Button>}
          <Button icon="check" primary disabled={busy} onClick={() => send({ type: "save", edit: model!.editId, draft })}>保存指令</Button></div>
      </div>
    </>
  }

  function outputArea(output: Output) {
    return <><div className="quick-content quick-stack quick-output">
      <div className="quick-row"><div><h1>{output.title}</h1><p role="status">{output.status}</p></div>
        <span className="quick-tag">{output.running ? output.cancelling ? "取消中" : "运行中" : output.trial ? "试运行" : "正式运行"}</span></div>
      <pre className="quick-result" aria-label="指令输出">{output.text.replaceAll("\0", "␀")}</pre>
    </div><div className="quick-footer"><Button icon="back" onClick={() => send({ type: "library" })}>返回</Button>
      <div className="quick-actions">
        {output.running ? <Button disabled={output.cancelling} icon="close" onClick={() =>
          send({ type: "stop", id: output.id, trial: output.trial })}>取消运行</Button> : <>
          <Button icon="copy" disabled={!output.text.trim()} onClick={() => send({ type: "copy", id: output.id, trial: output.trial })}>复制输出</Button>
          <Button icon="external" disabled={!output.text.trim()} onClick={() => send({ type: "saveOutput", id: output.id, trial: output.trial })}>保存输出</Button>
        </>}
      </div>
    </div></>
  }

  return <main className="launcher quick-window" data-theme={model.theme.toLowerCase()} style={style}
    onCompositionStart={() => { composing.current = true }} onCompositionEnd={() => { composing.current = false }}
    onKeyDown={event => {
      if (event.key !== "Escape" || event.defaultPrevented || event.nativeEvent.isComposing || composing.current) return
      if (modal || model.confirmation) return
      if (menu !== null) { setMenu(null); return }
      event.preventDefault()
      void send({ type: model.screen === "library" ? "hide" : "library" })
    }}>
    <header className="quick-titlebar quick-row" data-tauri-drag-region>
      <div className="quick-inline" data-tauri-drag-region>
        {model.screen !== "library" && <Button label={model.screen === "output" ? "返回上一级" : "返回指令库"} icon="back"
          onClick={() => send({ type: "library" })} />}
        <span data-tauri-drag-region className="quick-brand"><Icon name="terminal" size={20} />快捷指令</span>
        {model.screen !== "library" && <small data-tauri-drag-region>{model.screen === "edit" ? "编辑指令" : model.screen === "detail" ? "指令详情" : "运行输出"}</small>}
      </div>
      <div className="quick-actions">
        {model.latest !== null && <Button icon="terminal" label="最近输出" onClick={() =>
          send({ type: "output", id: model.latest, trial: false })} />}
        <Button icon="clock" label="运行记录" onClick={() => setModal({ type: "history" })} />
        {model.screen === "library" && <Button icon="plus" primary onClick={() => edit(null)}>新建指令</Button>}
        <Button label="返回搜索" icon="back" onClick={() => send({ type: "home" })} />
        <Button label="关闭工作台" icon="close" onClick={() => send({ type: "hide" })} />
      </div>
    </header>
    <div className="quick-body" aria-busy={busy}>
      {model.screen === "library" ? library() : model.screen === "detail" ? detail() : model.screen === "edit" && draft
        ? editor(draft) : model.output ? outputArea(model.output) : <div className="quick-empty">没有可用的输出。</div>}
    </div>
    {(error || model.status || !model.enabled) && <p role={error ? "alert" : "status"} className={`quick-status${error ? " error" : ""}`}>
      {error || model.status || "快捷指令已停用。"}
    </p>}
    {model.confirmation && <Dialog key={model.confirmation.receipt} title={model.confirmation.trial ? "确认试运行" : "确认执行"} cancel={decline}
      buttons={<><Button disabled={busy} onClick={decline}>取消</Button><Button primary disabled={busy} icon="play" onClick={() =>
        send({ type: "confirm", receipt: model.confirmation!.receipt })}>{model.confirmation.trial ? "试运行" : "执行"}</Button></>}>
      <h2>{model.confirmation.title}</h2>
      <div><b>程序路径</b><pre>{model.confirmation.program}</pre></div>
      <div><b>固定参数（JSON）</b><pre>[{model.confirmation.args.join(", ")}]</pre></div>
      <div><b>实际传入值（QINGDOCK_INPUT）</b><pre>{model.confirmation.input ?? "不传入文字"}</pre></div>
    </Dialog>}
    {modal?.type === "history" && <Dialog title="运行记录" cancel={() => setModal(null)}
      buttons={<Button onClick={() => setModal(null)}>关闭</Button>}>
      {error && <p role="alert" className="quick-status error">{error}</p>}
      {model.history.length ? <ul className="quick-history">{model.history.map(item => <li key={item.id}>
        <div><b>{item.title}</b><small>{new Date(item.timestamp * 1000).toLocaleString()} · {item.succeeded ? "已完成" : "未成功"}</small></div>
        <Button icon="terminal" onClick={() => send({ type: "output", id: item.id, trial: false }, () => setModal(null))}>查看输出</Button>
      </li>)}</ul> : <p>本次会话还没有正式运行记录。</p>}
    </Dialog>}
    {modal?.type === "delete" && <Dialog title="移除指令" cancel={() => setModal(null)}
      buttons={<><Button onClick={() => setModal(null)}>取消</Button><Button primary disabled={busy} onClick={() =>
        send({ type: "delete", catalog: modal.catalog, row: modal.row }, () => setModal(null))}>移除</Button></>}>
      <p>移除「{modal.name}」的搜索和执行入口，保留磁盘上的程序与脚本。</p>
      {error && <p role="alert" className="quick-status error">{error}</p>}
    </Dialog>}
    {modal?.type === "variables" && <Dialog title="脚本变量" cancel={() => setModal(null)} buttons={<Button onClick={() => setModal(null)}>关闭</Button>}>
      <b>QINGDOCK_INPUT</b><p>当前规则匹配的文字或捕获组，需勾选传入匹配内容。</p>
      <b>QINGDOCK_FILES_JSON</b><p>面板文件指令收到的按原顺序排列的路径列表。</p>
    </Dialog>}
  </main>
}
