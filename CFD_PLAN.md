# Strömung (CFD) in Projekt-FEM – Aufbauplan

Stand 23.12.2026 · Branch `cfd` (abgezweigt von `claude/stoic-maxwell-rtmn09`) · Phase 0 bis 2 fertig, Bedienung per Befehl, noch ohne Oberfläche · Rotorblatt pausiert

**Kurzfassung**

- Strömung wird ein eigener Reiter in Projekt-FEM. Gerechnet wird mit **OpenFOAM** als externem Programm, so wie Gmsh heute.
- Reihenfolge: erst Rechnung per Befehl ohne Oberfläche, dann Prüffälle, dann Oberfläche, dann Kopplung Druck → FEM.
- **Rotorblatt** bekommt einen eigenen Zweig, der mit schnellen Verfahren beginnt (Profil + Blattelement) und CFD erst zum
  Nachprüfen braucht. Er hängt nur teilweise von den CFD-Phasen ab und kann früh starten.
- **SU2** ist interessant, aber erst für Profile und Formoptimierung. Nicht als erster Löser.

---

## 1. Ziel

Teil oder Luftraum aus Onshape holen → Einlass, Auslass, Medium wählen → ein Knopf → Druckverlust, Geschwindigkeitsfeld,
Kräfte und eine ehrliche Aussage, ob man dem Ergebnis trauen kann.

**Zuerst:** stationär, inkompressibel (Luft unter ca. 100 m/s, Wasser), Innenströmung, laminar oder kOmegaSST.

**Vorerst nicht:** zeitabhängige Strömung, freie Oberflächen (Wasser mit Luft), Überschall, Verbrennung, Partikel,
bewegte Netze. Wärme steht unter „Später“.

## 2. Was der Probelauf gezeigt hat (23.12.)

Duct (L-Kanal 100 × 100 mm, Luft, 5 m/s, kOmegaSST) als STEP erzeugt, mit Gmsh in Einlass/Auslass/Wand zerlegt, vernetzt und
mit `simpleFoam` gerechnet. Der gesamte Weg ohne FreeCAD funktioniert.

| Netz | Zellen | Druck am Einlass | Rückströmung bis x ≈ | Rechenzeit (1 Kern) | Konvergiert |
|---|---|---|---|---|---|
| snappyHexMesh 10 mm | 8 000 | 23,5 Pa | 350 mm | 4 s | ja, 162 Iterationen |
| snappyHexMesh 7 mm | 24 150 | 23,2 Pa | 310 mm | 23 s | ja, 291 |
| snappyHexMesh 5 mm | 64 000 | 24,0 Pa | 230 mm | 120 s | nein (500) |
| snappyHexMesh 4 mm | 125 625 | 27,3 Pa | 210 mm | abgebrochen nach 170 s | nein (351) |
| 10 mm + 3 Wandschichten | 15 639 | 28,4 Pa | 410 mm | 49 s | nein (1000) |
| Gmsh-Tetraeder 10 mm | 38 149 | 18,8 Pa | 530 mm | 138 s | nein (1000) |

Es liefen jeweils drei Rechnungen gleichzeitig, die Zeiten sind also nur grob. Bei den nicht konvergierten Fällen ist es ein
Momentanwert.

**Lehren daraus, sie bestimmen den Plan:**

1. **snappyHexMesh statt Tetraeder.** Tetraeder brauchten bei gleicher Größe fast 5-mal so viele Zellen, konvergierten nicht
   und wichen am stärksten von den übrigen Netzen ab. Das FEM-Netz lässt sich also nicht einfach weiterverwenden.
2. **Der Duct taugt nicht als exakter Sollwert.** Das Ergebnis hängt deutlich vom Netz ab, weil die Strömung an der Ecke ablöst.
   Aus CfdOF hatten wir „etwa 30 Pa“ und „etwa 500 mm“ von der Farbskala bzw. aus dem Bild abgeschätzt. Woher der Unterschied zu
   23,5 Pa / 350 mm kommt, ist noch offen (Ablesung, Wandbehandlung oder Rechenschema). → Phase 1 vergleicht mit dem echten
   CfdOF-Fallordner, Phase 2 nutzt Fälle mit bekannter Lösung.
