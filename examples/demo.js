import { QMClient } from '/qm.js'
const el = (id) => document.getElementById(id)
const draw = (seat, data) => {
  if (!Array.isArray(data) || !data.every(Number.isFinite)) return
  const dot = el('p' + seat) ?? document.createElement('i')
  dot.id = 'p' + seat
  dot.textContent = seat + 1
  if (seat === client.seat) dot.style.background = '#9af1bc'
  dot.style.left = data[0] + '%'
  dot.style.top = data[1] + '%'
  el('pad').append(dot)
}
let client
const stats = (path, ms) => {
  const latency = ms === undefined ? '' : ' · ' + Math.round(ms) + ' ms'
  el('stats').textContent =
    'Seat ' +
    (client.seat + 1) +
    ' · ' +
    path +
    ' · membership ' +
    client.membershipGeneration +
    ' · transport ' +
    client.pathGeneration +
    latency
}
el('mode').onchange = () => (el('pass').hidden = el('mode').value !== 'club')
document.querySelector('form').onsubmit = async (e) => {
  e.preventDefault()
  el('join').disabled = true
  try {
    const club = el('mode').value === 'club'
    const r = await fetch(club ? '/club' : '/guest', {
      method: 'POST',
      redirect: 'error',
      headers: club ? { 'x-club-pass': el('pass').value } : undefined,
    })
    el('pass').value = ''
    if (!r.ok) throw Error(r.status === 403 ? 'Check club pass' : 'Admission unavailable')
    const { grant, hash, url } = await r.json()
    client = new QMClient(url, {
      certificateHash: hash ? new Uint8Array(hash).buffer : undefined,
      onStatus: (s) => (el('status').textContent = s),
      onPath: (path) => {
        el('drop').disabled = path === 'https'
        stats(path)
      },
      onLatency: (ms, path) => {
        if (path === client.activePath) stats(path, ms)
      },
      onEvent: (from, data, cursor) => {
        const li = document.createElement('li')
        li.textContent = 'Seat ' + (from + 1) + ' · ' + String(data) + ' · #' + cursor
        el('events').prepend(li)
        if (el('events').children.length > 10) el('events').lastChild.remove()
      },
      onInput: draw,
    })
    await client.connect(grant)
    for (const id of ['ping', 'leave', 'resume', 'quic']) el(id).disabled = false
  } catch (e) {
    el('status').textContent = e.message
    el('join').disabled = false
  }
}
el('pad').onpointermove = (e) => {
  if (client?.seat === undefined) return
  const pos = [
    (e.offsetX / el('pad').clientWidth) * 100,
    (e.offsetY / el('pad').clientHeight) * 100,
  ]
  draw(client.seat, pos)
  client.sendInput(pos)
}
el('quic').onchange = () => client.setQuicEnabled(el('quic').checked)
el('ping').onclick = () => client.sendEvent('Ping')
el('leave').onclick = () => client.disconnect().finally(() => location.reload())
el('resume').onclick = () => client.resume().catch((e) => (el('status').textContent = e.message))

// Test harness only. Close the actual selected transport.
el('drop').onclick = () => {
  if (client.activePath === 'direct') client.pc?.close()
  if (client.activePath === 'quic') client.wt?.close()
}
