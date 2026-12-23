import test from 'node:test'
import assert from 'node:assert/strict'
import { bytesText, cellsText, duration, fromCase, german, missing, newBound, newForm, toCase, toggleSurface, volumeText } from '../src/flow/case.js'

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