3. **Feiner ist nicht automatisch besser.** Bei 10 mm liegt der Wandabstand überschlägig bei y⁺ ≈ 90 (richtig für Wandfunktionen, 30–300),
   bei 4 mm schon bei etwa 36. Eine Netzstudie muss die Wandzelle getrennt vom Innennetz steuern.
4. **„Nicht konvergiert“ ist ein normaler Fall**, kein Absturz. Die App muss dann den Druckverlust über die letzten Iterationen
   mitteln und die Schwankung angeben.
5. **Das Ubuntu-Paket von OpenFOAM (1912) ist unbrauchbar:** Messfunktionen brechen mit einem internen Fehler ab. Wir brauchen
   eine Versionsprüfung.

## 3. Welcher Löser?

| Löser | Stärke | Für uns |
|---|---|---|
| **OpenFOAM** | Allzweck: Innen- und Außenströmung, poröse Zonen, drehende Bereiche, Wärme | **Ja, Hauptlöser.** Deckt Duct, Filter, Lochgitter und Rotor ab |
| **SU2** | Aerodynamik, Adjungierten-Verfahren: sagt direkt, wo die Form geändert werden muss | **Ja, später** für Profile und Formoptimierung (Phase R5) |
| **NeuralFoil / XFOIL** (nicht im Bild) | Auftrieb und Widerstand eines Profils in Millisekunden bis Sekunden | **Ja, zuerst** für das Rotorblatt |
| **Elmer** | Mehrere Physiken, Wärme im Festkörper | Eher nein. Reine Wärmeleitung können wir im eigenen FEM-Kern ergänzen |
| **Code_Saturne** | Industrielle Wärmeströmung | Nein, überschneidet sich fast ganz mit OpenFOAM |
| **OpenLB** | Lattice-Boltzmann, Strömung durch echte Porenstruktur | Nein. Filter bilden wir als poröse Zone ab |
| **Nek5000** | Turbulenzforschung mit sehr hoher Auflösung | Nein, Forschungswerkzeug mit enormem Rechenaufwand |

**Warum SU2 nicht zuerst:** Es bringt keinen Vernetzer für beliebige CAD-Teile mit, und für Kanäle, Filter und Gitter ist OpenFOAM
besser aufgestellt. Zwei Löser gleichzeitig verdoppeln Prüfaufwand und Fehlerquellen. OpenFOAM kann außerdem Profile mit
Umschlagmodell (`kOmegaSSTLM`) selbst rechnen. Den Unterschied macht SU2 erst bei der **automatischen Formoptimierung**.

**Vorkehrung:** Die Fallbeschreibung (`FlowCase`: Medium, Ränder, Modell) kennt keine OpenFOAM-Begriffe. Dann kann SU2 später
dieselbe Beschreibung lesen. Eine allgemeine Löser-Schnittstelle bauen wir erst, wenn der zweite Löser wirklich kommt.

## 4. Aufbau im Projekt

```
crates/cfd-core/          neu, unabhängig vom FEM-Löser
  case.rs                 FlowCase: Medium, Ränder, Turbulenz, Netzwünsche, Prüfung der Eingaben
  fluid.rs                Luft, Wasser, Öl, eigene; Reynolds-Zahl, Modellvorschlag, y⁺-Schätzung
  surface.rs              STEP → Oberfläche je Rand (STL in Metern)
  foam/find.rs            OpenFOAM suchen, Version und Variante prüfen
  foam/write.rs           Fallordner schreiben
  foam/run.rs             Programme starten, parallel rechnen, Fortschritt, Abbrechen
  foam/log.rs             Residuen und Messwerte mitlesen
  foam/read.rs            Messwerte, Residuen, Netzprüfung einlesen
  field.rs                Feld ansehen: Schnitte, Wand, Stromlinien, Rückströmgebiet, Linie
  judge.rs                Beurteilung: konvergiert? Massenbilanz? Rückströmung? y⁺?
  validate.rs             Prüffälle (wie im FEM-Kern)
crates/fem-cli            neuer Unterbefehl `stroemung fall.toml`
app/src-tauri/src/flow.rs Befehle für die Desktop-App + HTTP-Routen `/api/flow/…`
app/src/flow/             Reiter „Strömung“ (eigene Dateien, App.jsx hat schon 5 400 Zeilen)
```

