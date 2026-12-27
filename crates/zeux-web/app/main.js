// The browser's side of Zeux's hidden browser (docs/PLAN.md §9.2): Electron runs this, and
// `zeux_web` (src/engine.rs) starts it and tells it what to do, a line of JSON each, over a pipe that
// is theirs alone. No port is open, and nothing of this is in a page: a page has no `require`, no
// preload script and no bridge to here.
//
// What a page may do is decided here: where it goes, and when it has the microphone or the screen.
'use strict'
const { app, BrowserWindow, Menu, desktopCapturer, dialog, session } = require('electron')
const { once } = require('events')
const net = require('net')
const path = require('path')

// (Electron would show the user a window with the error, over whatever they're doing: it goes to the
// log instead, and the browser runs on, as it does with that window)
process.on('uncaughtException', e => console.error('failed:', e?.stack ?? e))

const { pipe, root } = JSON.parse(process.env.ZEUX_BROWSER)

/// The size of a hidden page: a tall window's. A chat's page asks for as many messages as fill it, so
/// that what the user sees of a chat comes at once.
const SIZE = { width: 1280, height: 2720 }
/// How often a hidden page may draw itself, a second: hardly ever, and as any page does while it's in
/// front. Nobody sees it, but what a page opens takes a few pictures to be there.
const DRAWS = { back: 1, front: 60 }
/// How long a page may keep the microphone once the call is over, in milliseconds.
const LETS_GO = 8000
/// How long after the user picked what to share a page may begin to capture it.
const SHARES = 15000
/// The largest file fetched, in bytes.
const LARGEST = 200 << 20
/// How much of the answers the browser keeps for later, in bytes.
const KEPT = 24 << 20

/// The pages, by their number.
const pages = new Map()

app.setPath('userData', path.join(root, 'browser'))
// (The graphics card stays on: it makes the video of a shared screen, which the processor does worse and
// too slowly beside a game, and then the site sends a smaller picture. It takes some 30 MB)
// (what it says it is: the Chromium it is, without the names of Zeux and Electron after it, as nn
// chose on Dec 27. Nothing else about it is changed)
app.userAgentFallback = app.userAgentFallback.replace(/ (?:zeux|Electron)\/\S+/g, '')
Menu.setApplicationMenu(null)
app.on('window-all-closed', () => {})

// ---- the pipe ----

const zeux = process.platform === 'win32' ? net.connect(pipe) : new net.Socket({ fd: 3 })
const say = o => zeux.write(JSON.stringify(o) + '\n')
let rest = ''
zeux.setEncoding('utf8')
zeux.on('data', data => {
  // (not `readline`: it also takes U+2028, which may be in a text, for the end of a line)
  const lines = (rest + data).split('\n')
  rest = lines.pop()
  for (const line of lines) {
    const o = JSON.parse(line)
    try { does[o.do](o, pages.get(o.page)) } catch (e) { failed(o, e) }
  }
})
// (Zeux is gone, however it went)
zeux.on('error', () => {})
zeux.on('close', () => {
  does.quit()
  setTimeout(() => app.exit(), 4000)
})

const failed = (o, e) => {
  if (o.ask) return say({ answer: o.ask, error: String(e?.message ?? e) })
  if (o.do !== 'open') return console.error(`${o.do}: ${e?.message}`)
  say({ page: o.page, failed: { url: o.url, error: `the browser couldn't open a page (${e?.message})` } })
  say({ page: o.page, closed: true })
}

