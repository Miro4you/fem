//! Fallordner für OpenFOAM schreiben. In die Dateien gelangen nur Zahlen und fest vergebene Namen, nie freie Texte.

use std::fmt::Write as _;
use std::path::Path;

use crate::case::{Boundary, BoundaryKind, Setup};
use crate::{io_err, Result, Surface};

/// So oft (Iterationen) wird der Stand gesichert, von dem aus sich eine abgebrochene Rechnung fortsetzen lässt
const SAVE_EVERY: usize = 50;

/// Kennung unserer Fallordner: nur solche dürfen überschrieben werden
pub const MARKER: &str = ".projekt-fem-stroemung";

fn file(case: &Path, name: &str, class: &str, body: &str) -> Result<()> {
    let p = case.join(name);
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d).map_err(io_err(d))?;
    }
    let object = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let text = format!(
        "// erzeugt von Projekt-FEM\nFoamFile\n{{\n    version 2.0;\n    format ascii;\n    class {class};\n    object {object};\n}}\n\n{body}\n"
    );
    std::fs::write(&p, text).map_err(io_err(&p))
}

/// Hintergrundnetz: (Ursprung [mm], Zellen je Richtung, Zellgröße je Richtung [mm])
///
/// Die Zellgröße wird je Richtung so angepasst, dass die Außenmaße glatt aufgehen, und das Raster gegen die Wand
/// versetzt: Liegt eine Wand auf einer Zellfläche oder einer Zellmitte, ordnet snappyHexMesh Flächen falsch zu und
/// verzieht Kanten. 0,2 der feinsten Wandzelle hat sich im Versuch bewährt (0,1 bis 0,3 gut, ab 0,4 schlecht).
fn background(surf: &Surface, size: f64, level: u8) -> ([f64; 3], [usize; 3], [f64; 3]) {
    let (lo, hi) = surf.bbox();
    let inner = [0, 1, 2].map(|k| ((hi[k] - lo[k]) / size).round().max(1.0));
    let h = [0, 1, 2].map(|k| (hi[k] - lo[k]) / inner[k]);
    ([0, 1, 2].map(|k| lo[k] - (1.0 + 0.2 / 2f64.powi(level as i32)) * h[k]), inner.map(|n| n as usize + 3), h)
}

pub fn write_case(case: &Path, setup: &Setup, surf: &Surface) -> Result<()> {
    std::fs::create_dir_all(case).map_err(io_err(case))?;
    let marker = case.join(MARKER);
    std::fs::write(&marker, "").map_err(io_err(&marker))?;
    let foam = case.join("fall.foam");
    std::fs::write(&foam, "").map_err(io_err(&foam))?;
    mesh_files(case, setup, surf)?;
    solver_files(case, setup)?;
    post_file(case, setup)?;
    fields(case, setup)
}