**Was wir übernehmen:** Onshape-Import, `Viewport.jsx` mit anklickbaren CAD-Flächen, Farbskala, `Progress` samt Abbrechen,
Heimnetz- und Server-Betrieb, PDF-Bericht, Parameterstudie über Onshape-Variablen, CAD-Kern mit Loft.

**Was nicht passt:** `Mesh` kennt nur Tetraeder, ein Strömungsnetz hat beliebige Zellformen. Deshalb hat
`field.rs` ein eigenes, schlankes Netz nur zum Ansehen und schickt der Oberfläche fertige Schnitte, Wände und Linien.

**Einheiten:** Projekt-FEM rechnet in mm/N/MPa, OpenFOAM in m/kg/s, dazu Druck geteilt durch Dichte. Umgerechnet wird nur an einer
Stelle, in `surface.rs`/`write.rs` beim Schreiben und in `read.rs`/`field.rs` beim Lesen. Nach außen gibt es ausschließlich Pa, m/s und mm.

## 5. Phasen

Umfang: S = klein, M = mittel, L = groß.

### Phase 0 – Fundament (S)
- [x] OpenFOAM finden: `FEM_OPENFOAM`, übliche Orte, vorhandene CfdOF-Einrichtung
- [x] Docker: Ist nichts installiert, wird ein vorhandenes Image `opencfd/openfoam-…` benutzt (`FEM_OPENFOAM=docker:<image>` wählt
      eins aus). Der Container sieht nur den Fallordner, hat kein Netz und schreibt mit den Rechten des Benutzers
- [x] Version prüfen: **openfoam.com** (v2206 oder neuer, geprüft mit v2412 und v2512) unterstützen. Die Variante von openfoam.org hat andere Dateinamen und
      Befehle → verständliche Meldung statt Absturz
- [x] Selbsttest „OpenFOAM in Ordnung?“ mit Mini-Fall (hätte das defekte Ubuntu-Paket sofort erkannt)
- [x] Crate `cfd-core` anlegen, Tests überspringen sich ohne OpenFOAM (wie heute bei Gmsh)

**Fertig, wenn** der Selbsttest auf Felix’ PC grün ist: `projekt-fem stroemung pruefen`. ✔ v2506 im Docker-Image, Reibung 99,8 %,
Duct 24,25 Pa wie hier.

### Phase 1 – Duct per Befehl (M)
- [x] `FlowCase` + Eingabedatei (TOML); Luftraum als STEP, Ränder über Flächennummern
- [x] Oberflächen je Rand, Hintergrundnetz, snappyHexMesh, `checkMesh` auswerten
- [x] Ränder: Geschwindigkeit, Volumenstrom oder Massenstrom am Einlass; Druck am Auslass; Wand; Symmetrie. Mehrere Ein- und
      Auslässe sind erlaubt
- [x] Laminar oder kOmegaSST, Vorschlag aus der Reynolds-Zahl
- [x] Ausgabe: Druckverlust, Massenbilanz, max. Geschwindigkeit, Residuen, `.foam`-Datei für ParaView
- [x] Vergleich mit CfdOF: Nachbau von Stufe 1 aus Felix’ Fallordner 23,9 Pa, hier 24,25 Pa (+1,5 %). Die früheren „30“ waren sehr
      wahrscheinlich der Höchstwert der Farbskala in m²/s² (CfdOF 31,1, hier 31,6), nicht der Druckverlust

**Fertig, wenn** der Unterschied zu CfdOF erklärt ist und beide mit gleichen Einstellungen höchstens 5 % auseinanderliegen.

**Stand 23.12.:**

| Prüfung (OpenFOAM v2512) | Ergebnis |
|---|---|
| Quadratischer Kanal, Öl, laminar | 99,8 % der exakten Lösung (Teil des Selbsttests) |
| Rohr Ø 20 × 400 mm, Öl, laminar | 134,4 Pa, Theorie etwa 133,6 Pa (Hagen-Poiseuille 128 + Einlauf 5,6) |
| Duct 10 mm, Luft 5 m/s | 24,3 Pa statisch, 20,7 Pa gesamt, ζ = 1,38, konvergiert nach 176 Iterationen |
| Duct 7 mm | 24,5 Pa ± 0,1, Residuen nicht ganz erreicht |
| Halber Duct mit Symmetrie | 24,3 Pa, wie der ganze |

