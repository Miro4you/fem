// Durchströmter Raum des L-Kanals: senkrecht 100 × 100 × 300, waagerecht 600 × 100 × 100 mm
SetFactory("OpenCASCADE");
Box(1) = {0, 0, 0, 600, 100, 100};
Box(2) = {0, 0, 0, 100, 100, 300};
BooleanUnion(3) = { Volume{1}; Delete; }{ Volume{2}; Delete; };