/// What Zeux asks for.
const does = {
  open,

  close(o, p) {
    if (p) p.shown ? p.win.close() : p.win.destroy()
  },

  /// The page is in front of the user, or a tab in the background.
  front({ front }, p) {
    if (!p) return
    if (p.shown) {
      if (front) {
        if (p.win.isMinimized()) p.win.restore()
        p.win.focus()
      }
      return
    }
    p.wc.setFrameRate(front ? DRAWS.front : DRAWS.back)
    p.wc.debugger.sendCommand('Emulation.setFocusEmulationEnabled', { enabled: front }).catch(() => {})
  },

  /// The user is in a call in this page, or left it.
  call({ on }, p) {
    if (!p) return
    Object.assign(p, { call: on, calls: p.calls + 1, share: 0, granted: null, camera: p.own && p.camera })
    p.deaf = false
    p.wc.setAudioMuted(!on)
    if (!on) letsGo(p)
  },

  /// The call isn't heard, though the page would play it.
  deafen({ on }, p) {
    if (!p?.call) return
    p.wc.setAudioMuted(p.deaf = on)
  },

  /// The user picked something of their screen: the page may begin to capture that once, now.
  share(_, p) {
    if (p?.call) p.share = Date.now() + SHARES
  },

  /// The user turned their camera on in the page's call, or off.
  camera({ on }, p) {
    if (p?.call) p.camera = on
  },

  /// What Zeux saw when it looked whether the microphone is on.
  listens({ look, on }) {
    looks.get(look)?.(on)
    looks.delete(look)
  },

  /// Something for the browser's own tools (DevTools' protocol), which work from outside of the page.
  tools({ ask, method, params }, p) {
    if (!p) throw new Error('the page is gone')
    p.wc.debugger.sendCommand(method, params).then(ok => say({ answer: ask, ok }), e => say({ answer: ask, error: e.message }))
  },

  get(o, p) {
    if (!p) throw new Error('the page is gone')
    get(o, p).then(() => say({ answer: o.ask, ok: null }), e => failed(o, e))
  },

  /// Empties a profile. (Its folder stays open for as long as the browser runs.)
  forget(o) {
    const s = session.fromPath(o.profile)
    Promise.all([s.clearStorageData(), s.clearCache(), s.clearAuthCache()]).then(() => say({ answer: o.ask, ok: null }), e => failed(o, e))
  },

  quit() {
    for (const p of pages.values()) {
      p.ses.flushStorageData()
      p.win.destroy()
    }
    app.quit()
  },
}

// ---- a page ----

function open(o) {
  const ses = session.fromPath(o.profile)
  guard(ses)
  const web = { session: ses, sandbox: true, contextIsolation: true, nodeIntegration: false, spellcheck: false }
  const win = new BrowserWindow(o.shown
    ? { width: 980, height: 720, center: true, title: o.title, icon: path.join(__dirname, 'icon.png'), webPreferences: web }
    // (nothing of it is seen, so its pictures aren't loaded, and nobody could answer its dialogs)
    : { show: false, frame: false, thickFrame: false, skipTaskbar: true, webPreferences: { ...web, offscreen: true, images: false, disableDialogs: true } })
  const wc = win.webContents
  const p = { ...o, ses, win, wc, call: false, calls: 0, holds: false, share: 0, granted: null, camera: false }
  pages.set(o.page, p)
  const see = seen => say({ page: o.page, ...seen })

  // it stays at its site, and opens no other windows
  const stays = e => { if (e.isMainFrame !== false && !itsSite(e.url, o.hosts)) e.preventDefault() }
  wc.on('will-navigate', stays)
  wc.on('will-redirect', stays)
  wc.setWindowOpenHandler(() => ({ action: 'deny' }))
  // A page that is closed is closed: one that asks first ("Leave site?", in a call) would stay, with
  // the microphone, after Zeux is gone.
  wc.on('will-prevent-unload', e => e.preventDefault())

  const at = url => {
    if (url === 'about:blank') return
    // (whose page it is stays in sight while a password is typed)
    if (o.shown) win.setTitle(`${o.title} (${new URL(url).host})`)
    see({ address: url })
  }
  wc.on('did-navigate', (_, url) => at(url))
  wc.on('did-navigate-in-page', (_, url, main) => { if (main) at(url) })
  wc.on('page-title-updated', (e, title) => { e.preventDefault(); see({ title }) })
  win.on('page-title-updated', e => e.preventDefault())
  // (-3: it goes elsewhere instead)
  wc.on('did-fail-load', (_, code, error, url, main) => { if (main && code !== -3) see({ failed: { url, error } }) })
  wc.on('render-process-gone', (_, d) => see({ crashed: `${d.reason} (${d.exitCode})` }))
  win.on('closed', () => { pages.delete(o.page); see({ closed: true }) })

  if (o.shown) byHand(p)
  else {
    // (a window's first size is no larger than the screen)
    win.setBounds({ x: 0, y: 0, ...SIZE })
    win.hide()
    wc.setFrameRate(DRAWS.back)
    wc.setAudioMuted(true)
  }

  // What the page receives; the rest is dropped by its name, unread: what it sends has the token.
  const heard = new Set(o.heard)
  wc.debugger.attach('1.3')
  wc.debugger.on('message', (_, method, params) => { if (heard.has(method)) see({ event: method, params }) })
  // It starts empty, and goes to the site once it's listened to: the first frame of a compressed
  // WebSocket is needed to read the ones after it.
  wc.loadURL('about:blank')
    .then(() => wc.debugger.sendCommand('Network.enable', { maxTotalBufferSize: KEPT, maxResourceBufferSize: KEPT / 2, maxPostDataSize: 0 }))
    .catch(e => { see({ failed: { url: o.url, error: `the browser can't be listened to (${e.message})` } }); throw e })
    .then(() => wc.loadURL(o.url))
    // (what went wrong was said above)
    .catch(() => {})
}

