import { invoke } from "@tauri-apps/api/core"
import { listen } from "@tauri-apps/api/event"
import { getCurrentWebview } from "@tauri-apps/api/webview"
import { useEffect, useRef, useState, type CSSProperties, type KeyboardEvent, type ReactNode } from "react"
import mark from "../../rust/assets/qingdock.ico?url"
import { Icon } from "./icons"
import "./settings.css"

const pages = [
  ["appearance", "外观与搜索", "settings"], ["keys", "快捷键与翻译", "keyboard"],
  ["plugins", "插件功能管理", "puzzle"], ["local", "本地启动", "folder"],
  ["providers", "AI 提供商", "cloud"], ["about", "关于", "info"],
] as const
type Page = (typeof pages)[number][0]
type Theme = "Light" | "Dark" | "System"
type Engine = "OnlineMachine" | "OfflineMachine" | "Ai"
type General = {
  launcherHotkey: string; selectionHotkey: string; mouseSideButton: string; mouseHoldMs: number;
  clipboardFallback: boolean; autoTranslate: boolean; engine: Engine; provider: string;
  targetLanguage: string; region: string; allowRemote: boolean;
}
type Connection = { id: string; url: string; model: string; tokenEnv: string; enabled: boolean }
type ProviderRow = { connection: Connection; hasKey: boolean }
type PluginRow = {
  id: string; name: string; version: string; description: string; enabled: boolean;
  external: boolean; problem: string | null; home: boolean; pick: boolean;
}
type Snapshot = {
  version: number; revision: number; catalogRevision: number; visible: boolean;
  theme: Theme; fontFamily: string; fontSize: number; layout: "List" | "Grouped"; panelGrid: boolean;
  doublePinyin: "Off" | "Xiaohe" | "Microsoft" | "Ziranma"; general: General;
  machineKey: boolean; offlineAvailable: boolean; legacyProvider: boolean;
  translationProviders: [string, string, boolean, string][]; providers: ProviderRow[];
  local: [string, string][]; plugins: PluginRow[]; pluginIssues: string[]; editingVisibility: boolean;
  importing: boolean; sideTesting: boolean; status: string; notice: string; build: string;
  pickedPath: string | null; modelReply: { request: number; values: string[]; message: string } | null;
}
type KeyChange = { value: string; remove: boolean }
type Request = { type: string; [name: string]: unknown }
type LocalEdit = { previous: [string, string] | null; name: string; path: string }
type ProviderEdit = { previous: ProviderRow | null; value: Connection; key: KeyChange }
type Modal = { type: "local" } | { type: "removeLocal"; entry: [string, string] }
  | { type: "removeProvider"; provider: ProviderRow } | { type: "addBatch"; paths: string[] }
  | { type: "discardProvider"; provider: ProviderRow | null }

const noKey = { value: "", remove: false }
const emptyProvider = { id: "", url: "", model: "", tokenEnv: "", enabled: true }
const themes = [["Light", "浅色"], ["Dark", "深色"], ["System", "跟随系统"]] as const
const fontSizes = [13, 14, 15, 16, 17]

function Button({ children, icon, onClick, disabled, primary, label, type = "button" }: {
  children?: ReactNode; icon?: string; onClick?: () => void; disabled?: boolean; primary?: boolean;
  label?: string; type?: "button" | "submit";
}) {
  return <button type={type} onClick={onClick} disabled={disabled} title={label} aria-label={label}
    className={`setting-button${primary ? " primary" : ""}${children ? "" : " compact"}`}>
    {icon && <Icon name={icon} size={16} />}{children}
  </button>
}

function Switch({ checked, label, onChange, disabled }: {
  checked: boolean; label: string; onChange: (value: boolean) => void; disabled?: boolean;
}) {
  return <button type="button" role="switch" aria-label={label} aria-checked={checked}
    className="setting-switch" disabled={disabled} onClick={() => onChange(!checked)}><span /></button>
}

function Line({ title, note, children }: { title: string; note?: string; children: ReactNode }) {
  return <div className="setting-line"><div><strong>{title}</strong>{note && <small>{note}</small>}</div>
    <div className="line-control">{children}</div></div>
}

function TextField({ label, value, change, placeholder, password, limit, name }: {
  label: string; value: string; change: (value: string) => void; placeholder?: string; password?: boolean;
  limit?: number; name?: string;
}) {
  return <label className="setting-field">{label}<input name={name} type={password ? "password" : "text"}
    value={value} onChange={event => change(event.target.value)} placeholder={placeholder}
    maxLength={limit} autoComplete={password ? "new-password" : "off"} spellCheck={false} /></label>
}

function ToggleGroup<T extends string>({ label, value, options, change }: {
  label: string; value: T; options: readonly [T, string][]; change: (value: T) => void;
}) {
  return <div className="setting-group" role="group" aria-label={label}>
    {options.map(([id, text]) => <button type="button" key={id} aria-pressed={value === id} onClick={() => change(id)}>{text}</button>)}
  </div>
}

