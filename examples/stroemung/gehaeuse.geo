SetFactory("OpenCASCADE");
// Rohrbogen-Gehaeuse mit Flansch, 4 Schraubenloechern und Entlueftung
Box(1)={0,0,0,200,60,60}; Box(2)={140,0,60,60,60,120};
Box(3)={-1,5,5,196,50,50}; Box(4)={145,5,5,50,50,180};
Box(5)={-8,-20,-20,8,100,100}; Box(6)={-9,5,5,20,50,50};
Cylinder(11)={-20,-10,-10,30,0,0,3}; Cylinder(12)={-20,70,-10,30,0,0,3};
Cylinder(13)={-20,-10,70,30,0,0,3}; Cylinder(14)={-20,70,70,30,0,0,3};
Cylinder(15)={70,30,50,0,0,20,8};
BooleanUnion(20)={ Volume{1}; Delete; }{ Volume{2,5}; Delete; };
v()=BooleanDifference{ Volume{20}; Delete; }{ Volume{3,4,6,11,12,13,14,15}; Delete; };
Save "gehaeuse.step";
