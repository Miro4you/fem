// 3D-Bild eines Strömungsfeldes: Schnitt, Wand, Stromlinien, Rückströmgebiet. Zwei Bilder können sich eine Kamera teilen.
import { useEffect, useRef, useState } from 'react'
import * as THREE from 'three'
import { LineSegments2 } from 'three/examples/jsm/lines/LineSegments2.js'
import { LineSegmentsGeometry } from 'three/examples/jsm/lines/LineSegmentsGeometry.js'
import { LineMaterial } from 'three/examples/jsm/lines/LineMaterial.js'
import { CadControls, createViewCamera, fitCamera, setCameraAspect, worldPerPx } from '../components/CadControls.js'
import { Triad, ViewCube, VIEWS } from '../components/Viewport.jsx'
import { IcFit, IcHome } from '../ui/icons.jsx'
import { resultTexture, smoothColor } from '../colormap.js'
import { blend, scaleUv, segments } from './field.js'

const AXIS = [[1, 0, 0], [0, 1, 0], [0, 0, 1]]

function surfaceGeometry(d) {
  const g = new THREE.BufferGeometry()
  g.setAttribute('position', new THREE.BufferAttribute(new Float32Array(d.positions), 3))
  g.setIndex(new THREE.BufferAttribute(new Uint32Array(d.triangles), 1))
  return g
}

