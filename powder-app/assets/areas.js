// Screen areas overlay: shows where a game's text is read (its OCR crop areas) over the video
// you're watching, and lets you move, resize or redraw them. Built on OverlayOCR.js from
// Powder-custom-game-support (the crop overlay), with editing and saving to the game added.
//   Ctrl+Shift+A or the "Areas" button on a video: open / close
//   drag a box: move it; drag a corner: resize; pick an area in the list then drag on the video: redraw
//   B: hide/show the boxes   S: save a PNG of the frame with the boxes
(() => {
  if (window.__pwrsAreas) return
  window.__pwrsAreas = true
  const TOKEN = '__PW_TOKEN__'
  const H = { 'content-type': 'application/json', 'x-pw-token': TOKEN }
  const get = (u) => fetch(u, { headers: H }).then((r) => r.json())
  const post = (u, b) => fetch(u, { method: 'POST', headers: H, body: JSON.stringify(b || {}) }).then((r) => r.json())
  const esc = (s) => String(s ?? '').replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' })[c])
  const COLORS = ['#ff4d4d', '#4da6ff', '#4dff88', '#ffd24d', '#c04dff', '#4dfff0', '#ff9f4d', '#ff4dc4']
  let st = null // open state

  function bigVideo() {
    let best = null, area = 0
    for (const v of document.querySelectorAll('video')) {
      const r = v.getBoundingClientRect()
      if (r.width * r.height > area && r.width > 200) { best = v; area = r.width * r.height }
    }
    return best
  }
  // where the picture really is inside the <video> box (letterboxing)
  function picRect(v) {
    const r = v.getBoundingClientRect()
    const vw = v.videoWidth || 16, vh = v.videoHeight || 9
    const s = Math.min(r.width / vw, r.height / vh)
    const w = vw * s, h = vh * s
    return { x: r.left + (r.width - w) / 2, y: r.top + (r.height - h) / 2, w, h }
  }

  async function open() {
    const v = bigVideo()
    if (!v) { alert('Open a video first (the areas are drawn over it).'); return }
    const games = await get('/__pw/x/edit-list')
    if (!games.length) { alert('No games added with Rewind yet.'); return }
    const panel = document.createElement('div')
    panel.id = 'pwrs-areas-panel'
    Object.assign(panel.style, { position: 'fixed', top: '12px', right: '12px', zIndex: 2147483647, background: 'rgba(20,20,24,.94)', color: '#fff', font: '13px system-ui,sans-serif', padding: '12px', borderRadius: '12px', width: '260px', boxShadow: '0 8px 30px #0008', maxHeight: '90vh', overflow: 'auto' })
    panel.innerHTML = `<b style="font-size:14px">Screen areas</b>
      <p style="margin:6px 0 8px;opacity:.75;font-size:12px">Where the game's text is read. Drag a box to move it, drag a corner to resize, or pick an area below and drag on the video to redraw it.</p>
      <select id="pa-game" style="width:100%;padding:6px;border-radius:8px;background:#222;color:#fff;border:1px solid #555">${games.map((g) => `<option value="${esc(g.id)}">${esc(g.name)}</option>`).join('')}</select>
      <div id="pa-list" style="margin:10px 0"></div>
      <div style="display:flex;gap:6px"><button id="pa-save" style="flex:1;padding:7px;border-radius:8px;border:0;background:#4c8dff;color:#fff;cursor:pointer">Save</button>
      <button id="pa-close" style="flex:1;padding:7px;border-radius:8px;border:0;background:#444;color:#fff;cursor:pointer">Close</button></div>
      <div id="pa-msg" style="margin-top:8px;font-size:12px;opacity:.85"></div>
      <p style="margin:8px 0 0;opacity:.55;font-size:11px">B hides the boxes, S saves a picture of the frame with them.</p>`
    document.body.appendChild(panel)
    const cv = document.createElement('canvas')
    cv.id = 'pwrs-areas-canvas'
    Object.assign(cv.style, { position: 'fixed', zIndex: 2147483646, cursor: 'crosshair' })
    document.body.appendChild(cv)
    st = { v, panel, cv, game: null, rows: [], areas: [], sel: null, drag: null, hidden: false, dirty: false, raf: 0 }
    panel.querySelector('#pa-close').onclick = close
    panel.querySelector('#pa-game').onchange = (e) => load(e.target.value)
    panel.querySelector('#pa-save').onclick = save
    cv.addEventListener('mousedown', down)
    window.addEventListener('mousemove', move)
    window.addEventListener('mouseup', up)
    // the game of the video, if Rewind knows it, else the first one
    await load(games[0].id)
    loop()
  }

  async function load(id) {
    if (st.dirty && !confirm('Discard the unsaved changes to the areas?')) { st.panel.querySelector('#pa-game').value = st.game.id; return }
    const g = await post('/__pw/x/edit-load', { id })
    if (g.error) { msg(g.error); return }
    st.game = g; st.rows = g.rows || []; st.dirty = false; st.sel = null
    const seen = {}
    st.areas = []
    for (const r of st.rows) {
      if (!r.area || !r.areaCoords || seen[r.area]) continue
      seen[r.area] = 1
      st.areas.push({ name: r.area, c: r.areaCoords.slice(), color: COLORS[st.areas.length % COLORS.length], events: st.rows.filter((x) => x.area === r.area).map((x) => x.displayName || x.event) })
    }
    list()
    msg(st.areas.length ? '' : 'This game has no screen areas to show (its events read the whole screen).')
  }

  function list() {
    st.panel.querySelector('#pa-list').innerHTML = st.areas.map((a, i) => `<div data-i="${i}" style="padding:6px 8px;margin:3px 0;border-radius:8px;cursor:pointer;background:${st.sel === i ? '#ffffff22' : 'transparent'};border-left:4px solid ${a.color}">
      <div style="font-weight:600">${esc(a.name)}</div><div style="opacity:.65;font-size:11px">${esc(a.events.join(', '))}</div></div>`).join('')
    for (const d of st.panel.querySelectorAll('#pa-list [data-i]')) d.onclick = () => { st.sel = Number(d.dataset.i); list() }
  }
  const msg = (t) => { st.panel.querySelector('#pa-msg').textContent = t }

  function loop() {
    if (!st) return
    const p = picRect(st.v)
    Object.assign(st.cv.style, { left: p.x + 'px', top: p.y + 'px', width: p.w + 'px', height: p.h + 'px', display: st.hidden ? 'none' : 'block' })
    const dpr = window.devicePixelRatio || 1
    if (st.cv.width !== Math.round(p.w * dpr)) { st.cv.width = Math.round(p.w * dpr); st.cv.height = Math.round(p.h * dpr) }
    const ctx = st.cv.getContext('2d')
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0)
    ctx.clearRect(0, 0, p.w, p.h)
    st.areas.forEach((a, i) => {
      const [l, t, r, b] = a.c
      const x = l * p.w, y = t * p.h, w = (r - l) * p.w, h = (b - t) * p.h
      ctx.fillStyle = a.color + (st.sel === i ? '33' : '1a')
      ctx.fillRect(x, y, w, h)
      ctx.strokeStyle = a.color; ctx.lineWidth = st.sel === i ? 3 : 2
      ctx.setLineDash(st.sel === i ? [] : [6, 4]); ctx.strokeRect(x, y, w, h); ctx.setLineDash([])
      ctx.font = '600 12px system-ui'; const tw = ctx.measureText(a.name).width
      ctx.fillStyle = a.color; ctx.fillRect(x, Math.max(0, y - 18), tw + 10, 18)
      ctx.fillStyle = '#000'; ctx.fillText(a.name, x + 5, Math.max(13, y - 5))
      for (const [cx, cy] of [[x, y], [x + w, y], [x, y + h], [x + w, y + h]]) { ctx.fillStyle = a.color; ctx.fillRect(cx - 4, cy - 4, 8, 8) }
    })
    st.raf = requestAnimationFrame(loop)
  }

  function at(e) {
    const r = st.cv.getBoundingClientRect()
    return [Math.min(1, Math.max(0, (e.clientX - r.left) / r.width)), Math.min(1, Math.max(0, (e.clientY - r.top) / r.height)), r]
  }
  function down(e) {
    const [x, y, r] = at(e)
    const near = 8 / r.width
    // a corner, then inside a box, then draw the selected area anew
    for (let i = st.areas.length - 1; i >= 0; i--) {
      const [l, t, rr, b] = st.areas[i].c
      const corners = [[l, t, 'lt'], [rr, t, 'rt'], [l, b, 'lb'], [rr, b, 'rb']]
      for (const [cx, cy, k] of corners) if (Math.abs(cx - x) < near && Math.abs(cy - y) < near * r.width / r.height) { st.sel = i; st.drag = { i, k }; list(); return }
    }
    for (let i = st.areas.length - 1; i >= 0; i--) {
      const [l, t, rr, b] = st.areas[i].c
      if (x >= l && x <= rr && y >= t && y <= b) { st.sel = i; st.drag = { i, k: 'move', x, y, c: st.areas[i].c.slice() }; list(); return }
    }
    if (st.sel != null) { st.drag = { i: st.sel, k: 'new', x, y }; st.areas[st.sel].c = [x, y, x, y] }
    else msg('Pick an area in the list first, then drag on the video to draw it.')
  }
  function move(e) {
    if (!st || !st.drag) return
    const [x, y] = at(e)
    const d = st.drag, a = st.areas[d.i]
    if (d.k === 'move') {
      const w = d.c[2] - d.c[0], h = d.c[3] - d.c[1]
      const l = Math.min(1 - w, Math.max(0, d.c[0] + x - d.x)), t = Math.min(1 - h, Math.max(0, d.c[1] + y - d.y))
      a.c = [l, t, l + w, t + h]
    } else if (d.k === 'new') {
      a.c = [Math.min(d.x, x), Math.min(d.y, y), Math.max(d.x, x), Math.max(d.y, y)]
    } else {
      if (d.k[0] === 'l') a.c[0] = Math.min(x, a.c[2] - 0.01); else a.c[2] = Math.max(x, a.c[0] + 0.01)
      if (d.k[1] === 't') a.c[1] = Math.min(y, a.c[3] - 0.01); else a.c[3] = Math.max(y, a.c[1] + 0.01)
    }
    st.dirty = true
    msg('Unsaved changes')
  }
  function up() {
    if (!st || !st.drag) return
    const a = st.areas[st.drag.i]
    if (a.c[2] - a.c[0] < 0.01 || a.c[3] - a.c[1] < 0.01) a.c = [a.c[0], a.c[1], a.c[0] + 0.05, a.c[1] + 0.03]
    a.c = a.c.map((n) => Math.round(n * 1000) / 1000)
    st.drag = null
  }

  async function save() {
    const byName = Object.fromEntries(st.areas.map((a) => [a.name, a.c]))
    const rows = st.rows.map((r) => (byName[r.area] ? { ...r, areaCoords: byName[r.area] } : r))
    const res = await post('/__pw/x/edit-save', { id: st.game.id, rows })
    if (res && res.error) { msg('Not saved: ' + res.error); return }
    st.rows = rows; st.dirty = false
    msg('Saved. Run AI analysis again to use the new areas.')
  }

  function snapshot() {
    const v = st.v, c = document.createElement('canvas')
    c.width = v.videoWidth; c.height = v.videoHeight
    const ctx = c.getContext('2d')
    try { ctx.drawImage(v, 0, 0) } catch (e) {}
    ctx.drawImage(st.cv, 0, 0, c.width, c.height)
    const a = document.createElement('a')
    a.download = `${st.game.id}-areas.png`
    try { a.href = c.toDataURL('image/png'); a.click() } catch (e) { msg('This video can\'t be saved as a picture.') }
  }

  function close() {
    if (!st) return
    if (st.dirty && !confirm('Close without saving the areas?')) return
    cancelAnimationFrame(st.raf)
    window.removeEventListener('mousemove', move)
    window.removeEventListener('mouseup', up)
    st.cv.remove(); st.panel.remove(); st = null
  }

  window.addEventListener('keydown', (e) => {
    if (e.ctrlKey && e.shiftKey && (e.key === 'A' || e.key === 'a')) { e.preventDefault(); st ? close() : open(); return }
    if (!st || /INPUT|SELECT|TEXTAREA/.test((e.target.tagName || ''))) return
    if (e.key === 'b' || e.key === 'B') st.hidden = !st.hidden
    if (e.key === 's' || e.key === 'S') snapshot()
    if (e.key === 'Escape') close()
  })

  // an "Areas" button on the page's video
  setInterval(() => {
    const v = bigVideo()
    let btn = document.getElementById('pwrs-areas-btn')
    if (!v) { if (btn) btn.remove(); return }
    if (!btn) {
      btn = document.createElement('button')
      btn.id = 'pwrs-areas-btn'
      btn.textContent = 'Areas'
      btn.title = 'Show and edit where the game\'s text is read (Ctrl+Shift+A)'
      Object.assign(btn.style, { position: 'fixed', zIndex: 2147483645, padding: '4px 10px', borderRadius: '8px', border: '0', background: 'rgba(0,0,0,.6)', color: '#fff', font: '600 12px system-ui', cursor: 'pointer' })
      btn.onclick = () => (st ? close() : open())
      document.body.appendChild(btn)
    }
    const r = v.getBoundingClientRect()
    btn.style.left = r.left + 8 + 'px'
    btn.style.top = r.top + 8 + 'px'
  }, 700)
})()
