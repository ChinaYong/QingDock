import { invoke } from "@tauri-apps/api/core"
import { listen } from "@tauri-apps/api/event"
import { useEffect, useLayoutEffect, useRef, useState, type CSSProperties, type KeyboardEvent, type PointerEvent } from "react"
import { Icon } from "./icons"
import "./pick.css"

type MenuCommand = "open" | "elevate" | "reveal" | "pinHome" | "pinPanel" | "removeRecent" | "editShortcut"
type Row = { title: string; owner: string; glyph: string; icon: string | null;
  menu: { command: MenuCommand; label: string; separator: boolean }[] }
type Pick = {
  version: number; revision: string; visible: boolean; passive: boolean;
  kind: "text" | "files" | "image" | "unavailable" | "empty";
  title: string; subtitle: string; message: string; feedback: string;
  rows: Row[]; selected: number | null; manualTranslation: number | null;
  translation: { title: string; body: string } | null; translationReceipt: number;
  theme: "light" | "dark" | "system"; fontFamily: string; fontSize: number; grid: boolean;
}
type Command = { type: "snapshot" }
  | { type: "select"; row: number; revision: string }
  | { type: "activate"; row: number; keyboard: boolean; revision: string }
  | { type: "menu"; command: MenuCommand; row: number; revision: string }
  | { type: "layout"; grid: boolean; revision: string }
  | { type: "translation"; command: "copy" | "open" | "close"; receipt: number; revision: string }
  | { type: "measure"; height: number; revision: string }
  | { type: "dismiss"; revision: string }

const menuIcons: Record<MenuCommand, string> = {
  open: "back", elevate: "shield", reveal: "folder", pinHome: "pin", pinPanel: "pin",
  removeRecent: "trash", editShortcut: "edit",
}
const headers = { text: "text", files: "folder", image: "image", unavailable: "warning", empty: "grid" }
const initial: Pick = {
  version: 0, revision: "", visible: false, passive: true, kind: "empty", title: "", subtitle: "", message: "",
  feedback: "", rows: [], selected: null, manualTranslation: null, translation: null, translationReceipt: 0,
  theme: "system", fontFamily: "", fontSize: 14, grid: false,
}