/// crop: nur den Ausschnitt `box` zeigen (Windkanal). paint: Wand nach der Größe färben, sonst grau.
/// link: gemeinsames Set aller Bilder (gleicher Blick). hover: { x, y } in Bildpunkten, gilt für alle Bilder.
export default function FieldPane({ title, swatch, box, crop, edges, slice, wall, paint, lines, backflow, quantity, range, line, picking, onPick, hover, onHover, link, nav, children }) {
  const host = useRef(null)
  const ctx = useRef(null)
  const cb = useRef({})
  cb.current = { picking, onPick, onHover }
  const [cam, setCam] = useState(AXIS)
  const [tip, setTip] = useState(null)

  useEffect(() => {
    const el = host.current
    const renderer = new THREE.WebGLRenderer({ antialias: true, alpha: true })
    renderer.localClippingEnabled = true
    renderer.setPixelRatio(window.devicePixelRatio)
    el.appendChild(renderer.domElement)
    const scene = new THREE.Scene()
    const camera = createViewCamera(true)
    camera.up.set(0, 0, 1)
    const key = new THREE.DirectionalLight(0xffffff, 1.6)
    key.position.set(0.6, 1, 1.2)
    camera.add(key)
    scene.add(camera, new THREE.HemisphereLight(0xffffff, 0x8a8f99, 1.6))

    const texture = resultTexture(false)
    const mesh = (material) => {
      const m = new THREE.Mesh(new THREE.BufferGeometry(), material)
      m.visible = false
      scene.add(m)
      return m
    }
    const clip = new THREE.Plane()
    const s = {
      renderer, scene, camera, clip, dirty: true, raf: 0, sliceAt: null,
      slice: mesh(new THREE.MeshBasicMaterial({ map: texture, side: THREE.DoubleSide })),
      wall: mesh(new THREE.MeshBasicMaterial({ map: texture, side: THREE.DoubleSide, polygonOffset: true, polygonOffsetFactor: 1, polygonOffsetUnits: 1 })),
      backflow: mesh(new THREE.MeshLambertMaterial({ side: THREE.DoubleSide, transparent: true, opacity: 0.45, depthWrite: false })),
      edges: new THREE.LineSegments(new THREE.BufferGeometry(), new THREE.LineBasicMaterial()),
      lines: new LineSegments2(new LineSegmentsGeometry(), new LineMaterial({ linewidth: 1.8 })),
      pick: new LineSegments2(new LineSegmentsGeometry(), new LineMaterial({ linewidth: 2.5, depthTest: false })),
      dots: [0, 1].map(() => new THREE.Mesh(new THREE.SphereGeometry(1, 16, 12), new THREE.MeshBasicMaterial({ depthTest: false }))),
    }
    s.lines.visible = s.pick.visible = false
    // Wand: farbig nach Druck oder Turbulenz; bei der Geschwindigkeit grau, dort ist sie immer null
    s.colored = s.wall.material
    s.grey = new THREE.MeshLambertMaterial({ color: 0xaab2bd, side: THREE.DoubleSide, polygonOffset: true, polygonOffsetFactor: 1, polygonOffsetUnits: 1 })
    s.lines.frustumCulled = s.pick.frustumCulled = false
    s.pick.renderOrder = 10
    s.dots.forEach((d) => ((d.visible = false), (d.renderOrder = 11)))
    scene.add(s.edges, s.lines, s.pick, ...s.dots)
    ctx.current = s

    const ray = new THREE.Raycaster()
    /// vorderster sichtbarer Punkt auf Schnitt oder Wand
    s.hit = (x, y) => {
      ray.setFromCamera(new THREE.Vector2((x / el.clientWidth) * 2 - 1, -(y / el.clientHeight) * 2 + 1), camera)
      return ray.intersectObjects([s.slice, s.wall].filter((m) => m.visible), false).find((h) => (h.object.material.clippingPlanes ?? []).every((c) => c.distanceToPoint(h.point) >= 0)) ?? null
    }
    /// neben dem Raum: Punkt auf der Schnittebene, damit eine Linie sicher von Wand zu Wand reicht
    const onPlane = () => {
      if (!s.sliceAt) return null
      const n = new THREE.Vector3(...AXIS[s.sliceAt.axis])
      return Math.abs(ray.ray.direction.dot(n)) < 0.05 ? null : ray.ray.intersectPlane(new THREE.Plane(n, -s.sliceAt.offset), new THREE.Vector3())
    }
    const local = (e) => {
      const r = renderer.domElement.getBoundingClientRect()
      return [e.clientX - r.left, e.clientY - r.top]
    }
    const controls = new CadControls(camera, renderer.domElement, (cx, cy) => s.hit(...local({ clientX: cx, clientY: cy }))?.point ?? null)
    s.controls = controls
    controls.addEventListener('change', () => {
      s.dirty = true
      for (const o of link) if (o !== s) o.follow(s)
    })
    s.follow = (o) => {
      camera.position.copy(o.camera.position)
      camera.quaternion.copy(o.camera.quaternion)
      camera.up.copy(o.camera.up)
      camera.zoom = o.camera.zoom
      camera.userData.halfH = o.camera.userData.halfH
      setCameraAspect(camera, camera.userData.aspect)
      controls.target.copy(o.controls.target)
      controls.updateClipping()
      s.dirty = true
    }

    const resize = () => {
      renderer.setSize(el.clientWidth, el.clientHeight)
      setCameraAspect(camera, el.clientWidth / Math.max(el.clientHeight, 1))
      s.dirty = true
    }
    const ro = new ResizeObserver(resize)
    ro.observe(el)
    resize()
    // hell/dunkel: Linienfarben kommen aus den CSS-Variablen
    const colors = () => {
      const css = getComputedStyle(el)
      const c = (n) => css.getPropertyValue(n).trim()
      s.edges.material.color.set(c('--muted'))
      s.neutral = new THREE.Color(c('--text'))
      if (!s.lines.material.vertexColors) s.lines.material.color.copy(s.neutral)
      s.backflow.material.color.set(c('--flow-5'))
      s.pick.material.color.copy(s.neutral)
      s.dots.forEach((d) => d.material.color.copy(s.neutral))
      s.dirty = true
    }
    colors()
    const mo = new MutationObserver(colors)
    mo.observe(document.documentElement, { attributes: true, attributeFilter: ['data-theme'] })
    const dark = matchMedia('(prefers-color-scheme: dark)')
    dark.addEventListener('change', colors)

    const loop = () => {
      s.raf = requestAnimationFrame(loop)
      if (!s.dirty) return
      s.dirty = false
      // Wand auf der Seite des Betrachters wegschneiden, sonst verdeckt sie den Schnitt
      if (s.sliceAt) {
        const n = new THREE.Vector3(...AXIS[s.sliceAt.axis])
        if (n.dot(camera.getWorldDirection(new THREE.Vector3())) < 0) n.negate()
        clip.setFromNormalAndCoplanarPoint(n, new THREE.Vector3(...AXIS[s.sliceAt.axis]).multiplyScalar(s.sliceAt.offset))
      }
      const px = worldPerPx(camera, 1, el.clientHeight)
      s.dots.forEach((d) => d.scale.setScalar(5 * px))
      renderer.render(scene, camera)
      const axes = AXIS.map((a) => new THREE.Vector3(...a).applyQuaternion(camera.quaternion).toArray())
      setCam((old) => (old.every((v, i) => v.every((x, k) => Math.abs(x - axes[i][k]) < 1e-4)) ? old : axes))
    }
    loop()

    let down = null
    const canvas = renderer.domElement
    canvas.addEventListener('pointerdown', (e) => (down = [e.clientX, e.clientY]))
    canvas.addEventListener('pointerup', (e) => {
      if (!down || e.button !== 0 || Math.hypot(e.clientX - down[0], e.clientY - down[1]) > 4 || !cb.current.picking) return
      const p = s.hit(...local(e))?.point ?? onPlane()
      if (p) cb.current.onPick(p.toArray())
    })
    let pending = false
    canvas.addEventListener('pointermove', (e) => {
      if (pending) return
      pending = true
      requestAnimationFrame(() => {
        pending = false
        const [x, y] = local(e)
        cb.current.onHover(e.buttons ? null : { x, y })
      })
    })
    canvas.addEventListener('pointerleave', () => cb.current.onHover(null))
    // ein zweites Bild übernimmt den Blick des ersten
    const first = link.values().next().value
    if (first) s.follow(first)
    link.add(s)
    return () => {
      link.delete(s)
      cancelAnimationFrame(s.raf)
      ro.disconnect()
      mo.disconnect()
      dark.removeEventListener('change', colors)
      controls.dispose()
      scene.traverse((o) => (o.geometry?.dispose(), o.material?.dispose()))
      s.colored.dispose()
      s.grey.dispose()
      texture.dispose()
      renderer.dispose()
      canvas.remove()
    }
  }, [link])

  useEffect(() => {
    if (nav) ctx.current.controls.setConfig(nav)
  }, [nav])

  const fit = (dir, up) => {
    const [lo, hi] = box.map((p) => new THREE.Vector3(...p))
    const s = ctx.current
    const dist = fitCamera(s.camera, hi.distanceTo(lo) / 2, 1.05)
    s.controls.setView(lo.add(hi).multiplyScalar(0.5), new THREE.Vector3(...dir).normalize(), dist, new THREE.Vector3(...up))
  }
  // zu Beginn alles zeigen; das zweite Bild folgt dem ersten
  const seen = useRef(false)
  useEffect(() => {
    if (!box || seen.current) return
    seen.current = true
    if (link.values().next().value === ctx.current) fit(VIEWS.iso.dir, VIEWS.iso.up)
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [box])

  useEffect(() => {
    const s = ctx.current
    s.edges.geometry.dispose()
    s.edges.geometry = new THREE.BufferGeometry()
    if (edges) s.edges.geometry.setAttribute('position', new THREE.BufferAttribute(new Float32Array(edges), 3))
    s.dirty = true
  }, [edges])

  // Flächen: Form nur neu aufbauen, wenn neue Daten kommen; Farben bei jeder Größe und Skala
  useSurface(ctx, 'slice', slice, quantity, range)
  useSurface(ctx, 'wall', wall, quantity, range)
  useSurface(ctx, 'backflow', backflow)
  useEffect(() => {
    const s = ctx.current
    s.sliceAt = slice ? { axis: slice.query.normal.indexOf(1), offset: slice.query.offset } : null
    s.wall.material = quantity === 'u' || !paint ? s.grey : s.colored
    for (const m of [s.grey, s.colored]) {
      if (!!m.clippingPlanes !== !!s.sliceAt) m.needsUpdate = true
      m.clippingPlanes = s.sliceAt ? [s.clip] : null
    }
    s.dirty = true
  }, [slice, quantity, paint])

  // Windkanal: weit weg vom Teil gibt es nichts zu sehen
  useEffect(() => {
    const s = ctx.current
    const planes = crop && box ? AXIS.flatMap((n, k) => [new THREE.Plane(new THREE.Vector3(...n), 1e-3 - box[0][k]), new THREE.Plane(new THREE.Vector3(...n).negate(), box[1][k] + 1e-3)]) : null
    for (const { material } of [s.slice, s.edges, s.lines, s.backflow]) {
      material.clippingPlanes = planes
      material.clipping = !!planes
      material.needsUpdate = true
    }
    s.dirty = true
  }, [crop, box])

  // Stromlinien: nach Geschwindigkeit gefärbt, vor farbigen Flächen einfarbig (sonst heben sie sich nicht ab)
  const plain = !!(slice || (wall && paint && quantity !== 'u'))
  const [lo, hi] = range
  useEffect(() => {
    const s = ctx.current
    s.lines.visible = !!lines?.speed.length
    if (s.lines.visible) {
      const { pos, val } = segments(lines)
      s.lines.geometry.dispose()
      s.lines.geometry = new LineSegmentsGeometry().setPositions(pos)
      if (!plain) s.lines.geometry.setColors(val.flatMap((v) => smoothColor(Math.min(1, Math.max(0, (v - lo) / (hi - lo)))).toArray()))
      s.lines.material.vertexColors = !plain
      s.lines.material.color.copy(plain ? s.neutral : new THREE.Color(1, 1, 1))
      s.lines.material.needsUpdate = true
    }
    s.dirty = true
  }, [lines, plain, lo, hi])

  useEffect(() => {
    const s = ctx.current
    s.dots.forEach((d, i) => {
      d.visible = !!line[i]
      if (line[i]) d.position.set(...line[i])
    })
    s.pick.visible = line.length === 2
    if (s.pick.visible) {
      s.pick.geometry.dispose()
      s.pick.geometry = new LineSegmentsGeometry().setPositions(line.flat())
    }
    s.dirty = true
  }, [line])

  // Wert unter der Maus, im zweiten Bild an derselben Stelle
  useEffect(() => {
    const h = hover && ctx.current.hit(hover.x, hover.y)
    if (!h) return setTip(null)
    const d = h.object === ctx.current.slice ? slice : wall
    const w = h.barycoord.toArray()
    const ids = [h.face.a, h.face.b, h.face.c]
    setTip({ ...hover, point: h.point.toArray(), values: Object.fromEntries(Object.entries(d.values).map(([k, v]) => [k, blend(v, ids, w)])) })
  }, [hover, slice, wall])

  return (
    <div className="flow-pane">
      <div ref={host} className="flow-pane-canvas" style={{ cursor: picking ? 'crosshair' : 'default' }} />
      {title && (
        <div className="flow-pane-title">
          <i style={{ background: swatch }} />
          {title}
        </div>
      )}
      <div className="view-nav">
        <ViewCube cam={cam} onView={(n) => box && fit(VIEWS[n].dir, VIEWS[n].up)} />
        <div className="view-buttons">
          <button className="icon-btn" title="Isometrisch (Startansicht)" aria-label="Isometrische Ansicht" onClick={() => box && fit(VIEWS.iso.dir, VIEWS.iso.up)}>
            <IcHome />
          </button>
          <button className="icon-btn" title="Alles zeigen" aria-label="Alles zeigen" onClick={() => box && fit(cam[2], cam[1])}>
            <IcFit />
          </button>
        </div>
      </div>
      <Triad cam={cam} onView={(n) => box && fit(VIEWS[n].dir, VIEWS[n].up)} />
      {children?.(tip)}
    </div>
  )
}

function useSurface(ctx, name, d, quantity, range) {
  useEffect(() => {
    const s = ctx.current
    s[name].visible = !!d?.triangles.length
    s[name].geometry.dispose()
    s[name].geometry = d ? surfaceGeometry(d) : new THREE.BufferGeometry()
    if (d && name !== 'slice') s[name].geometry.computeVertexNormals()
    s.dirty = true
  }, [ctx, name, d, quantity])
  const [lo, hi] = range ?? []
  useEffect(() => {
    if (!d || !quantity) return
    const s = ctx.current
    s[name].geometry.setAttribute('uv', new THREE.BufferAttribute(scaleUv(d.values[quantity] ?? [], [lo, hi]), 2))
    s.dirty = true
  }, [ctx, name, d, quantity, lo, hi])
}