Dabei gelernt:

- **Das conda-forge-Paket von v2412 rechnet die Reibung 24 % zu hoch**, ohne Fehlermeldung, bei perfekter Konvergenz und
  Massenbilanz. Die offiziellen Pakete v2412 und v2512 sind in Ordnung. Das Programm lehnt das Paket ab, und der Selbsttest
  vergleicht mit einer exakten Lösung.
- Alle Ränder gehören in **eine** Oberfläche mit benannten Bereichen. Bei getrennten Dateien verzieht snappyHexMesh Ecken, an
  denen drei Ränder zusammentreffen (halber Duct: 30 statt 24 Pa).
- Der Einlass gibt den Volumenstrom vor, nicht die Geschwindigkeit. So stimmt er auch bei runden Öffnungen.

### Phase 2 – Vertrauen (M)
- [x] Prüffälle automatisch: `projekt-fem stroemung validieren` (Abschnitt 7, Nr. 1, 2, 3 und 5, dazu der zu kurze Kanal; später auch 7, 8 und 9).
      Nr. 4 (poröser Block) kommt mit den porösen Zonen in Phase 7
- [x] `judge.rs`: Ampel mit Begründung – Residuen, Schwankung des Druckverlusts, Massenbilanz, Rückströmung am Auslass, y⁺, Netzqualität
- [x] Nicht konvergiert → Mittelwert ± Schwankung statt einer Scheinzahl
- [x] Wandschichten zuverlässig erzeugen, Wandzelle über Ziel-y⁺ (`y_plus` im Abschnitt `[mesh]`)
- [x] Netzstudie: drei Netze, geschätzte Unsicherheit (`projekt-fem stroemung netzstudie <fall.toml>`)

**Fertig, wenn** alle Prüffälle in ihrer Toleranz liegen und ein absichtlich zu kurzer Kanal eine Warnung auslöst. ✔

| Prüffall (v2512) | Gerechnet | Vergleich | Abweichung |
|---|---|---|---|
| Rohr laminar, Druckgefälle | 319,5 Pa/m | 320,0 (exakt) | −0,2 % |
| Rohr turbulent, Reibungszahl | 0,0206 | 0,0209 (Colebrook) | −1,3 % |
| Rückspringende Stufe, Ablösung / H | 6,47 | 6,26 ± 0,1 (Messung Driver/Seegmiller) | +3,3 % |
| 90°-Knick, ζ ohne Kanalreibung | 1,18 | 1,3 (Tabellenwert) | −9,3 % |
| Zu kurzer Kanal | warnt | muss warnen | – |

Netzstudie am Duct (14 / 10 / 7,1 mm): mit Wandschichten 24,5 Pa statisch und nur ±0,8 % vom Netz abhängig, ohne ±15 %.

Dabei gelernt:

- snappyHexMesh erzeugt **eine** Schicht (0,6 Zellen dick) praktisch überall, mehrere auf einmal scheitern an Ecken. Die eine
  Schicht wird danach mit `refineWallLayer` geteilt.
- `mergePatchFaces` muss bei Wandschichten aus sein. Das Raster liegt um 0,2 der feinsten Wandzelle neben der Wand. Öffnungen
  werden so fein vernetzt wie die Wand. Damit ist auch der Kantenfehler ab `wall_level` 1 aus Phase 1 behoben.
- Druck mit PCG und GAMG als Vorbereitung statt GAMG allein: in flachen Zellen 1–4 statt bis zu 50 Schritte.
- mpirun heftet Prozesse sonst fest an Kern 0, 1, …; zwei Rechnungen gleichzeitig bremsten sich gegenseitig aus.
- An Symmetrieflächen zählt der Rand nicht zum Umfang, sonst stimmt die Reynolds-Zahl halber Kanäle nicht.
- Für Druckverluste reicht y⁺ 30 bis 100. Im ebenen Kanal (Re 26 000) liegt die Reibung damit 4 bis 5 % unter der Formel von
  Dean, wandaufgelöst (y⁺ 1 bis 3) 10 % darunter. Viermal feinere Wandflächen ändern daran nichts (165 Pa), am Netz liegt es also
  nicht, eher am Turbulenzmodell. Teurer heißt hier nicht genauer.