const itsSite = (url, hosts) => {
  let u
  try { u = new URL(url) } catch { return false }
  return u.protocol === 'https:' && !u.username && !u.password && hosts.some(h => u.hostname === h || u.hostname.endsWith(`.${h}`))
}

/// In a window: what's done with a text, by the right button too, and how big the page is.
function byHand({ win, wc }) {
  wc.on('context-menu', (_, { editFlags: can, isEditable, selectionText }) => {
    const items = isEditable
      ? [{ role: 'undo', enabled: can.canUndo }, { role: 'redo', enabled: can.canRedo }, { type: 'separator' }, { role: 'cut', enabled: can.canCut }, { role: 'copy', enabled: can.canCopy }, { role: 'paste', enabled: can.canPaste }, { role: 'selectAll' }]
      : selectionText ? [{ role: 'copy' }] : []
    if (items.length) Menu.buildFromTemplate(items).popup({ window: win })
  })
  wc.on('before-input-event', (e, key) => {
    if (key.type !== 'keyDown' || !key.control || key.alt) return
    const by = { '+': 0.5, '=': 0.5, '-': -0.5 }[key.key]
    if (by) wc.setZoomLevel(Math.max(-3, Math.min(5, wc.getZoomLevel() + by)))
    else if (key.key === '0') wc.setZoomLevel(0)
    else return
    e.preventDefault()
  })
}

// ---- what it may have ----

const guarded = new WeakSet()
const of = wc => wc && [...pages.values()].find(p => p.wc === wc)

/// Nothing a page may ask for but the microphone, in a call, and there the camera while the user has
/// it on, and once the screen, each time they picked what to share; in the user's own window, the
/// camera and the screen if they say so.
function guard(ses) {
  if (guarded.has(ses)) return
  guarded.add(ses)
  ses.setPermissionRequestHandler((wc, kind, done, d) => {
    const p = of(wc)
    if (!p?.call || !d.isMainFrame || !itsSite(d.securityOrigin ?? d.requestingUrl, p.hosts)) return done(false)
    may(p, kind, d.mediaTypes ?? []).then(done, () => done(false))
  })
  // (a page that is told "never" doesn't even ask: whether it has the microphone is decided above)
  ses.setPermissionCheckHandler((wc, kind, origin, d) => {
    const p = of(wc)
    if (!p || !d.isMainFrame || !itsSite(origin, p.hosts)) return false
    if (kind === 'media') return d.mediaType === 'audio' || p.call
    return kind === 'speaker-selection' ? p.call : kind === 'clipboard-sanitized-write' && p.shown
  })
  // Only what was picked, and never what the computer plays, which has the others in the call in it.
  ses.setDisplayMediaRequestHandler(({ frame }, give) => {
    const p = [...pages.values()].find(p => p.wc.mainFrame === frame), video = p?.granted
    if (p) p.granted = null
    give(video ? { video } : null)
  })
  ses.setSpellCheckerEnabled(false)
  ses.on('will-download', e => e.preventDefault())
}

