import test from 'node:test'
import assert from 'node:assert/strict'
import { bytesText, cellsText, duration, fromCase, german, missing, newBound, newForm, toCase, toggleSurface, vectorOf, volumeText } from '../src/flow/case.js'

function duct() {
  const f = newForm()
  f.bounds.push(newBound('inlet', f.bounds))
  f.bounds.push(newBound('outlet', f.bounds))
  f.bounds = toggleSurface(f.bounds, 1, 5)
  f.bounds = toggleSurface(f.bounds, 2, 6)
  f.bounds[0].value = '2,5'
  return f
}

test('was noch fehlt', () => {
  assert.deepEqual(missing(newForm()), ['Einlass festlegen', 'Auslass festlegen'])
  const f = duct()
  assert.deepEqual(missing(f), [])
  f.bounds[0].value = '0'
  assert.deepEqual(missing(f), ['Einlass: Geschwindigkeit angeben'])
  f.fluid = 'eigenes'
  f.density = '870'
  assert.equal(missing(f).length, 2)
})

test('eine Fläche gehört nur zu einem Rand', () => {
  let b = duct().bounds
  b = toggleSurface(b, 2, 5)
  assert.deepEqual(b.map((x) => x.surfaces), [[], [6, 5]])
  b = toggleSurface(b, 2, 5)
  assert.deepEqual(b[1].surfaces, [6])
})

test('Fall und zurück', () => {
  const f = duct()
  f.size = '7,5'
  f.fluid = 'eigenes'
  f.density = '870'
  f.viscosity = '0,03'
  f.bounds.push({ ...newBound('symmetry', f.bounds), surfaces: [2] })
  f.bounds[0].mode = 'volume_flow'
  f.bounds[0].intensity = '7'
  f.bounds[1].pressure = '-12,5'
  const c = toCase(f)
  assert.equal(c.inlet[0].volume_flow, 2.5)
  assert.equal(c.inlet[0].velocity, undefined)
  assert.equal(c.mesh.size, 7.5)
  assert.equal(c.outlet[0].pressure, -12.5)
  assert.deepEqual(c.fluid, { name: 'eigenes', density: 870, viscosity: 0.03 })
  assert.deepEqual(fromCase(JSON.parse(JSON.stringify(c))), f)
  f.layers = false
  assert.equal(toCase(f).mesh.y_plus, null)
  assert.equal(fromCase(toCase(f)).layers, false)
})

test('Bauteil: innen durchströmt, umströmt', () => {
  const f = duct()
  f.space = 'inside'
  f.bounds[1].extend = '5'
  f.bounds.push({ ...newBound('closed', f.bounds), surfaces: [1000005] })
  const c = toCase(f)
  assert.deepEqual([c.space, c.closed, c.wind, c.outlet[0].extend], ['inside', [1000005], null, 5])
  assert.deepEqual(fromCase(JSON.parse(JSON.stringify(c))), f)
  // Symmetrie gibt es dort nicht: sie zählt nicht und fehlt auch nicht
  f.bounds.push(newBound('symmetry', f.bounds))
  assert.deepEqual([missing(f), toCase(f).symmetry], [[], []])

  const w = { ...newForm(), space: 'outside' }
  assert.deepEqual(missing(w), ['Windgeschwindigkeit angeben'])
  w.wind = { velocity: '12,5', direction: '-y', up: 'z', ground: 'moving', gap: '20', intensity: '0,5' }
  assert.deepEqual(missing(w), [])
  const o = toCase(w)
  assert.deepEqual(o.wind, { velocity: 12.5, direction: '-y', up: 'z', ground: 'moving', gap: 20, intensity: 0.005 })
  assert.deepEqual(fromCase(JSON.parse(JSON.stringify(o))), w)
  w.wind.up = 'y'
  assert.equal(missing(w).length, 1)
  assert.deepEqual([vectorOf('-y'), vectorOf('z')], [[0, -1, 0], [0, 0, 1]])
  // Ränder aus einer anderen Ansicht stören nicht
  assert.deepEqual(toCase({ ...w, bounds: duct().bounds }).inlet, [])
})