### Phase 3 – Reiter „Strömung“ (L)
- [x] Ablauf links: Geometrie → Medium → Ränder anklicken (Rest wird Wand) → Netz → Rechnen
- [x] Reynolds-Zahl und Modellvorschlag live, Residuen und Druckverlust als laufende Kurve
- [x] Zellzahl und Speicherbedarf **vor** dem Start schätzen (0,1 GB + 2,6 GB je Million Zellen, gemessen an 125 000 Zellen)
- [x] Rechnungen als **Aufträge auf der Festplatte** (`jobs.rs`): laufen weiter, wenn der Browser zu ist oder der Server endet,
      lassen sich fortsetzen, eine nach der anderen
- [x] Projektdatei `.cfd.json` mit eingebetteter Geometrie, Knopf „ParaView“ (im Browser: `.vtu` herunterladen)
- [x] Parallel rechnen: Zahl der Kerne wählbar, Abbrechen beendet alle Teilprozesse

**Fertig, wenn** Felix den Duct ohne FreeCAD von Onshape bis zum Druckverlust durchklicken kann. Im Browser und im Desktop-Fenster
geprüft: Duct als STEP bis 24,59 Pa, Projekt speichern und laden, ParaView öffnet den Fall mit dem Endstand.

So ist es gebaut:

- Ein eigener Rechenprozess (`projekt-fem-app --stroemung-rechnen`) arbeitet die Aufträge ab. Oberfläche und Rechenprozess reden nur
  über Dateien, ein Ordner je Auftrag. Eine Dateisperre sorgt dafür, dass nur einer rechnet.
- Ablage: `~/.local/share/projekt-fem/stroemung`, änderbar mit `PROJEKT_FEM_STROEMUNG`. Gelöscht wird nur auf Knopfdruck.
- Alle 50 Iterationen ein Sicherungsstand, höchstens zwei bleiben liegen. Fortsetzen nimmt den letzten vollständigen.
- Neue Geometrie im selben Fall: Ränder werden über Lage und Richtung der Flächen wiedergefunden, sonst kommt ein Hinweis.

Vernetzung mit fünf echten Teilen aus Onshape geprüft (Bauteil als Strömungsraum, höchstens 150 Iterationen, die Druckwerte
bedeuten nichts): Düse, Hebel, Welle, Türteil und Rechteckkanal liefen alle bis zum Ergebnis durch. Bei der Düse meldet die
Ampel zu Recht Rückströmung. Türteil und Kanal haben dünne Querschnitte und ergaben zuerst geschätzt 311 000 und 775 000 Zellen. Die Automatik
wählt jetzt ab 200 000 Zellen im Innern gröber, aber nie unter 6 Zellen je hydraulischem Durchmesser, und die Oberfläche sagt das dazu.
Eine Datei mit fünf Körpern wird mit Hinweis abgelehnt.

### Phase 4 – Eigene Anzeige (M)
- [x] Schnitt durch das Feld (Geschwindigkeit, Druck, Turbulenz) mit fester oder automatischer Skala
- [x] Stromlinien, Wanddruck, Rückströmgebiet auf Knopfdruck (das, was wir in ParaView von Hand mit Threshold gemacht haben)
- [x] Wert unter der Maus, Verlauf entlang einer Linie, zwei Rechnungen nebeneinander mit gleicher Skala

So ist es gebaut:

- Anders als zuerst geplant gibt nicht OpenFOAM die Schnitte aus. `field.rs` liest Netz und Endstand einmal ein und schneidet selbst.
  Ein neuer Schnitt dauert so Millisekunden statt eines Programmstarts (189 000 Zellen: Einlesen 1,8 s, Schnitt 25 ms).
- Zellwerte werden wie in OpenFOAM (`cellPoint`) auf die Netzpunkte übertragen. Gegenprobe mit `probes` an 15 Punkten auf zwei Netzen:
  größte Abweichung 0,008 m/s und 0,01 Pa.