async function may(p, kind, what) {
  if (kind === 'media' && what.join() === 'audio') {
    // (one that's wireless takes a while)
    for (const ms of [500, 2500, 6000]) setTimeout(tells, ms, p)
    return true
  }
  if (kind === 'media') return p.camera ||= p.own && await agrees(p)
  if (kind !== 'display-capture') return false
  if (p.own) return !!(p.granted = await picks(p))
  if (p.share < Date.now()) return false
  p.share = 0
  // (one that names its screen itself has it with this. One that doesn't is given the first, or on
  // Wayland what the user picks in the system's own window, and no sound, whatever it asked for)
  p.granted = (await desktopCapturer.getSources({ types: ['screen'], thumbnailSize: { width: 0, height: 0 } }))[0]
  return !!p.granted
}

const agrees = async p => (await dialog.showMessageBox(p.win, { type: 'question', message: `May ${new URL(p.wc.getURL()).host} use your camera?`, detail: 'Only in this window, until you close it.', buttons: ['Allow', "Don't allow"], defaultId: 0, cancelId: 1, noLink: true })).response === 0

/// The user picks a screen or a window.
async function picks(p) {
  const all = await desktopCapturer.getSources({ types: ['screen', 'window'], thumbnailSize: { width: 96, height: 54 } })
  // (on Wayland the system's own window asked already)
  if (all.length < 2) return all[0]
  return new Promise(done => {
    const item = s => ({ label: s.name.replaceAll('&', '&&').slice(0, 80), icon: s.thumbnail.isEmpty() ? undefined : s.thumbnail, click: () => done(s) })
    const [screens, windows] = ['screen:', 'window:'].map(k => all.filter(s => s.id.startsWith(k)).map(item))
    // (closed without a click; a click may come a moment after)
    Menu.buildFromTemplate([...screens, { type: 'separator' }, ...windows]).popup({ window: p.win, callback: () => setTimeout(done, 300) })
  })
}

/// Whether the browser records with a microphone now, as the system says; null: it can't be told. Zeux
/// looks (src/sound.rs). Nothing is asked of the page: looking through its objects for a live track
/// (`Runtime.queryObjects`) crashes Discord's at once.
function listens(p) {
  return new Promise(done => {
    looks.set(++looked, done)
    setTimeout(look => does.listens({ look, on: null }), 5000, looked)
    say({ page: p.page, look: looked })
  })
}
const looks = new Map()
let looked = 0

/// Tells Zeux whether the page has the microphone it was given in its call.
async function tells(p) {
  const on = await listens(p) ?? true
  if (pages.has(p.page) && p.call && on !== p.holds) say({ page: p.page, microphone: p.holds = on })
}

/// The page is in no call: one that has the microphone a while from now all the same is closed, and
/// so is one of which that can't be told.
function letsGo(p) {
  const then = p.calls
  setTimeout(async () => {
    const on = await listens(p)
    if (!pages.has(p.page) || p.call || p.calls !== then) return
    if (on === false) {
      if (p.holds) say({ page: p.page, microphone: p.holds = false })
      return
    }
    console.error('a page kept the microphone after its call: it is closed')
    p.win.destroy()
  }, LETS_GO)
}

// ---- files ----

/// Gets a file for the page, without its cookies. One that sends elsewhere isn't followed.
async function get({ ask, url }, p) {
  const r = await p.ses.fetch(url, { credentials: 'omit', redirect: 'manual' })
  if (!r.ok) throw new Error(`HTTP ${r.status}`)
  let size = 0
  for await (const piece of r.body ?? []) {
    if ((size += piece.length) > LARGEST) throw new Error('too large')
    if (!say({ piece: ask, data: Buffer.from(piece).toString('base64') })) await once(zeux, 'drain')
  }
}

app.whenReady().then(() => say({ up: true }))