export function PickPanel() {
  const [model, setModel] = useState(initial)
  const [error, setError] = useState("")
  const [menu, setMenu] = useState<{ row: number; revision: string; x: number; y: number } | null>(null)
  const [narrow, setNarrow] = useState(innerWidth < 342)
  const [localSelection, setLocalSelection] = useState<{ row: number; revision: string } | null>(null)
  const current = useRef(initial)
  const desired = useRef<typeof localSelection>(null)
  const selecting = useRef(false)
  const root = useRef<HTMLElement>(null)
  const popup = useRef<HTMLDivElement>(null)
  const actionInProgress = useRef(false)
  const press = useRef<{ row: number; revision: string; pointer: number; x: number; y: number; top: number; left: number } | null>(null)
  const lastClick = useRef<{ at: number; x: number; y: number } | null>(null)
  const grid = model.grid && !narrow && model.kind !== "unavailable" && model.rows.length >= 4
  const activeMenu = model.visible && menu?.revision === model.revision ? menu : null
  const selected = localSelection?.revision === model.revision ? localSelection.row : model.selected

  function receive(state: Pick | null) {
    if (!state || state.version <= current.current.version) return
    if (!state.visible || state.revision !== current.current.revision) {
      press.current = null
      desired.current = null
      setLocalSelection(null)
      setMenu(null)
      setError("")
    }
    current.current = state
    setModel(state)
  }

  async function send(input: Command) {
    try {
      receive(await invoke<Pick | null>("pick_request", { input }))
    } catch (reason) {
      if (!("revision" in input) || input.revision === current.current.revision) {
        setError(typeof reason === "string" ? reason : "无法连接轻坞宿主。")
      }
    }
  }

  useEffect(() => {
    let disposed = false
    const subscription = listen<Pick>("pick-state", event => { if (!disposed) receive(event.payload) })
    void subscription.then(() => { if (!disposed) void send({ type: "snapshot" }) }, () => {
      if (!disposed) setError("无法订阅超级面板状态。")
    })
    return () => { disposed = true; void subscription.then(unlisten => unlisten(), () => {}) }
  }, [])

  useEffect(() => {
    const onResize = () => setNarrow(innerWidth < 342)
    window.addEventListener("resize", onResize)
    return () => window.removeEventListener("resize", onResize)
  }, [])

  useEffect(() => {
    const element = root.current
    if (!model.visible || !element) return
    const observer = new ResizeObserver(() => {
      const height = Math.ceil(element.getBoundingClientRect().height) + 2
      void send({ type: "measure", height, revision: model.revision })
    })
    observer.observe(element)
    return () => observer.disconnect()
  }, [model.visible, model.revision])

  useEffect(() => {
    if (model.visible && !model.passive) {
      const focus = () => root.current?.focus({ preventScroll: true })
      focus()
      window.addEventListener("focus", focus)
      return () => window.removeEventListener("focus", focus)
    }
  }, [model.visible, model.passive])

  useLayoutEffect(() => {
    const element = popup.current
    if (!activeMenu || !element) return
    const place = () => {
      element.style.left = `${Math.max(7, Math.min(activeMenu.x, innerWidth - element.offsetWidth - 7))}px`
      element.style.top = `${Math.max(7, Math.min(activeMenu.y, innerHeight - element.offsetHeight - 7))}px`
    }
    place()
    if (!model.passive) element.querySelector("button")?.focus()
    window.addEventListener("resize", place)
    return () => window.removeEventListener("resize", place)
  }, [activeMenu, model.passive])

  function act(command: Command) {
    if (actionInProgress.current || !current.current.visible) return
    actionInProgress.current = true
    desired.current = null
    setLocalSelection(null)
    setError("")
    void send(command).finally(() => { actionInProgress.current = false })
  }

  async function select(row: number) {
    if (actionInProgress.current) return
    desired.current = { row, revision: current.current.revision }
    setLocalSelection(desired.current)
    if (selecting.current) return
    selecting.current = true
    try {
      while (desired.current) {
        const target: NonNullable<typeof localSelection> = desired.current
        await send({ type: "select", ...target })
        if (desired.current === target) { desired.current = null; setLocalSelection(null) }
      }
    } finally {
      selecting.current = false
    }
  }

  function closeMenu() {
    setMenu(null)
    if (!model.passive) root.current?.focus({ preventScroll: true })
  }

  function openMenu(row: number, x: number, y: number) {
    if (model.rows[row]?.menu.length) setMenu({ row, revision: model.revision, x, y })
  }

  function keyDown(event: KeyboardEvent<HTMLElement>) {
    if (model.passive || event.nativeEvent.isComposing || event.keyCode === 229) return
    if (activeMenu) {
      if (event.key === "Escape" || event.key === "Tab") { event.preventDefault(); closeMenu() }
      if (event.key === "ArrowDown" || event.key === "ArrowUp") {
        event.preventDefault()
        const buttons = [...(popup.current?.querySelectorAll("button") ?? [])]
        const index = buttons.indexOf(document.activeElement as HTMLButtonElement)
        buttons[(index + buttons.length + (event.key === "ArrowDown" ? 1 : -1)) % buttons.length]?.focus()
      }
      return
    }
    const { revision, rows, selected } = current.current
    const row = desired.current?.row ?? selected
    if (event.key === "Escape") { event.preventDefault(); act({ type: "dismiss", revision }); return }
    const target = event.target as HTMLElement
    if (target !== root.current && target.getAttribute("role") !== "option") return
    if (event.key === "Enter") {
      event.preventDefault()
      if (row !== null && !event.repeat && !event.ctrlKey && !event.altKey && !event.metaKey && !event.shiftKey) {
        act({ type: "activate", row, revision, keyboard: true })
      }
      return
    }
    if (event.key === "ContextMenu" || (event.shiftKey && event.key === "F10")) {
      event.preventDefault()
      if (row !== null) {
        const bounds = document.getElementById(`pick-${row}`)?.getBoundingClientRect()
        if (bounds) openMenu(row, bounds.left + 8, bounds.bottom)
      }
      return
    }
    const step = event.key === "ArrowDown" ? (grid ? 4 : 1) : event.key === "ArrowUp" ? (grid ? -4 : -1)
      : grid && event.key === "ArrowRight" ? 1 : grid && event.key === "ArrowLeft" ? -1 : 0
    if (step && rows.length) {
      event.preventDefault()
      const next = row === null ? 0 : Math.max(0, Math.min(rows.length - 1, row + step))
      if (target !== root.current) document.getElementById(`pick-${next}`)?.focus()
      else document.getElementById(`pick-${next}`)?.scrollIntoView({ block: "nearest" })
      void select(next)
    }
  }

  function moved(event: PointerEvent<HTMLElement>) {
    const previous = press.current
    if (previous && previous.pointer === event.pointerId && (Math.abs(previous.x - event.screenX) > 4
      || Math.abs(previous.y - event.screenY) > 4)) press.current = null
  }

  function beginRowPress(event: PointerEvent<HTMLButtonElement>, row: number, revision: string) {
    if (event.button !== 0 || !event.isPrimary) return
    const bounds = event.currentTarget.getBoundingClientRect()
    press.current = { row, revision, pointer: event.pointerId, x: event.screenX, y: event.screenY,
      top: bounds.top, left: bounds.left }
  }

  function endRowPress(event: PointerEvent<HTMLButtonElement>, row: number, revision: string) {
    const down = press.current
    press.current = null
    if (event.button !== 0 || down?.row !== row || down.pointer !== event.pointerId || down.revision !== revision
      || Math.abs(down.x - event.screenX) > 4 || Math.abs(down.y - event.screenY) > 4) return
    const bounds = event.currentTarget.getBoundingClientRect()
    if (bounds.top !== down.top || bounds.left !== down.left) return
    const last = lastClick.current
    if (last && event.timeStamp - last.at <= 500 && Math.abs(last.x - down.x) <= 4 && Math.abs(last.y - down.y) <= 4) {
      lastClick.current = null
      return
    }
    lastClick.current = { at: event.timeStamp, x: down.x, y: down.y }
    act({ type: "activate", row, revision, keyboard: false })
  }

  const style = { "--font-size": `${model.fontSize}px`,
    "--user-font": model.fontFamily ? JSON.stringify(model.fontFamily) : "Segoe UI Variable Text",
    "--menu-room": activeMenu ? `${(model.rows[activeMenu.row]?.menu.length ?? 0) * 31 + 30}px` : "0px" } as CSSProperties
  const revision = model.revision
  const dismissOnBlur = () => { press.current = null }

  return <main className="launcher pick-panel" data-theme={model.theme} ref={root} style={style} tabIndex={-1}
    aria-label="超级面板" onKeyDown={keyDown} onPointerMove={moved} onPointerCancel={dismissOnBlur}
    onPointerLeave={dismissOnBlur} onScrollCapture={dismissOnBlur} onPointerDown={event => {
      if (model.passive) event.preventDefault()
      if (activeMenu && !popup.current?.contains(event.target as Node)) setMenu(null)
    }} onContextMenu={event => event.preventDefault()}>
    <header className="pick-head" key={revision}>
      <span className={`result-icon ${model.kind}`}><Icon name={headers[model.kind]} size={19} /></span>
      <div className="pick-summary"><h1 title={model.title}>{model.title}</h1><small title={model.subtitle}>{model.subtitle}</small></div>
      <div className="pick-layout" role="group" aria-label="面板布局">
        <button className="icon-button" aria-label="列表模式" title="列表模式" aria-pressed={!model.grid}
          onClick={() => act({ type: "layout", revision, grid: false })}><Icon name="list" size={16} /></button>
        <button className="icon-button" aria-label="聚合模式" title="聚合模式" aria-pressed={model.grid}
          onClick={() => act({ type: "layout", revision, grid: true })}><Icon name="grid" size={16} /></button>
      </div>
    </header>

    {model.translation && <aside className="pick-translation" aria-label="自动翻译" key={`${revision}/${model.translationReceipt}`}>
      <header><span><Icon name="translate" size={15} />{model.translation.title}</span>
        <div aria-label="译文操作">
          {([ ["copy", "复制译文", "copy"], ["open", "查看完整翻译", "external"], ["close", "收起本次翻译", "close"] ] as const)
            .map(([command, label, glyph]) => <button className="icon-button" key={command} aria-label={label} title={label}
              onClick={() => act({ type: "translation", command, revision, receipt: model.translationReceipt })}>
              <Icon name={glyph} size={15} />
            </button>)}
        </div>
      </header>
      <div className="translation-text">{model.translation.body}</div>
    </aside>}

    {model.message && <div className="pick-message" role="status">{model.message}</div>}
    {!!model.rows.length && <>
      <div className="section-title pick-caption">
        <span><Icon name={model.kind === "empty" ? "pin" : "layers"} size={15} />{model.kind === "empty" ? "固定应用与通用动作" : "匹配动作"}</span>
        {!model.translation && model.manualTranslation !== null
          ? <button className="flat" onClick={() => act({ type: "activate", row: model.manualTranslation!, revision, keyboard: false })}>
              <Icon name="translate" size={15} />翻译选区</button>
          : <small>{model.rows.length} 项</small>}
      </div>
      <div className={`pick-results${grid ? " pick-grid" : ""}`} role="listbox" aria-label="候选动作">
        {model.rows.map((row, index) => <button key={`${revision}/${index}`} id={`pick-${index}`} className="result pick-result"
          type="button" role="option" aria-selected={index === selected} tabIndex={index === (selected ?? 0) ? 0 : -1}
          aria-label={`${row.title} · ${row.owner}`} title={`${row.title} · ${row.owner}`}
          onPointerDown={event => beginRowPress(event, index, revision)}
          onPointerUp={event => endRowPress(event, index, revision)}
          onClick={event => { if (event.detail === 0 && !model.passive) act({ type: "activate", row: index, revision, keyboard: true }) }}
          onContextMenu={event => { event.preventDefault(); openMenu(index, event.clientX, event.clientY) }}>
          <span className={`result-icon ${row.glyph}`}>{row.icon ? <img alt="" src={row.icon} /> : <Icon name={row.glyph} size={grid ? 21 : 17} />}</span>
          <span className="result-title">{row.title}</span>
          {!grid && <><small className="result-owner">{row.owner}</small><Icon name="right" size={14} /></>}
        </button>)}
      </div>
    </>}
    {(error || model.feedback) && <div className="feedback" role="status">{error || model.feedback}</div>}
    {activeMenu && <div className="result-menu" role="menu" aria-label="结果操作" ref={popup}>
      {model.rows[activeMenu.row]?.menu.filter(item => item.command !== "editShortcut").map((entry, index) =>
        <div className={entry.separator && index ? "separator" : undefined} role="presentation" key={entry.command}>
          <button type="button" role="menuitem" onClick={() => {
            closeMenu(); act({ type: "menu", command: entry.command, row: activeMenu.row, revision })
          }}><Icon name={menuIcons[entry.command]} size={15} />{entry.label}</button>
        </div>)}
    </div>}
  </main>
}