- Rückströmung heißt: gegen die Richtung vom Einlass zum Auslass, schneller als 2 % der Einlassgeschwindigkeit. Diese Richtung kommt aus
  einem Hilfspotential und stimmt deshalb auch hinter Knicken. Eine Ablösung, die nur eine Zelle dick ist, zeigt die Hülle nicht.
- Beim Duct reicht der Druckverlust schon auf dem groben Netz (24,59 gegen 24,55 Pa), die Ablösung nicht: 6,9 % des Raums auf dem
  Standardnetz, 5,6 % auf dem feinen der Netzstudie. Für Aussagen über Wirbel also fein rechnen.

### Phase 5 – Luftraum automatisch (L) ✔
- [x] **Innenströmung aus dem Bauteil:** `cfd-core/src/room.rs` findet Öffnungen (innere Ränder ebener Flächen), setzt Deckel ein und löst
      die Innenwand als geschlossenen Raum heraus. Das geschieht vor dem Vernetzen, der Rest der Kette arbeitet wie mit einem gezeichneten
      Luftvolumen. Mehrere Körper werden zu einer Außenhaut vereint, frei stehende Einbauten zählen als Wand
- [x] **Leck-Prüfung:** ebenfalls schon an der Geometrie. Gemeldet werden die wenigsten Öffnungen, die innen noch von außen trennen,
      sonst die Stelle, an der die Luft entweicht
- [x] **Außenströmung:** `cfd-core/src/wind.rs`, Kasten 5/5/15 Bauteilgrößen, drei Stufen feinerer Zellen bis zum Teil, Boden stehend
      oder mitbewegt. Kräfte und Beiwerte statt Druckverlust, auch in Netzstudie und Verlauf
- [x] **Auslass bei Rückströmung verlängern:** ab 1 % automatisch um 5, dann 10 Durchmesser, reibungsfrei. So zählt keine Kanalreibung
      mit, die es am Teil nicht gibt
- **Offen gelassen:** Bohrungen in gekrümmten Wänden bekommen keinen Deckel (nur Meldung mit Ort). Halbe Modelle mit Symmetrie gibt es
      bei Umströmung nicht

### Phase 6 – Druck ins FEM (M) ✔
- [x] **Lastart „Strömung“:** `Field::wall_load` liefert Druck und Wandreibung je Wandfläche, `fem-core/src/flow.rs` überträgt sie. Jeder
      Integrationspunkt nimmt die nächste Wandfläche, die auf derselben Seite des Materials liegt (dünne Wände). Die Flächen findet
      die Rechnung selbst: innen, außen oder nur die Wand zum gezeichneten Luftraum
- [x] **Kontrolle:** Gesamtkraft und Summe der Beträge, Abweichung höchstens 2 %, sonst Warnung. Außerdem Warnung, wenn weniger als 95 %
      der Wand am Bauteil anliegen (Teil geändert, verschoben oder ein anderes)
- [x] Ersetzt die überschlägige Windlast, der alte Rechenweg im Kern ist entfernt
- [x] Nur in eine Richtung: Strömung → Verformung. Verformung → Strömung wäre ein eigenes Thema (preCICE)
- **Offen gelassen:** Beim Leichtbau bleibt die umströmte Haut eine Elementlage dick stehen

### Phase 7 – Filter, Gitter, Studien (M)
- [ ] Poröse Zone (Duct Stufe 2) und Lochgitter (Stufe 3) mit Eingabe aus Datenblatt: zwei Punkte Druckverlust/Geschwindigkeit
- [ ] Ventilator-Kennlinie als Rand → Betriebspunkt
- [ ] Parameterstudie über Onshape-Variablen, PDF-Bericht, MathPad-Export

### Später
Wärmeübergang (Kühlkörper, Festkörper + Luft) · zeitabhängige Strömung · Formoptimierung mit SU2 · Grafikkarte
(OpenFOAM v2606 bringt eine erste Unterstützung mit, sinnvoll erst nach Reifung)

## 6. Zweig Rotorblatt