fn mesh_files(case: &Path, setup: &Setup, surf: &Surface) -> Result<()> {
    let (o, n, h) = background(surf, setup.size, setup.wall_level);
    let e = [0, 1, 2].map(|k| o[k] + n[k] as f64 * h[k]);
    let mut v = String::new();
    for (x, y, z) in [(0, 0, 0), (1, 0, 0), (1, 1, 0), (0, 1, 0), (0, 0, 1), (1, 0, 1), (1, 1, 1), (0, 1, 1)] {
        let c = |i: usize, k: usize| if i == 0 { o[k] } else { e[k] };
        let _ = writeln!(v, "    ({:.9e} {:.9e} {:.9e})", c(x, 0), c(y, 1), c(z, 2));
    }
    file(case, "system/blockMeshDict", "dictionary", &format!(
        "scale 0.001;\nvertices\n(\n{v});\nblocks ( hex (0 1 2 3 4 5 6 7) ({} {} {}) simpleGrading (1 1 1) );\nedges ();\nboundary ();\nmergePatchPairs ();",
        n[0], n[1], n[2]
    ))?;

    let tri = case.join("constant/triSurface");
    std::fs::create_dir_all(&tri).map_err(io_err(&tri))?;
    // Alle Ränder in einer Oberfläche mit benannten Bereichen. Getrennte Dateien wären einfacher, dann kennt
    // snappyHexMesh aber die Ecken nicht, an denen drei Ränder zusammentreffen, und zieht das Netz dort schief.
    let (mut stl, mut regions, mut refine) = (String::new(), String::new(), String::new());
    for b in &setup.boundaries {
        let p = &b.patch;
        stl += &surf.stl_meters(p, &b.surfaces);
        // Öffnungen so fein wie die Wand, sonst treffen an ihren Kanten zwei Zellgrößen aufeinander
        let level = setup.wall_level;
        let kind = match b.kind {
            BoundaryKind::Wall => "wall",
            // Symmetrie erst nach dem Vernetzen (`mark_symmetry`): sonst hält snappyHexMesh die Punkte schon beim
            // Anpassen in der Ebene fest, und Kanten zu Ein- und Auslass werden abgeschnitten
            _ => "patch",
        };
        let _ = writeln!(regions, "            {p} {{ name {p}; }}");
        let _ = writeln!(refine, "                {p} {{ level ({level} {level}); patchInfo {{ type {kind}; }} }}");
    }
    let path = tri.join("raum.stl");
    std::fs::write(&path, stl).map_err(io_err(&path))?;
    let geometry = format!("    raum.stl\n    {{\n        type triSurfaceMesh;\n        name raum;\n        regions\n        {{\n{regions}        }}\n    }}\n");
    let refine = format!("        raum\n        {{\n            level (0 0);\n            regions\n            {{\n{refine}            }}\n        }}\n");
    let features = format!("        {{ file \"raum.eMesh\"; level {}; }}\n", setup.wall_level);
    file(case, "system/surfaceFeatureExtractDict", "dictionary",
        "raum.stl { extractionMethod extractFromSurface; includedAngle 150; geometricTestOnly no; writeObj no; extractFromSurfaceCoeffs { includedAngle 150; geometricTestOnly no; } }")?;
    let c = surf.point_inside()?.map(|x| x * 1e-3);
    let layers = match &setup.layers {
        Some(l) => format!(
            "relativeSizes false; layers {{ wall {{ nSurfaceLayers 1; }} }} firstLayerThickness {:e}; expansionRatio 1.2; minThickness {:e};",
            l.thickness * 1e-3,
            0.1 * l.thickness * 1e-3
        ),
        None => "relativeSizes true; layers {} expansionRatio 1.2; finalLayerThickness 0.4; minThickness 0.1;".into(),
    };
    file(case, "system/snappyHexMeshDict", "dictionary", &format!(
        "castellatedMesh true;
snap true;
addLayers {add};
mergePatchFaces {merge};
geometry
{{
{geometry}}}
castellatedMeshControls
{{
    maxLocalCells 20000000;
    maxGlobalCells 40000000;
    minRefinementCells 0;
    nCellsBetweenLevels 3;
    resolveFeatureAngle 30;
    allowFreeStandingZoneFaces true;
    features
    (
{features}    );
    refinementSurfaces
    {{
{refine}    }}
    refinementRegions {{}}
    locationInMesh ({:.9e} {:.9e} {:.9e});
}}
snapControls
{{
    nSmoothPatch 3;
    tolerance 2;
    nSolveIter 50;
    nRelaxIter 5;
    nFeatureSnapIter 10;
    implicitFeatureSnap false;
    explicitFeatureSnap true;
    multiRegionFeatureSnap true;
}}
addLayersControls
{{
    {layers}
    nGrow 0; featureAngle 130; slipFeatureAngle 30;
    nRelaxIter 5; nSmoothSurfaceNormals 1; nSmoothNormals 3; nSmoothThickness 10; maxFaceThicknessRatio 1;
    maxThicknessToMedialRatio 1; minMedialAxisAngle 90; nBufferCellsNoExtrude 0; nLayerIter 50;
}}
meshQualityControls
{{
    maxNonOrtho 65; maxBoundarySkewness 4; maxInternalSkewness 2.5; maxConcave 80; minVol 1e-16; minTetQuality -1e30;
    minArea -1; minTwist 0.02; minDeterminant 0.001; minFaceWeight 0.05; minVolRatio 0.01; minTriangleTwist -1;
    nSmoothScale 4; errorReduction 0.75;
    relaxed {{ maxNonOrtho 75; }}
}}
debug 0;
mergeTolerance 1e-6;", c[0], c[1], c[2], add = setup.layers.is_some(), merge = setup.layers.is_none()))
}

fn solver_files(case: &Path, s: &Setup) -> Result<()> {
    file(case, "constant/transportProperties", "dictionary", &format!("transportModel Newtonian;\nnu {:e};", s.fluid.nu()))?;
    file(case, "constant/turbulenceProperties", "dictionary", if s.turbulent {
        "simulationType RAS;\nRAS { RASModel kOmegaSST; turbulence on; printCoeffs off; }"
    } else {
        "simulationType laminar;"
    })?;
    file(case, "system/fvSchemes", "dictionary",
        "ddtSchemes { default steadyState; }
gradSchemes { default cellLimited Gauss linear 1; }
divSchemes
{
    default none;
    div(phi,U) bounded Gauss linearUpwind grad(U);
    div(phi,k) bounded Gauss upwind;
    div(phi,omega) bounded Gauss upwind;
    div((nuEff*dev2(T(grad(U))))) Gauss linear;
}
laplacianSchemes { default Gauss linear limited 0.5; }
interpolationSchemes { default linear; }
snGradSchemes { default limited 0.5; }
wallDist { method meshWave; }")?;
    file(case, "system/fvSolution", "dictionary",
        "solvers
{
    p
    {
        // GAMG allein braucht in flachen Wandzellen bis zu 50 Schritte, als Vorbereitung für PCG 1 bis 4
        solver PCG;
        preconditioner { preconditioner GAMG; smoother DICGaussSeidel; tolerance 1e-9; relTol 0; }
        tolerance 1e-9;
        relTol 0.05;
    }
    \"(U|k|omega)\" { solver smoothSolver; smoother symGaussSeidel; tolerance 1e-10; relTol 0.1; }
}
SIMPLE
{
    consistent yes;
    nNonOrthogonalCorrectors 1;
    residualControl { p 1e-3; U 1e-4; \"(k|omega)\" 1e-4; }
}
relaxationFactors { fields { p 0.7; } equations { U 0.8; k 0.7; omega 0.7; } }")?;

    write_control(case, s, 0)
}

/// Ablauf der Rechnung; `from` = Iteration, ab der gerechnet wird
pub fn write_control(case: &Path, s: &Setup, from: usize) -> Result<()> {
    // Messwerte je Öffnung und Iteration
    let mut f = String::from("    gesamtdruck\n    {\n        type pressure; libs (fieldFunctionObjects); mode total; result pTotal; rho rhoInf; rhoInf 1; pRef 0;\n        hydrostaticMode none; writeControl none; log no;\n    }\n");
    for b in s.boundaries.iter().filter(|b| is_opening(b)) {
        for (name, op, field) in [("p", "areaAverage", "p"), ("pt", "weightedAverage", "pTotal"), ("q", "sum", "phi"), ("qmag", "sumMag", "phi")] {
            let weight = if op == "weightedAverage" { "weightField phi; " } else { "" };
            let _ = writeln!(f, "    {}_{name}\n    {{\n        type surfaceFieldValue; libs (fieldFunctionObjects); writeControl timeStep; writeInterval 1;\n        writeFields false; log no; regionType patch; name {}; operation {op}; {weight}fields ({field});\n    }}", b.patch, b.patch);
        }
    }
    file(case, "system/controlDict", "dictionary", &format!(
        "application simpleFoam;
startFrom startTime;
startTime {from};
stopAt endTime;
endTime {n};
deltaT 1;
writeControl timeStep;
writeInterval {SAVE_EVERY};
// zwei Stände: Wird beim Schreiben abgebrochen, ist der vorige noch heil
purgeWrite 2;
writeFormat ascii;
writePrecision 8;
timeFormat general;
timePrecision 6;
runTimeModifiable false;
functions
{{
{f}}}", n = s.iterations))
}

/// Auswertung am fertigen Feld (eigener Lauf nach der Rechnung)
fn post_file(case: &Path, s: &Setup) -> Result<()> {
    // OpenFOAM führt den Druck geteilt durch die Dichte (m²/s²). Für ParaView zusätzlich in Pa ablegen.
    let mut pa = String::new();
    for (name, mode) in [("p_Pa", "static"), ("p_gesamt_Pa", "total")] {
        let _ = writeln!(
            pa,
            "    {name} {{ type pressure; libs (fieldFunctionObjects); mode {mode}; result {name}; rho rhoInf; rhoInf {:e}; pRef 0; hydrostaticMode none; writeControl writeTime; }}",
            s.fluid.density
        );
    }
    file(case, "system/auswertung", "dictionary", &format!(
        "functions
{{
    yPlus {{ type yPlus; libs (fieldFunctionObjects); writeControl writeTime; }}
    grenzen {{ type fieldMinMax; libs (fieldFunctionObjects); writeControl writeTime; mode magnitude; fields (U p); }}
{pa}}}"))?;
    // Zellmitten und Volumen, nur für die Prüffälle
    file(case, "system/zellen", "dictionary",
        "functions
{
    mitten { type writeCellCentres; libs (fieldFunctionObjects); writeControl writeTime; }
    volumen { type writeCellVolumes; libs (fieldFunctionObjects); writeControl writeTime; }
}")
}

pub(crate) fn is_opening(b: &Boundary) -> bool {
    matches!(b.kind, BoundaryKind::Inlet { .. } | BoundaryKind::Outlet { .. })
}

fn fields(case: &Path, s: &Setup) -> Result<()> {
    // Startwerte für k und ω: Mittel der Einlässe
    let inl: Vec<(f64, f64)> = s.boundaries.iter().filter_map(|b| match b.kind {
        BoundaryKind::Inlet { k, omega, .. } => Some((k, omega)),
        _ => None,
    }).collect();
    let m = inl.len() as f64;
    let (k0, w0) = (inl.iter().map(|x| x.0).sum::<f64>() / m, inl.iter().map(|x| x.1).sum::<f64>() / m);
    let rho = s.fluid.density;

    type Rule<'a> = &'a dyn Fn(&BoundaryKind) -> String;
    let write_with = |name: &str, class: &str, dim: &str, init: String, rule: &dyn Fn(&Boundary) -> String| -> Result<()> {
        let mut b = String::new();
        for x in &s.boundaries {
            let r = if matches!(x.kind, BoundaryKind::Symmetry) { "type symmetry;".to_string() } else { rule(x) };
            let _ = writeln!(b, "    {} {{ {r} }}", x.patch);
        }
        file(case, &format!("0/{name}"), class, &format!("dimensions {dim};\ninternalField uniform {init};\nboundaryField\n{{\n{b}}}"))
    };
    let write = |name: &str, class: &str, dim: &str, init: String, rule: Rule| write_with(name, class, dim, init, &|x| rule(&x.kind));
    write_with("U", "volVectorField", "[0 1 -1 0 0 0 0]", "(0 0 0)".into(), &|x| match x.kind {
        // Volumenstrom aus der CAD-Fläche: stimmt auch, wenn das Netz runde Öffnungen etwas kleiner abbildet
        BoundaryKind::Inlet { velocity, .. } => {
            format!("type flowRateInletVelocity; volumetricFlowRate constant {:e}; value uniform (0 0 0);", velocity * x.area * 1e-6)
        }
        BoundaryKind::Outlet { .. } => "type inletOutlet; inletValue uniform (0 0 0); value uniform (0 0 0);".into(),
        _ => "type noSlip;".into(),
    })?;
    write("p", "volScalarField", "[0 2 -2 0 0 0 0]", "0".into(), &|b| match b {
        BoundaryKind::Outlet { pressure } => format!("type fixedValue; value uniform {:e};", pressure / rho),
        _ => "type zeroGradient;".into(),
    })?;
    if !s.turbulent {
        return Ok(());
    }
    let turb = |init: f64, wall: &'static str, pick: &'static dyn Fn(f64, f64) -> f64| {
        move |b: &BoundaryKind| match b {
            BoundaryKind::Inlet { k, omega, .. } => format!("type fixedValue; value uniform {:e};", pick(*k, *omega)),
            BoundaryKind::Outlet { .. } => format!("type inletOutlet; inletValue uniform {init:e}; value uniform {init:e};"),
            _ => format!("type {wall}; value uniform {init:e};"),
        }
    };
    write("k", "volScalarField", "[0 2 -2 0 0 0 0]", format!("{k0:e}"), &turb(k0, "kqRWallFunction", &|k, _| k))?;
    write("omega", "volScalarField", "[0 0 -1 0 0 0 0]", format!("{w0:e}"), &turb(w0, "omegaWallFunction", &|_, w| w))?;
    // Spalding: gilt über den ganzen Bereich von y⁺, nicht nur 30–300
    write("nut", "volScalarField", "[0 2 -1 0 0 0 0]", "0".into(), &|b| match b {
        BoundaryKind::Wall => "type nutUSpaldingWallFunction; value uniform 0;".into(),
        _ => "type calculated; value uniform 0;".into(),
    })
}

/// Symmetrieränder im fertigen Netz als solche kennzeichnen
pub fn mark_symmetry(case: &Path, s: &Setup) -> Result<()> {
    let p = case.join("constant/polyMesh/boundary");
    let mut text = std::fs::read_to_string(&p).map_err(io_err(&p))?;
    for b in s.boundaries.iter().filter(|b| matches!(b.kind, BoundaryKind::Symmetry)) {
        text = set_patch_type(&text, &b.patch, "symmetry");
    }
    std::fs::write(&p, text).map_err(io_err(&p))
}

fn set_patch_type(text: &str, patch: &str, kind: &str) -> String {
    let mut current = "";
    let mut prev = "";
    let mut out = String::with_capacity(text.len());
    for l in text.lines() {
        let t = l.trim();
        if t == "{" {
            current = prev;
        }
        prev = t;
        if current == patch && t.starts_with("type ") {
            let _ = writeln!(out, "        type            {kind};");
        } else if current == patch && t.starts_with("inGroups") {
            // Gruppen gehören zum alten Typ
        } else {
            let _ = writeln!(out, "{l}");
        }
    }
    out
}

pub fn write_decompose(case: &Path, cores: usize) -> Result<()> {
    file(case, "system/decomposeParDict", "dictionary", &format!("numberOfSubdomains {cores};\nmethod scotch;"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn symmetrie_nachtraeglich() {
        let t = "2\n(\n    wall\n    {\n        type wall;\n        inGroups 1(wall);\n        nFaces 5;\n    }\n    symmetry1\n    {\n        type patch;\n        nFaces 7;\n    }\n)\n";
        let r = set_patch_type(t, "symmetry1", "symmetry");
        assert!(r.contains("type wall;") && r.contains("inGroups 1(wall)") && r.contains("type            symmetry;") && !r.contains("type patch"));
        assert_eq!(r.lines().count(), t.lines().count());
    }

    #[test]
    fn hintergrundnetz_geht_glatt_auf() {
        let (o, n, h) = background(&Surface::block([600.0, 105.0, 100.0]), 10.0, 0);
        assert_eq!(n, [63, 14, 13]);
        assert!((h[1] - 105.0 / 11.0).abs() < 1e-9 || (h[1] - 105.0 / 10.0).abs() < 1e-9);
        // Teil liegt vollständig im Hintergrundnetz, Wände treffen keine Zellfläche
        for (k, l) in [600.0, 105.0, 100.0].iter().enumerate() {
            assert!(o[k] < 0.0 && o[k] + n[k] as f64 * h[k] > *l);
            let r = (l - o[k]) / h[k];
            assert!((r - r.round()).abs() > 0.15);
        }
    }
}