function Dialog({ title, children, cancel, buttons, busy }: { title: string; children: ReactNode; cancel: () => void; buttons: ReactNode; busy: boolean }) {
  const dialog = useRef<HTMLDialogElement>(null)
  useEffect(() => {
    dialog.current?.showModal()
  }, [])
  return <dialog className="settings-dialog" ref={dialog} aria-label={title} onCancel={event => { event.preventDefault(); if (!busy) cancel() }}>
    <div className="modal-title"><h2>{title}</h2><Button icon="close" label="关闭对话框" disabled={busy} onClick={cancel} /></div>
    <div className="modal-body">{children}</div>
    <div className="setting-footer"><Button disabled={busy} onClick={cancel}>取消</Button>{buttons}</div>
  </dialog>
}

function chord(event: KeyboardEvent): string | null {
  if (event.nativeEvent.isComposing || event.repeat) return null
  const parts = [event.ctrlKey && "Ctrl", event.altKey && "Alt", event.shiftKey && "Shift", event.metaKey && "Win"].filter(Boolean)
  if (!parts.length) return null
  const key = event.code === "Space" ? "Space" : /^Key[A-Z]$/.test(event.code) ? event.code.slice(3)
    : /^Digit[0-9]$/.test(event.code) ? event.code.slice(5) : /^F([1-9]|1[0-9]|2[0-4])$/.test(event.key) ? event.key : ""
  return key ? [...parts, key].join("+") : null
}