Für ein eigenes Blatt braucht man CFD erst am Ende. Der übliche Weg geht vom schnellen zum genauen Verfahren:

| Schritt | Womit | Ergebnis | Umfang |
|---|---|---|---|
| **R1 Profil** | NeuralFoil (MIT-Lizenz), Gegenprobe XFOIL | Auftrieb/Widerstand über Anstellwinkel für NACA- und eigene Profile | S |
| **R2 Blatt auslegen** | Eigene Blattelement-Rechnung (BEM) in Rust mit Spitzenverlust | Tiefe und Verwindung über dem Radius, Leistung bzw. Schub über Drehzahl | M |
| **R3 Geometrie** | Vorhandener CAD-Kern: Profile je Radius → Loft → STEP | Blatt für Onshape, 3D-Druck und CFD | M |
| **R4 Festigkeit** | Vorhandenes FEM + **neue Lastart Fliehkraft** | Spannung, Verformung, Eigenfrequenz gegen Drehzahl | M |
| **R5 Profil verbessern** | Erst Suche mit NeuralFoil, dann SU2 (Adjungierte) | Eigenes Profil statt fertigem NACA | M–L |
| **R6 3D nachrechnen** | OpenFOAM, ein Blatt mit periodischen Rändern, mitdrehendes Bezugssystem | Bestätigung von Schub, Drehmoment, Ablösung | L |

- **R1 bis R4 hängen nicht an den CFD-Phasen** und können vorgezogen werden. R6 braucht Phase 1, 2 und 5.
- **Probe R1 (gerechnet mit NeuralFoil 0.3.3, Re = 200 000, 4°):** NACA 0012 kommt auf eine Gleitzahl von etwa 46, NACA 4412 auf etwa 73.
  Die Profilwahl macht also viel aus, bevor überhaupt CFD im Spiel ist. Das sind Modellwerte, keine Messungen.
- **Grenzen:** NeuralFoil ist an XFOIL angelernt und gilt für anliegende Strömung im Unterschall. Nach dem Strömungsabriss werden die
  Werte unsicher. Kleine Rotoren arbeiten bei niedriger Reynolds-Zahl, dort zählt der Umschlag laminar → turbulent besonders.
- **Fehlt heute im FEM:** Fliehkraft als Last und ihre versteifende Wirkung auf die Eigenfrequenz. Für gedruckte Blätter ist das oft
  maßgebend, weil die Schichten an der Blattwurzel auf Zug belastet werden.
- **Sicherheit:** Ein berechnetes Blatt zuerst hinter Schutz und mit langsam steigender Drehzahl testen.

## 7. Prüffälle

| Nr. | Fall | Vergleich mit | Ziel |
|---|---|---|---|
| 1 | Rohr laminar | Hagen-Poiseuille, exakt | 2 % |
| 2 | Rohr turbulent, glatt | Darcy/Colebrook | 10 % |
| 3 | Rückspringende Stufe | Messung (NASA-Turbulenzfälle), Länge der Ablösung | 15 % |
| 4 | Poröser Block im geraden Kanal | Δp = ½·ρ·F·U²·L, exakt | 2 % |
| 5 | 90°-Knick (Duct) | Handbuchwert ζ (ToolBox: 1,3) + CfdOF | 20 % |
| 6 | NACA 0012 | NASA-Referenz, Auftrieb und Widerstand | 5 % / 15 % |
| 7 | Druckübertragung ins FEM (Würfel im Wind) | Kraft, die OpenFOAM selbst angibt | 2 % |
| 8 | Würfel im Wind | Tabellenwert cw = 1,05 (Re 10⁴ bis 10⁶) | 10 % |
| 9 | Luftraum aus dem Bauteil | derselbe Kanal, gezeichnet | 1 % |
| 10 | Kleiner Propeller | UIUC-Propellermessungen (Schub, Leistung) | 10–15 % |

Die Toleranzen sind Startwerte. Referenzzahlen werden beim Einbau aus der Quelle übernommen, nicht aus dem Gedächtnis.

## 8. Zweiter Durchgang: Was im ersten Entwurf fehlte

Beim nochmaligen Durchgehen sind diese Punkte aufgefallen. Sie sind oben eingearbeitet, hier steht die Begründung.

