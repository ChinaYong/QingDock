import { invoke, isTauri } from "@tauri-apps/api/core"
import { listen } from "@tauri-apps/api/event"
import { useEffect, useLayoutEffect, useRef, useState, type CSSProperties, type KeyboardEvent } from "react"
import { createRoot } from "react-dom/client"
import { Icon } from "./icons"
import { PickPanel } from "./pick"
import { SettingsPage } from "./settings"
import { QuickWorkbench } from "./quick"
import "./style.css"

type MenuCommand = "open" | "elevate" | "reveal" | "pinHome" | "pinPanel" | "removeRecent" | "editShortcut"
type Row = { title: string; owner: string; glyph: string; icon: string | null; pinned: boolean;
  menu: { command: MenuCommand; label: string; separator: boolean }[] }
type Menu = Selection & { x: number; y: number }

type Snapshot = {
  version: number
  revision: string
  query: string
  selected: number | null
  rows: Row[]
  feedback: string
  preview: { title: string; body: string } | null
  object: string
  recentCount: number
  recentsExpanded: boolean
  fontFamily: string
  fontSize: number
  theme: "dark" | "light" | "system"
  grid: boolean
  visible: boolean
}

type Input =
  | { type: "snapshot" | "settings" | "paste" | "hide" }
  | { type: "query"; value: string }
  | { type: "select" | "activate"; row: number; revision: string }
  | { type: "menu"; command: MenuCommand; row: number; revision: string }
  | { type: "toggleRecents" | "clearObject"; revision: string }
  | { type: "measure"; height: number; revision: string }

type Selection = { row: number; revision: string }

const initial: Snapshot = {
  version: 0, revision: "", query: "", selected: null, rows: [],
  feedback: "", preview: null, object: "", recentCount: 0, recentsExpanded: false,
  fontFamily: "", fontSize: 14, theme: "system", grid: true, visible: false,
}

const menuIcons: Record<MenuCommand, string> = {
  open: "back", elevate: "shield", reveal: "folder", pinHome: "pin", pinPanel: "pin",
  removeRecent: "trash", editShortcut: "edit",
}