export function SettingsPage() {
  const [model, setModel] = useState<Snapshot | null>(null)
  const current = useRef<Snapshot | null>(null)
  const [page, setPage] = useState<Page>("appearance")
  const activePage = useRef<Page>("appearance")
  const [error, setError] = useState("")
  const [busy, setBusy] = useState(false)
  const committed = useRef(false)
  const [generalEdit, setGeneralEdit] = useState<{ base: General; value: General } | null>(null)
  const [machineKey, setMachineKey] = useState<KeyChange>(noKey)
  const [recording, setRecording] = useState<"launcherHotkey" | "selectionHotkey" | null>(null)
  const record = useRef<typeof recording>(null)
  const [fontName, setFontName] = useState<string | null>(null)
  const [localEdit, setLocalEdit] = useState<LocalEdit | null>(null)
  const [providerEdit, setProviderEdit] = useState<ProviderEdit | null>(null)
  const [selectedProvider, setSelectedProvider] = useState<string | null>(null)
  const [providerQuery, setProviderQuery] = useState("")
  const [selectedPlugin, setSelectedPlugin] = useState<string | null>(null)
  const [pluginQuery, setPluginQuery] = useState("")
  const [modal, setModal] = useState<Modal | null>(null)
  const [dragging, setDragging] = useState(false)
  const [modelRequest, setModelRequest] = useState<number | null>(null)
  const modelSerial = useRef(0)
  const providerDirty = providerEdit && (!providerEdit.previous ||
    JSON.stringify(providerEdit.value) !== JSON.stringify(providerEdit.previous.connection) ||
    providerEdit.key.value || providerEdit.key.remove)
  const dirty = Boolean(generalEdit || machineKey.value || machineKey.remove || localEdit || providerDirty || fontName !== null)

  function receive(snapshot: Snapshot | null) {
    if (snapshot && snapshot.version > (current.current?.version ?? 0)) {
      current.current = snapshot
      if (!snapshot.visible) {
        record.current = null
        setRecording(null)
        setDragging(false)
        setModelRequest(null)
      }
      setModel(snapshot)
    }
  }

  async function request(input: Request) {
    const result = await invoke<Snapshot | null>("settings_request", { input })
    receive(result)
    return result
  }

  async function action(input: Request, complete?: (snapshot: Snapshot) => void) {
    if (committed.current) return
    committed.current = true
    setBusy(true)
    setError("")
    try {
      const snapshot = await request(input)
      if (snapshot) complete?.(snapshot)
    } catch (reason) {
      setError(typeof reason === "string" ? reason : "无法连接设置宿主。")
    } finally {
      committed.current = false
      setBusy(false)
    }
  }

  function receiveChord(value: string) {
    const field = record.current
    const settings = current.current?.general
    if (!field || !settings) return
    setGeneralEdit(previous => ({ base: previous?.base ?? settings, value: { ...(previous?.value ?? settings), [field]: value } }))
    record.current = null
    setRecording(null)
  }

  useEffect(() => {
    let active = true
    const subscriptions = [
      listen<Snapshot>("settings-state", event => { if (active) receive(event.payload) }),
      listen<string>("settings-hotkey", event => { if (active) receiveChord(event.payload) }),
      getCurrentWebview().onDragDropEvent(event => {
        if (!active || !current.current?.visible || activePage.current !== "local") return
        if (event.payload.type === "enter") setDragging(true)
        if (event.payload.type === "leave" || event.payload.type === "drop") setDragging(false)
        if (event.payload.type === "drop" && event.payload.paths.length) {
          setModal(previous => previous ?? { type: "addBatch", paths: event.payload.type === "drop" ? event.payload.paths : [] })
        }
      }),
    ]
    void subscriptions[0].then(() => { if (active) return request({ type: "snapshot" }) }).catch(() => setError("无法读取设置。"))
    return () => {
      active = false
      for (const subscription of subscriptions) void subscription.then(unlisten => unlisten(), () => {})
    }
  }, [])

  useEffect(() => {
    if (!model) return
    void request({ type: "interaction", dirty, recording: Boolean(recording) }).catch(() => {})
  }, [dirty, recording, model?.visible])

  function switchPage(next: Page) {
    activePage.current = next
    setPage(next)
    setError("")
    resetRecording()
    if (page === "providers" && next !== page) cancelModels()
  }

  function resetRecording() { record.current = null; setRecording(null) }

  function keyboard(event: KeyboardEvent<HTMLElement>) {
    if (event.defaultPrevented || event.nativeEvent.isComposing || modal) return
    if (record.current) {
      event.preventDefault()
      if (event.key === "Escape") resetRecording()
      else {
        const value = chord(event)
        if (value) receiveChord(value)
      }
    } else if (event.key === "Escape") {
      event.preventDefault()
      if (page === "plugins" || page === "providers") switchPage("appearance")
      else void action({ type: "back" })
    }
  }

  function changeGeneral(change: Partial<General>) {
    if (!model) return
    setGeneralEdit(previous => ({ base: previous?.base ?? model.general, value: { ...(previous?.value ?? model.general), ...change } }))
  }

  function openProvider(provider: ProviderRow | null) {
    cancelModels()
    setModal(null)
    setProviderEdit({ previous: provider, value: provider?.connection ?? emptyProvider, key: noKey })
    setSelectedProvider(provider?.connection.id ?? null)
  }

  function cancelModels() {
    setModelRequest(null)
    if (modelRequest !== null) void request({ type: "cancelModels" }).catch(() => {})
  }

  function selectProvider(provider: ProviderRow | null) {
    if (providerDirty) setModal({ type: "discardProvider", provider })
    else openProvider(provider)
  }

  if (!model) return <main className="settings-window launcher" data-theme="system"><div className="settings-loading">{error || "正在读取设置…"}</div></main>

  const general = generalEdit?.value ?? model.general
  const revision = model.revision
  const catalogRevision = model.catalogRevision
  const label = pages.find(([name]) => name === page)![1]
  const style = { "--font-size": `${model.fontSize}px`, "--user-font": model.fontFamily ? JSON.stringify(model.fontFamily) : "Segoe UI Variable Text" } as CSSProperties
  const selectedConnection = model.providers.find(row => row.connection.id === selectedProvider) ?? model.providers[0]
  const provider: ProviderEdit | null = providerEdit ?? (selectedConnection
    ? { previous: selectedConnection, value: selectedConnection.connection, key: noKey } : null)
  const shownPlugin = model.plugins.find(row => row.id === selectedPlugin) ?? model.plugins[0]
  const reply = modelRequest !== null && model.modelReply?.request === modelRequest ? model.modelReply : null
  const readModels = modelRequest !== null && !reply

  function saveGeneral() {
    if (generalEdit && JSON.stringify(generalEdit.base) !== JSON.stringify(model!.general)) {
      setError("这些设置已改变。请取消本页草稿，再重新编辑。")
      return
    }
    void action({ type: "saveGeneral", revision, draft: general, key: machineKey }, () => {
      setGeneralEdit(null)
      setMachineKey(noKey)
      resetRecording()
    })
  }

  function saveProvider() {
    if (!provider) return
    const previous = provider.previous?.connection.id ?? null
    if (previous && JSON.stringify(provider.previous) !== JSON.stringify(model!.providers.find(row => row.connection.id === previous))) {
      setError("这条连接已改变。请重置草稿后再编辑。")
      return
    }
    void action({ type: "saveProvider", revision, previous, draft: provider.value, key: provider.key }, () => {
      setSelectedProvider(provider.value.id.trim())
      setProviderEdit(null)
      cancelModels()
    })
  }

  function browse(folder: boolean) {
    void action({ type: "browse", revision, folder }, result => {
      if (result.pickedPath) {
        setLocalEdit(previous => ({ previous: previous?.previous ?? null, path: result.pickedPath!, name: previous?.name ?? "" }))
        setModal({ type: "local" })
      }
    })
  }

  function saveLocal() {
    if (!localEdit) return
    const { previous, name, path } = localEdit
    if (previous && !model!.local.some(entry => entry[0] === previous[0] && entry[1] === previous[1])) {
      setError("这条启动入口已改变。请取消后重新选择。")
      return
    }
    void action({ type: "saveLocal", revision, previous: previous?.[1] ?? null, name, path }, () => {
      setLocalEdit(null); setModal(null)
    })
  }

  function cancelModal() {
    if (modal?.type === "local") setLocalEdit(null)
    setModal(null)
    setError("")
  }

  function saveFont(family: string, size: number) {
    void action({ type: "font", revision, family, size }, () => setFontName(null))
  }

  function models() {
    if (!provider) return
    const id = ++modelSerial.current
    void action({ type: "models", revision, request: id, previous: provider.previous?.connection.id ?? null,
      draft: provider.value, key: provider.key }, () => setModelRequest(id))
  }

  function appearance() {
    return <>
      <section className="settings-stack"><h2>主题</h2>
        <div className="theme-cards">{themes.map(([value, text]) =>
          <button type="button" key={value} aria-pressed={model!.theme === value} className="theme-card"
            onClick={() => action({ type: "theme", revision, value })}>
            <span className={`theme-window ${value.toLowerCase()}`} aria-hidden="true"><i /><i /><i /></span>
            <span>{value === model!.theme && <Icon name="check" size={15} />}{text}</span>
          </button>)}</div>
      </section>
      <section className="setting-card font-card">
        <div className="settings-row"><div><h2>界面字体</h2><small>未安装时使用系统字体</small></div>
          <div className="settings-buttons">
            <input aria-label="字体名称" placeholder="系统字体" list="qingdock-fonts" value={fontName ?? model!.fontFamily}
              onChange={event => setFontName(event.target.value)} maxLength={31}
              onKeyDown={event => { if (event.key === "Enter" && !event.nativeEvent.isComposing) saveFont(fontName ?? model!.fontFamily, model!.fontSize) }} />
            <datalist id="qingdock-fonts"><option>Segoe UI Variable Text</option><option>Microsoft YaHei UI</option><option>HarmonyOS Sans SC</option></datalist>
            <select aria-label="字号" value={model!.fontSize} onChange={event => saveFont(fontName ?? model!.fontFamily, Number(event.target.value))}>
              {fontSizes.map(size => <option key={size} value={size}>{size} px</option>)}
            </select>
            <Button icon="reset" label="恢复默认字体" onClick={() => saveFont("", 15)} />
            {fontName !== null && <>
              <Button onClick={() => saveFont(fontName, model!.fontSize)}>应用</Button>
              <Button icon="close" label="取消字体编辑" onClick={() => { setFontName(null); setError("") }} />
            </>}
          </div>
        </div>
        <div className="font-preview">轻坞 QingDock　Aa 123　快速打开常用应用</div>
      </section>
      <div className="setting-card detail">
        <Line title="快捷主页布局" note="聚合模式每行最多显示 6 项">
          <ToggleGroup label="快捷主页布局" value={model!.layout} options={[["List", "列表"], ["Grouped", "聚合"]]}
            change={value => action({ type: "layout", revision, value })} />
        </Line>
        <Line title="超级面板" note="空间不足时自动回到列表">
          <ToggleGroup label="超级面板布局" value={model!.panelGrid ? "grid" : "list"} options={[["list", "列表"], ["grid", "聚合"]]}
            change={value => action({ type: "panelGrid", revision, value: value === "grid" })} />
        </Line>
        <Line title="双拼方案" note="支持全拼和拼音首字母">
          <select aria-label="双拼方案" value={model!.doublePinyin} onChange={event => action({ type: "doublePinyin", revision, value: event.target.value })}>
            <option value="Off">关闭双拼</option><option value="Xiaohe">小鹤双拼</option>
            <option value="Microsoft">微软双拼</option><option value="Ziranma">自然码</option>
          </select>
        </Line>
      </div>
    </>
  }

  function keys() {
    const chosen = model!.translationProviders.find(([id]) => id === general.provider)
    return <>
      <div className="setting-card detail">
        {(["launcherHotkey", "selectionHotkey"] as const).map((field, index) => <Line key={field}
          title={index === 0 ? "呼出快捷主页" : "呼出超级面板"} note="点击快捷键后按下新的组合键">
          <Button icon="keyboard" primary={recording === field} onClick={() => {
            record.current = field; setRecording(field)
          }}>{recording === field ? "请按组合键…" : general[field]}</Button>
        </Line>)}
        <Line title="鼠标长按" note={`${general.mouseHoldMs} 毫秒`}>
          <select aria-label="鼠标侧键" value={general.mouseSideButton} onChange={event => changeGeneral({ mouseSideButton: event.target.value })}>
            <option value="back">后退侧键</option><option value="forward">前进侧键</option><option value="off">关闭</option>
          </select>
          <input type="range" min={230} max={1600} step={1} value={general.mouseHoldMs}
            aria-label="长按时长" onChange={event => changeGeneral({ mouseHoldMs: Number(event.target.value) })} />
        </Line>
        <Line title="划词失败时允许临时复制" note="可能被剪贴板历史或同步工具记录">
          <Switch checked={general.clipboardFallback} label="允许临时复制" onChange={value => changeGeneral({ clipboardFallback: value })} />
        </Line>
        <Line title="测试侧键长按" note="使用当前已保存的设置，不读取选区">
          <Button icon="mouse" onClick={() => action({ type: "sideTest" })}>{model!.sideTesting ? "停止测试" : "开始测试"}</Button>
        </Line>
      </div>
      <h2>选区翻译</h2>
      <div className="setting-card detail">
        <Line title="自动翻译" note="符合条件的本次选区会显示译文">
          <Switch checked={general.autoTranslate} label="自动翻译" onChange={value => changeGeneral({ autoTranslate: value })} />
        </Line>
        <Line title="翻译引擎">
          <select aria-label="翻译引擎" value={general.engine} onChange={event =>
            changeGeneral({ engine: event.target.value as Engine, allowRemote: false })}>
            <option value="OnlineMachine">在线机翻 · Microsoft Translator</option>
            <option value="OfflineMachine">离线机翻 · 英译简中</option><option value="Ai">AI 翻译</option>
          </select>
        </Line>
        {general.engine === "OfflineMachine" && <Line title="离线模型"
          note={model!.offlineAvailable ? "已安装英译简中模型" : "需要在程序目录安装离线翻译组件"}><span /></Line>}
        {general.engine === "Ai" && <Line title="翻译连接" note={model!.legacyProvider ? "当前使用旧版翻译连接" : chosen?.[3]}>
          <select aria-label="翻译连接" value={general.provider} onChange={event =>
            changeGeneral({ provider: event.target.value, allowRemote: false })}>
            <option value="">选择连接</option>
            {general.provider && !chosen && <option disabled value={general.provider}>当前连接不可用</option>}
            {model!.translationProviders.map(([id, name]) => <option key={id} value={id}>{id} · {name}</option>)}
          </select>
        </Line>}
        <Line title="目标语言" note="例如 zh-CN 或 en">
          <input aria-label="目标语言" value={general.targetLanguage} maxLength={64}
            onChange={event => changeGeneral({ targetLanguage: event.target.value })} />
        </Line>
        {general.engine === "OnlineMachine" && <>
          <Line title="Translator 区域" note="全局资源可留空">
            <input aria-label="Translator 区域" value={general.region} maxLength={64}
              onChange={event => changeGeneral({ region: event.target.value, allowRemote: false })} />
          </Line>
          <Line title="Translator API 密钥" note="保存到 Windows 凭据管理器">
            <input aria-label="Translator API 密钥" type="password" autoComplete="new-password" maxLength={2048}
              placeholder={model!.machineKey ? "留空保留现有密钥" : "输入密钥"}
              value={machineKey.value} onChange={event => setMachineKey({ value: event.target.value, remove: false })} />
            {model!.machineKey && <Button icon="trash" onClick={() => {
              setMachineKey({ value: "", remove: !machineKey.remove })
              if (!machineKey.remove) changeGeneral({ allowRemote: false })
            }}>{machineKey.remove ? "撤销移除" : "移除密钥"}</Button>}
          </Line>
        </>}
        {general.engine !== "OfflineMachine" && <Line title="允许发送选区以自动翻译"
          note={general.engine === "OnlineMachine" ? "目标为 Microsoft Translator" : chosen?.[3] ? `目标为 ${chosen[3]}` : "先选择远程 AI 连接"}>
          <Switch label="允许远程自动翻译" disabled={general.engine === "Ai" && (!chosen || chosen[2] || model!.legacyProvider)}
            checked={general.allowRemote} onChange={value => changeGeneral({ allowRemote: value })} />
        </Line>}
      </div>
    </>
  }

  function local() {
    return <>
      <div className="settings-row"><div><h2>我的启动项 · {model!.local.length}</h2><small>拖入本地文件或文件夹，或添加完整路径</small></div>
        <Button icon="plus" primary onClick={() => { setLocalEdit({ previous: null, name: "", path: "" }); setModal({ type: "local" }) }}>添加</Button>
      </div>
      <div className="setting-card local-rows">{model!.local.map(([name, path]) =>
        <div className="settings-row entry-row" key={path}>
          <div className="entry-title"><span className="entry-icon"><Icon name="folder" /></span><div>
            <strong>{name}</strong><small title={path}>{path}</small></div></div>
          <div className="settings-buttons">
            <Button icon="search" label={`在主页查找 ${name}`} onClick={() => action({ type: "findLocal", revision, path })} />
            <Button icon="edit" label={`编辑 ${name}`} onClick={() => { setLocalEdit({ previous: [name, path], name, path }); setModal({ type: "local" }) }} />
            <Button icon="trash" label={`移除 ${name}`} onClick={() => setModal({ type: "removeLocal", entry: [name, path] })} />
          </div>
        </div>)}
        {!model!.local.length && <p className="settings-empty">还没有自定义启动项。</p>}
      </div>
      {dragging && <div className="settings-drop"><Icon name="folder" size={38} /><strong>松开以添加启动项</strong></div>}
    </>
  }

  function providerList() {
    return <div className="settings-list">
      <input aria-label="搜索模型连接" placeholder="搜索连接" value={providerQuery} onChange={event => setProviderQuery(event.target.value)} />
      {model!.providers.filter(row => row.connection.id.toLowerCase().includes(providerQuery.toLowerCase())).map(row =>
        <button type="button" key={row.connection.id} aria-pressed={provider?.previous?.connection.id === row.connection.id}
          className="settings-item" disabled={busy} onClick={() => selectProvider(row)}>
          <Icon name="cloud" /><span><strong>{row.connection.id}</strong><small>{row.connection.enabled ? row.connection.model : "已停用"}</small></span>
        </button>)}
    </div>
  }

  function providers() {
    return <>
      <div className="settings-row"><small>供内置翻译使用 · OpenAI 兼容接口</small>
        <Button icon="plus" primary onClick={() => selectProvider(null)}>添加连接</Button>
      </div>
      {model!.legacyProvider && <p className="settings-tip">仍有旧版翻译连接。首次保存主程序连接后，请在「快捷键与翻译」重新选择。</p>}
      <div className="narrow-settings setting-card">{providerList()}</div>
        {provider ? <div className="setting-card provider-form">
          <div className="settings-row"><h2>{provider.previous?.connection.id ?? "新建连接"}</h2>
            <Switch label="启用模型连接" checked={provider.value.enabled} onChange={enabled => {
              setProviderEdit({ ...provider, value: { ...provider.value, enabled } })
            }} /></div>
          <TextField label="连接 ID" value={provider.value.id} limit={128} change={id => {
            cancelModels(); setProviderEdit({ ...provider, value: { ...provider.value, id }, key: noKey })
          }} />
          <TextField label="推理地址" placeholder="https://example.com/v1/chat/completions" value={provider.value.url} limit={4096} change={url => {
            cancelModels(); setProviderEdit({ ...provider, value: { ...provider.value, url }, key: noKey })
          }} />
          <div className="settings-row model-field">
            <TextField label="模型名称" value={provider.value.model} limit={1024}
              change={modelName => setProviderEdit({ ...provider, value: { ...provider.value, model: modelName } })} />
            <Button icon="refresh" disabled={readModels} onClick={models}>{readModels ? "读取中…" : "获取模型"}</Button>
          </div>
          {reply && (reply.values.length > 0 || reply.message) && <div className="settings-stack">
            {reply.values.length > 0 && <select aria-label="可选模型" value={reply.values.includes(provider.value.model) ? provider.value.model : ""}
              onChange={event => setProviderEdit({ ...provider, value: { ...provider.value, model: event.target.value } })}>
              <option value="" disabled>选择模型</option>{reply.values.map(name => <option key={name}>{name}</option>)}
            </select>}
            {reply.message && <small>{reply.message}</small>}
          </div>}
          <TextField label="API 密钥" password value={provider.key.value} limit={2048}
            placeholder={provider.previous?.hasKey ? "留空保留现有密钥" : "输入密钥"}
            change={value => { cancelModels(); setProviderEdit({ ...provider, key: { value, remove: false } }) }} />
          <TextField label="密钥环境变量（可选）" value={provider.value.tokenEnv}
            change={tokenEnv => { cancelModels(); setProviderEdit({ ...provider, value: { ...provider.value, tokenEnv } }) }} />
          {provider.previous?.hasKey && <label className="settings-check"><input type="checkbox" checked={provider.key.remove}
            onChange={event => { cancelModels(); setProviderEdit({ ...provider, key: { value: "", remove: event.target.checked } }) }} />移除已保存的密钥</label>}
          <div className="settings-row">
            {provider.previous ? <Button icon="trash" onClick={() => setModal({ type: "removeProvider", provider: provider.previous! })}>移除连接</Button> : <span />}
            <div className="settings-buttons"><Button onClick={() => {
              cancelModels(); setProviderEdit(null); setError("")
            }}>重置</Button><Button primary icon="check" onClick={saveProvider}>保存连接</Button></div>
          </div>
        </div> : <p className="settings-empty">还没有主程序连接。</p>}
    </>
  }

  function pluginList() {
    return <div className="settings-list">
      <input aria-label="搜索插件" placeholder="搜索应用" value={pluginQuery} onChange={event => setPluginQuery(event.target.value)} />
      {model!.plugins.filter(plugin => (plugin.name + " " + plugin.id).toLowerCase().includes(pluginQuery.toLowerCase())).map(plugin =>
        <button key={plugin.id} className="settings-item" type="button" aria-pressed={plugin.id === shownPlugin?.id}
          onClick={() => setSelectedPlugin(plugin.id)}>
          <Icon name="puzzle" /><span><strong>{plugin.name}</strong>
            <small>{plugin.problem ? "加载有问题" : plugin.enabled ? "已启用" : "已停用"}</small></span>
        </button>)}
    </div>
  }

  function plugins() {
    return <>
      <div className="settings-row"><small>{model!.plugins.length} 个应用</small><div className="settings-buttons">
        <Button icon="refresh" label="刷新插件清单" onClick={() => action({ type: "refreshPlugins" })} />
        <Button icon="plus" primary disabled={model!.importing} onClick={() => action({ type: "importPlugin", catalogRevision })}>
          {model!.importing ? "导入中…" : "导入插件"}
        </Button>
      </div></div>
      <div className="narrow-settings setting-card">{pluginList()}</div>
        {shownPlugin && <div className="settings-stack">
          <div className="settings-row"><div className="entry-title"><span className="entry-icon"><Icon name="puzzle" /></span><div>
            <h2>{shownPlugin.name}</h2><small>{shownPlugin.external ? "本地插件" : "内置应用"} · {shownPlugin.version}</small></div></div>
            <Switch checked={shownPlugin.enabled} label={`启用 ${shownPlugin.name}`} onChange={enabled =>
              action({ type: "setPluginEnabled", catalogRevision, id: shownPlugin.id, enabled })} />
          </div>
          {shownPlugin.description && <p>{shownPlugin.description}</p>}
          {shownPlugin.problem && <p className="settings-tip danger">{shownPlugin.problem}</p>}
          <div className="setting-card detail">
            <Line title="快捷主页" note="开启后仍需匹配当前内容">
              <Switch label="显示在快捷主页" checked={shownPlugin.home}
                disabled={!shownPlugin.enabled || !model!.editingVisibility || Boolean(shownPlugin.problem)}
                onChange={visible => action({ type: "setPluginVisibility", catalogRevision, id: shownPlugin.id, home: true, visible })} />
            </Line>
            <Line title="超级面板" note="开启后仍需匹配本次选区">
              <Switch label="显示在超级面板" checked={shownPlugin.pick}
                disabled={!shownPlugin.enabled || !model!.editingVisibility || Boolean(shownPlugin.problem)}
                onChange={visible => action({ type: "setPluginVisibility", catalogRevision, id: shownPlugin.id, home: false, visible })} />
            </Line>
          </div>
          <div className="settings-buttons">{shownPlugin.id === "qingdock.shortcuts" &&
            <Button icon="external" onClick={() => action({ type: "openQuick", catalogRevision })}>打开工作台</Button>}
            <Button icon="info" onClick={() =>
            action({ type: "pluginDetails", catalogRevision, id: shownPlugin.id })}>详情与设置</Button>
            <Button icon="folder" onClick={() => action({ type: "pluginFolder" })}>打开插件目录</Button></div>
        </div>}
      {model!.pluginIssues.length > 0 && <details className="setting-card plugin-issues"><summary>加载问题 · {model!.pluginIssues.length}</summary>
        <ul>{model!.pluginIssues.map((issue, index) => <li key={index}>{issue}</li>)}</ul></details>}
    </>
  }

  function about() {
    return <div className="setting-card about-card settings-stack">
      <img src={mark} alt="" width={54} height={54} />
      <h2>轻坞 QingDock</h2>
      <p>Windows 快捷启动与选区工具<br /><small>Rust + Tauri · {model!.build}</small></p>
      <div className="settings-buttons">
        <Button icon="external" onClick={() => action({ type: "openConfig" })}>打开配置文件</Button>
        <Button icon="refresh" disabled={dirty} onClick={() => action({ type: "reload" })}>重新读取配置</Button>
      </div>
      {dirty && <small>请先保存或取消其他页面的草稿。</small>}
    </div>
  }

  return <main className="settings-window launcher" data-theme={model.theme.toLowerCase()} style={style} onKeyDown={keyboard}>
    <header className="settings-titlebar" data-tauri-drag-region>
      <span data-tauri-drag-region className="settings-brand"><Icon name={page === "plugins" ? "puzzle" : "settings"} size={20} />
        {page === "plugins" ? "插件功能管理" : "轻坞设置"}</span>
      {page === "plugins" || page === "providers"
        ? <Button icon="back" onClick={() => switchPage("appearance")}>返回设置</Button>
        : <Button icon="back" onClick={() => action({ type: "back" })}>返回搜索</Button>}
    </header>
    <div className="settings-columns">
      <aside className="settings-sidebar">
        {page === "plugins" ? pluginList() : page === "providers" ? providerList() : <nav aria-label="设置分类">
          {pages.map(([key, title, icon]) => <button type="button" key={key} aria-current={key === page ? "page" : undefined}
            onClick={() => switchPage(key)}><Icon name={icon} />{title}</button>)}
        </nav>}
        <small>{model.build}</small>
      </aside>
      <article className="settings-body" aria-label={label}>
        <div className="settings-scroll">
          <div className="narrow-settings"><select aria-label="设置分类" value={page} onChange={event => switchPage(event.target.value as Page)}>
            {pages.map(([key, title]) => <option key={key} value={key}>{title}</option>)}
          </select></div>
          <div className="settings-row page-heading"><h1>{label}</h1>
            {page === "appearance" && <span className="setting-badge green">即时生效</span>}
            {page === "keys" && <span className="setting-badge">保存后生效</span>}
          </div>
          <fieldset className="settings-sections" disabled={busy}>
            {page === "appearance" ? appearance() : page === "keys" ? keys() : page === "local" ? local()
              : page === "providers" ? providers() : page === "plugins" ? plugins() : about()}
          </fieldset>
        </div>
        {(model.notice || model.status || error || page === "keys") && <div className="setting-footer">
          <div className={error ? "settings-feedback error" : "settings-feedback"} role={error ? "alert" : "status"}>
            {[error || model.status, model.notice].filter(Boolean).join(" ")}
          </div>
          {page === "keys" && <div className="settings-buttons"><Button disabled={busy} onClick={() => {
            setGeneralEdit(null); setMachineKey(noKey); resetRecording(); setError("")
          }}>取消</Button><Button disabled={busy} primary icon="check" onClick={saveGeneral}>保存设置</Button></div>}
        </div>}
      </article>
    </div>
    {modal?.type === "local" && localEdit && <Dialog title={localEdit.previous ? "编辑入口" : "添加本地启动"} busy={busy} cancel={cancelModal}
      buttons={<Button disabled={busy} primary icon="check" onClick={saveLocal}>保存</Button>}>
      <TextField label="本地路径" value={localEdit.path} name="local-path" limit={4096} placeholder="输入完整路径"
        change={path => setLocalEdit({ ...localEdit, path })} />
      <div className="settings-buttons"><Button disabled={busy} icon="app" onClick={() => browse(false)}>选择文件</Button>
        <Button disabled={busy} icon="folder" onClick={() => browse(true)}>选择文件夹</Button></div>
      <TextField label="名称（可选）" value={localEdit.name} placeholder="使用文件名或文件夹名"
        change={name => setLocalEdit({ ...localEdit, name })} />
      {error && <p role="alert" className="settings-feedback error">{error}</p>}
    </Dialog>}
    {modal?.type === "removeLocal" && <Dialog title="移除启动入口" busy={busy} cancel={cancelModal}
      buttons={<Button primary disabled={busy} onClick={() => action({ type: "removeLocal", revision, path: modal.entry[1] }, cancelModal)}>移除</Button>}>
      <p>从搜索中移除「{modal.entry[0]}」。</p>{error && <p role="alert" className="settings-feedback error">{error}</p>}
    </Dialog>}
    {modal?.type === "removeProvider" && <Dialog title="移除模型连接" busy={busy} cancel={cancelModal}
      buttons={<Button primary disabled={busy} onClick={() => action({ type: "removeProvider", revision, id: modal.provider.connection.id }, () => {
        setProviderEdit(null); setSelectedProvider(null); cancelModels(); cancelModal()
      })}>移除</Button>}>
      <p>移除「{modal.provider.connection.id}」后，引用它的翻译设置需要重新选择连接。</p>
      {error && <p role="alert" className="settings-feedback error">{error}</p>}
    </Dialog>}
    {modal?.type === "addBatch" && <Dialog title="添加本地启动" busy={busy} cancel={cancelModal}
      buttons={<Button primary disabled={busy} onClick={() => action({ type: "addLocalBatch", revision, paths: modal.paths }, cancelModal)}>添加</Button>}>
      <p>添加 {modal.paths.length} 个搜索入口，名称按所选路径生成。</p>
      <ul>{modal.paths.slice(0, 8).map(path => <li key={path}>{path}</li>)}</ul>
      {error && <p role="alert" className="settings-feedback error">{error}</p>}
    </Dialog>}
    {modal?.type === "discardProvider" && <Dialog title="连接有未保存的更改" busy={busy} cancel={cancelModal}
      buttons={<Button primary onClick={() => openProvider(modal.provider)}>放弃并切换</Button>}>
      <p>保存当前连接，或放弃本次修改后切换。</p>
    </Dialog>}
  </main>
}