| Lücke | Warum wichtig | Wo |
|---|---|---|
| Prüffälle **vor** der Oberfläche | Bunte Bilder entstehen auch bei falschen Ergebnissen | Phase 2 |
| Schwankende Lösungen | 4 von 6 Probenetzen kamen nicht zur Ruhe, eine einzelne Zahl täuscht dann | Phase 2 |
| Variante und Version von OpenFOAM | .com und .org sind nicht austauschbar, das Ubuntu-Paket ist defekt | Phase 0 |
| Lange Rechnungen | Sitzung im Speicher und geschlossener Browser vertragen sich nicht mit langen Aufträgen | Phase 3 |
| Speicher und Platte | Richtwert 1–2 GB Arbeitsspeicher je Million Zellen, alte Zeitschritte füllen die Platte → Grenzen und Aufräumen | Phase 3 |
| **Sicherheit im Server-Betrieb** | OpenFOAM-Dateien können Programmcode ausführen. Texte aus der Oberfläche dürfen nie ungeprüft hinein: nur Zahlen und feste Namen. Der Server läuft im Heimnetz standardmäßig ohne Schlüssel | Phase 1 und 3 |
| Undichte Geometrie | Häufigster Grund für unbrauchbare Netze bei CAD-Teilen | Phase 5 |
| Symmetrie und 2D | Halbiert die Zellen, 2D brauchten wir schon beim Elbow | Phase 1 (Symmetrie), 2D mit R5 |
| Gültigkeitsgrenzen | Ab etwa Mach 0,3 gilt inkompressibel nicht mehr. Blattspitzen erreichen das schnell → Warnung | Phase 2 und R2 |
| Mac | Kein fertiges OpenFOAM-Paket für Apple-Prozessoren gefunden, nur Docker oder selbst kompilieren → der Mac bedient, der Linux-PC rechnet (Heimnetz gibt es schon) | Phase 3 |
| Docker-Image | ✔ Eigener Tag `:cfd` mit OpenFOAM v2506 (Ziel `cfd` im Dockerfile), das normale Image bleibt schlank. Ein Push auf `cfd` baut ihn | Phase 3 |
| Lizenzen | OpenFOAM, Gmsh und XFOIL stehen unter GPL. Als getrennte Programme aufrufen, nicht einbinden; beim Verteilen im Docker-Image Lizenztexte beilegen | Phase 0 |
| Fliehkraft im FEM | Ohne sie ist die Festigkeit eines Rotorblatts nicht nachweisbar | R4 |
| Einfache Handrechnung daneben | Druckverlust nach Handbuch als Gegenprobe zeigt grobe Fehler sofort | Phase 2 |

## 9. Größte Risiken

1. **Vernetzen beliebiger CAD-Teile.** Der Duct ist harmlos. Gegenmittel: früh mit 5 echten Teilen aus Onshape testen, spätestens in Phase 3.
2. **Wandschichten in snappyHexMesh** brechen an Ecken oft ab. Gegenmittel: Abdeckung messen und anzeigen, sonst Wandfunktionen.
3. **Umfang.** Gegenmittel: Nach Phase 3 ist das Werkzeug benutzbar. Alles danach ist einzeln entscheidbar.

## 10. Offen, von Felix

1. ~~CfdOF-Fallordner~~ erledigt.
2. ~~OpenFOAM-Version~~ v2506 im Docker-Image.
3. **Rotorblatt:** Windrad, Drohne/Propeller oder Lüfter? Durchmesser, Drehzahl, Zahl der Blätter, welches NACA-Profil wurde es?
4. **Reihenfolge:** erst Phase 0–3, oder R1/R2 vorziehen?

## Quellen

- OpenFOAM v2606: https://www.openfoam.com/news/main-news/openfoam-v2606 · Installation: https://www.openfoam.com/current-release
- SU2: https://su2code.github.io · Umschlagmodell: https://su2code.github.io/vandv/LM_transition
- NeuralFoil: https://arxiv.org/abs/2503.16323 · https://pypi.org/project/NeuralFoil/
- ζ-Werte Luftkanäle: https://www.engineeringtoolbox.com/minor-loss-air-ducts-fittings-d_208.html