function Launcher() {
  const [model, setModel] = useState(initial)
  const [query, setQuery] = useState("")
  const [error, setError] = useState("")
  const [selection, setSelection] = useState<Selection | null>(null)
  const [menu, setMenu] = useState<Menu | null>(null)
  const [help, setHelp] = useState(false)
  const launcher = useRef<HTMLElement>(null)
  const popup = useRef<HTMLDivElement>(null)
  const input = useRef<HTMLInputElement>(null)
  const list = useRef<HTMLDivElement>(null)
  const latest = useRef(initial)
  const draft = useRef("")
  const sending = useRef(false)
  const selecting = useRef(false)
  const committing = useRef(false)
  const pendingSelection = useRef<Selection | null>(null)
  const composing = useRef(false)
  const grid = model.grid && model.rows.length > 1
  const ready = model.visible && query === model.query
  const selected = selection?.revision === model.revision ? selection.row : model.selected
  const idle = !query.trim() && !model.object
  const activeMenu = ready && menu?.revision === model.revision ? menu : null

  function receive(state: Snapshot | null) {
    if (!state || state.version <= latest.current.version) return
    const reopening = state.visible && !latest.current.visible
    latest.current = state
    setModel(state)
    if (!state.visible || (pendingSelection.current && pendingSelection.current.revision !== state.revision)) {
      pendingSelection.current = null
      setSelection(null)
    }
    if (reopening || (!sending.current && !composing.current)) {
      draft.current = state.query
      setQuery(state.query)
    }
  }

  async function send(command: Input) {
    try {
      setError("")
      const response = await invoke<Snapshot | null>("home_request", { input: command })
      receive(response)
      return response
    } catch (reason) {
      setError(typeof reason === "string" ? reason : "无法连接轻坞宿主。")
      return null
    }
  }

  async function flushQuery() {
    if (sending.current || composing.current || !isTauri()) return
    sending.current = true
    try {
      while (latest.current.visible && latest.current.query !== draft.current && !composing.current) {
        const value = draft.current
        const response = await send({ type: "query", value })
        if (!response?.visible || response.query !== value) break
      }
    } finally {
      sending.current = false
    }
  }

  function setDraft(value: string) {
    setHelp(false)
    draft.current = value
    setQuery(value)
    void flushQuery()
  }

  useEffect(() => {
    if (!isTauri()) return
    let disposed = false
    const subscription = listen<Snapshot>("home-state", event => {
      if (!disposed) receive(event.payload)
    })
    void subscription.then(() => {
      if (!disposed) void send({ type: "snapshot" })
    }, () => setError("无法订阅轻坞首页状态。"))
    return () => {
      disposed = true
      void subscription.then(unlisten => unlisten(), () => {})
    }
  }, [])

  useEffect(() => {
    if (model.visible) input.current?.focus()
    function focusSearch() { input.current?.focus() }
    window.addEventListener("focus", focusSearch)
    return () => window.removeEventListener("focus", focusSearch)
  }, [model.visible])

  useEffect(() => {
    const element = launcher.current
    if (!element || !model.visible || !isTauri()) return
    const observer = new ResizeObserver(() => {
      const height = Math.ceil(element.getBoundingClientRect().height)
      void invoke("home_request", { input: { type: "measure", height, revision: model.revision } }).catch(() => {})
    })
    observer.observe(element)
    return () => observer.disconnect()
  }, [model.visible, model.revision])

  useLayoutEffect(() => {
    if (!activeMenu || !popup.current) return
    const element = popup.current
    const place = () => {
      element.style.left = `${Math.max(7, Math.min(activeMenu.x, innerWidth - element.offsetWidth - 7))}px`
      element.style.top = `${Math.max(7, Math.min(activeMenu.y, innerHeight - element.offsetHeight - 7))}px`
    }
    place()
    element.querySelector("button")?.focus()
    window.addEventListener("resize", place)
    return () => window.removeEventListener("resize", place)
  }, [activeMenu])

  useEffect(() => {
    list.current?.querySelector('[aria-selected="true"]')?.scrollIntoView({ block: "nearest" })
  }, [selected, model.revision, grid])

  async function flushSelection() {
    if (selecting.current) return
    selecting.current = true
    try {
      while (pendingSelection.current) {
        const requested = pendingSelection.current
        await send({ type: "select", ...requested })
        if (pendingSelection.current === requested) {
          pendingSelection.current = null
          setSelection(null)
        }
      }
    } finally {
      selecting.current = false
    }
  }

  function choose(type: "select" | "activate" | "menu", row: number, command?: MenuCommand) {
    const current = latest.current
    if (!current.visible || current.query !== draft.current || current.revision !== model.revision
      || composing.current || committing.current || !current.rows[row]) return
    const target = { row, revision: current.revision }
    if (type === "select") {
      pendingSelection.current = target
      setSelection(target)
      void flushSelection()
      return
    }
    committing.current = true
    pendingSelection.current = null
    setSelection(target)
    void send(type === "menu" ? { type, command: command!, ...target } : { type, ...target }).finally(() => {
      committing.current = false
      setSelection(null)
    })
  }

  function openMenu(row: number, x: number, y: number) {
    if (!ready || !model.rows[row]?.menu.length) return
    choose("select", row)
    setHelp(false)
    setMenu({ row, revision: model.revision, x, y })
  }

  function closeMenu() {
    setMenu(null)
    input.current?.focus()
  }

  function rowInDirection(row: number, direction: 1 | -1) {
    const current = document.getElementById(`result-${row}`)?.getBoundingClientRect()
    if (!current || !list.current) return row
    const x = (current.left + current.right) / 2
    let next = row
    let vertical = Infinity
    let horizontal = Infinity
    for (const option of list.current.querySelectorAll<HTMLButtonElement>('[role="option"]')) {
      const bounds = option.getBoundingClientRect()
      const distance = (bounds.top - current.top) * direction
      const across = Math.abs((bounds.left + bounds.right) / 2 - x)
      if (distance > 2 && (distance < vertical || (distance === vertical && across < horizontal))) {
        next = Number(option.id.slice("result-".length))
        vertical = distance
        horizontal = across
      }
    }
    return next
  }

  function onKeyDown(event: KeyboardEvent<HTMLElement>) {
    if (composing.current || event.nativeEvent.isComposing || event.keyCode === 229) return
    if (activeMenu) {
      if (event.key === "Escape" || event.key === "Tab") {
        event.preventDefault()
        closeMenu()
      }
      if (["ArrowDown", "ArrowUp", "Home", "End"].includes(event.key)) {
        event.preventDefault()
        const buttons = [...(popup.current?.querySelectorAll("button") ?? [])]
        const index = buttons.indexOf(document.activeElement as HTMLButtonElement)
        const next = event.key === "Home" ? 0 : event.key === "End" ? buttons.length - 1
          : (index + buttons.length + (event.key === "ArrowDown" ? 1 : -1)) % buttons.length
        buttons[next]?.focus()
      }
      return
    }
    if (event.key === "Escape") {
      event.preventDefault()
      if (help) setHelp(false)
      else if (model.object && ready) void send({ type: "clearObject", revision: model.revision })
      else void send({ type: "hide" })
      return
    }
    const target = event.target as HTMLElement
    const navigating = target === input.current || target.getAttribute("role") === "option"
    if (!navigating) return
    const pending = pendingSelection.current
    const currentRow = pending?.revision === model.revision ? pending.row : latest.current.selected
    if (event.key === "Tab" && !event.shiftKey && target === input.current && ready && model.rows.length) {
      event.preventDefault()
      list.current?.querySelector<HTMLButtonElement>(`#result-${currentRow ?? 0}`)?.focus()
      return
    }
    if (event.key === "Enter") {
      event.preventDefault()
      if (!event.repeat && !event.ctrlKey && !event.shiftKey && !event.altKey && !event.metaKey && currentRow !== null) {
        choose("activate", currentRow)
      }
      return
    }
    if ((event.shiftKey && event.key === "F10") || event.key === "ContextMenu") {
      event.preventDefault()
      if (currentRow !== null) {
        const bounds = document.getElementById(`result-${currentRow}`)?.getBoundingClientRect()
        if (bounds) openMenu(currentRow, bounds.left + 12, bounds.bottom)
      }
      return
    }
    if (event.key === "Delete" && !event.repeat && target !== input.current && idle && currentRow !== null
      && model.rows[currentRow]?.menu.some(entry => entry.command === "removeRecent")) {
      event.preventDefault()
      choose("menu", currentRow, "removeRecent")
      return
    }
    const vertical = event.key === "ArrowDown" || event.key === "ArrowUp"
    const step = event.key === "ArrowDown" ? 1 : event.key === "ArrowUp" ? -1
      : grid && target !== input.current && event.key === "ArrowRight" ? 1
      : grid && target !== input.current && event.key === "ArrowLeft" ? -1 : 0
    if (step && ready && model.rows.length) {
      event.preventDefault()
      const next = currentRow === null ? 0 : grid && vertical ? rowInDirection(currentRow, step > 0 ? 1 : -1)
        : Math.max(0, Math.min(model.rows.length - 1, currentRow + step))
      if (next === currentRow) return
      if (target !== input.current) list.current?.querySelector<HTMLButtonElement>(`#result-${next}`)?.focus()
      else choose("select", next)
    }
  }

  const status = error || model.feedback
  const font = {
    "--font-size": `${model.fontSize}px`,
    "--user-font": model.fontFamily ? JSON.stringify(model.fontFamily) : "Segoe UI Variable Text",
    "--menu-room": activeMenu ? `${(model.rows[activeMenu.row]?.menu.length ?? 0) * 31 + 38}px` : "0px",
  } as CSSProperties
  const rows = model.rows.map((row, index) => {
    const queryStart = query.trim() ? row.title.toLowerCase().indexOf(query.trim().toLowerCase()) : -1
    return <button className="result" id={`result-${index}`} key={`${model.revision}/${index}`}
      role="option" aria-label={`${row.title} · ${row.owner}`} aria-selected={index === selected}
      tabIndex={index === (selected ?? 0) ? 0 : -1} title={`${row.title} · ${row.owner}`}
      onClick={() => choose("activate", index)} onFocus={() => choose("select", index)}
      onContextMenu={event => { event.preventDefault(); openMenu(index, event.clientX, event.clientY) }}>
      <span className={`result-icon ${row.glyph}`} aria-hidden="true">
        {row.icon ? <img alt="" src={row.icon} /> : <Icon name={row.glyph} size={grid ? 25 : 19} />}
      </span>
      <span className="result-title">{queryStart < 0 ? row.title : <>{row.title.slice(0, queryStart)}
        <mark>{row.title.slice(queryStart, queryStart + query.trim().length)}</mark>{row.title.slice(queryStart + query.trim().length)}</>}</span>
      {!grid && <span className="result-owner">{row.owner}</span>}
      {index === selected && <span className="enter" aria-hidden="true">{grid ? <Icon name="back" size={14} /> : <kbd>Enter</kbd>}</span>}
    </button>
  })
  const recent = idle ? rows.filter((_, index) => !model.rows[index].pinned) : rows
  const pinned = idle ? rows.filter((_, index) => model.rows[index].pinned) : []
  const caption = model.object ? (model.object.startsWith("文件") || model.object.startsWith("路径") ? "文件动作" : "图片动作")
    : idle ? "最近使用" : query.trim() === ">" ? "插件动作" : "匹配结果"

  return (
    <main className="launcher" ref={launcher} style={font} data-theme={model.theme} onKeyDown={onKeyDown}
      onPointerDown={event => { if (activeMenu && !popup.current?.contains(event.target as Node)) setMenu(null) }}>
      <header className="search">
        <div className="query">
          <Icon name="search" size={21} />
          {model.object && <div className="chip"><Icon name="clipboard" /><span>{model.object}</span>
            <button className="icon-button" aria-label="移除对象" onClick={() => void send({ type: "clearObject", revision: model.revision })}><Icon name="close" size={14} /></button></div>}
          <input ref={input} aria-label="搜索应用和指令" placeholder={model.object ? "筛选适用动作…" : "搜索应用、指令，或粘贴图片"}
            role="combobox" aria-autocomplete="list" aria-controls="results"
            aria-expanded={model.rows.length > 0}
            aria-activedescendant={ready && selected !== null ? `result-${selected}` : undefined}
            autoComplete="off" spellCheck={false} maxLength={32768} value={query}
            onChange={event => setDraft(event.currentTarget.value)}
            onCompositionStart={() => { composing.current = true }}
            onCompositionEnd={event => {
              composing.current = false
              setDraft(event.currentTarget.value)
            }}
            onPaste={event => {
              if (Array.from(event.clipboardData.items).some(item => item.kind === "file")) {
                event.preventDefault()
                if (ready) void send({ type: "paste" })
              }
            }} />
          {query && <button className="clear icon-button" aria-label="清空搜索" onClick={() => {
            setDraft("")
            input.current?.focus()
          }}><Icon name="close" /></button>}
        </div>
        <button className="tool icon-button" aria-label="轻坞设置" title="轻坞设置" onClick={() => void send({ type: "settings" })}>
          <Icon name="settings" size={21} />
        </button>
      </header>
      {!!model.rows.length && <div className="section-title">
        <span><Icon name={idle ? (recent.length ? "clock" : "pin") : "layers"} size={15} />{idle && !recent.length ? "已固定" : caption}</span>
        {idle && model.recentCount > 12
          ? <button className="flat" onClick={() => void send({ type: "toggleRecents", revision: model.revision })}
              aria-expanded={model.recentsExpanded} aria-controls="results">
              {model.recentsExpanded ? "收起" : `展开 (${model.recentCount})`}<Icon name={model.recentsExpanded ? "up" : "down"} size={14} />
            </button>
          : <button className="icon-button help" aria-label="操作提示" aria-expanded={help} onClick={() => setHelp(!help)}><Icon name="help" size={16} /></button>}
      </div>}
      {help && <div className="help-panel"><span><kbd>Tab</kbd> 选择　<kbd>Enter</kbd> 执行　<kbd>Esc</kbd> 收起</span>
        <button className="flat" onClick={() => void send({ type: "paste" })}><Icon name="clipboard" size={15} />粘贴图片或文件</button></div>}
      <div className={`results ${pinned.length && recent.length ? "has-pins" : ""}`} role="listbox" aria-label="候选结果"
        aria-busy={model.visible && !ready} id="results" ref={list}>
        {!!recent.length && <div className={`rows ${grid ? "grid" : ""}`} role="group" aria-label={caption}>{recent}</div>}
        {!!pinned.length && !!recent.length && <div className="section-title fixed"><span><Icon name="pin" size={15} />已固定</span><small>{pinned.length} 项</small></div>}
        {!!pinned.length && <div className={`rows ${grid ? "grid" : ""}`} role="group" aria-label="已固定">{pinned}</div>}
      </div>
      {!model.rows.length && <div className="empty" role="status">
        <Icon name={idle ? "clock" : "search"} size={27} />
        <strong>{idle ? "还没有最近使用" : ready ? "没有匹配结果" : "正在搜索…"}</strong>
        {(idle || ready) && <small>{idle ? "输入应用名称或拼音开始搜索" : "换个关键词，或输入 > 浏览插件动作"}</small>}
      </div>}
      {model.preview && ready && <aside className="preview"><strong>{model.preview.title}</strong><p>{model.preview.body}</p></aside>}
      {status && <div className="feedback" role="status">{status}</div>}
      {activeMenu && <div className="result-menu" role="menu" aria-label="结果操作" ref={popup}>
        {model.rows[activeMenu.row]?.menu.map((entry, index) => <div className={entry.separator && index ? "separator" : undefined}
          role="presentation" key={entry.command}>
          <button type="button" role="menuitem" onClick={() => { closeMenu(); choose("menu", activeMenu.row, entry.command) }}>
            <Icon name={menuIcons[entry.command]} size={15} />{entry.label}
          </button>
        </div>)}
      </div>}
    </main>
  )
}

const surface = location.hash === "#quick" ? <QuickWorkbench /> : location.hash === "#settings" ? <SettingsPage />
  : location.hash === "#pick" ? <PickPanel /> : <Launcher />
createRoot(document.getElementById("root")!).render(surface)