test('Texte', () => {
  assert.equal(cellsText(14399.9), '14.000')
  assert.equal(cellsText(1234567), '1,2 Mio.')
  assert.equal(duration(59.6), '1 min 0 s')
  assert.equal(duration(3700), '1 h 1 min')
  assert.equal(bytesText(6.4e6), '6 MB')
  assert.equal(volumeText(8e6), '8 dm³')
  assert.equal(volumeText(84.2), '84,2 mm³')
  assert.equal(german('Abweichung 0.05 %, Residuum 6.6e-3.'), 'Abweichung 0,05 %, Residuum 6,6e-3.')
})

test('Strömungsfeld: Skala, Quader, Strecken', async () => {
  const { autoRange, blend, fixedRange, jointBox, scaleUv, segments, thinAxis } = await import('../src/flow/field.js')
  const a = { ranges: { u: [0, 8] }, bbox: [[0, 0, 0], [600, 100, 300]] }
  const b = { ranges: { u: [0, 11.5], k: [1, 1] }, bbox: [[-10, 0, 0], [500, 120, 300]] }
  assert.deepEqual(autoRange([a, undefined, b], 'u'), [0, 11.5])
  const [lo, hi] = autoRange([b], 'k')
  assert.ok(hi > lo)
  assert.deepEqual(fixedRange('0', '7,5'), [0, 7.5])
  assert.equal(fixedRange('5', '5'), null)
  assert.equal(fixedRange('', '5'), null)
  assert.deepEqual(jointBox([a, b]), [[-10, 0, 0], [600, 120, 300]])
  assert.equal(jointBox([null]), null)
  assert.equal(thinAxis(a.bbox), 1)
  assert.equal(blend([1, 2, 4], [0, 1, 2], [0.5, 0.25, 0.25]), 2)
  assert.deepEqual([...scaleUv([2, 6], [2, 10])], [0, 0.75, 0.5, 0.75])
  // zwei Linien mit 3 und 2 Punkten → drei Strecken, keine zwischen den Linien
  const l = { start: [0, 3, 5], positions: [0, 1, 2, 3, 4].flatMap((x) => [x, 0, 0]), speed: [1, 2, 3, 4, 5] }
  assert.deepEqual(segments(l).val, [1, 2, 2, 3, 4, 5])
  assert.deepEqual(segments(l, 3).val, [1, 3, 4, 5])
})

test('Verlauf auf den Raum gekürzt', async () => {
  const { inside } = await import('../src/flow/field.js')
  const x = [0, 5, 10, 15, 20]
  const s = (u) => ({ x, values: { u } })
  assert.deepEqual(inside([s([null, null, 3, null, null]), s([null, 1, 2, 3, null])]), { from: 1, to: 3, x: [0, 5, 10] })
  assert.equal(inside([s([null, null, null, null, null]), null]), null)
  assert.equal(inside([null]), null)
})

test('Last aus der Strömung: Texte', async () => {
  const { axisText, loadText, newton } = await import('../src/flow/load.js')
  assert.equal(newton(0.0177), '17,7 mN')
  assert.equal(newton(-12.345), '-12,3 N')
  assert.equal(axisText([0, 0, -5]), '−Z')
  assert.equal(axisText([3, 3, 0]), 'schräg')
  const v = { force: [0.66, 0.00001, 0], gross: 1.77, pressure: [-3e-5, 6.05e-5], area: 60000 }
  assert.equal(loadText(v).short, '0,66 N · +X')
  assert.equal(loadText(v).rows[1][1], '0,66 / 0 / 0')
  assert.equal(loadText(v).rows[2][1], '-30 bis 60,5 Pa')
  assert.equal(loadText({ ...v, force: [0.001, 0, 0] }).short, 'Kräfte heben sich auf')
})
