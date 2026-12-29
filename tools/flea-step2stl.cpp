#include <algorithm>
#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <filesystem>
#include <string>

#include <Bnd_Box.hxx>
#include <BRepBndLib.hxx>
#include <BRepMesh_IncrementalMesh.hxx>
#include <IFSelect_ReturnStatus.hxx>
#include <Message.hxx>
#include <STEPControl_Reader.hxx>
#include <StlAPI_Writer.hxx>
#include <TopoDS_Shape.hxx>

int main(int argc, char** argv) {
    if (argc != 3) {
        std::fprintf(stderr, "usage: flea-step2stl <input.step> <output.stl>\n");
        return 2;
    }
    const char* in_path = argv[1];
    const char* out_path = argv[2];

    if (!Message::DefaultMessenger()->Printers().IsEmpty()) {
        Message::DefaultMessenger()->RemovePrinters(
            Message::DefaultMessenger()->Printers().First()->DynamicType());
    }

    std::error_code ec;
    const auto fsize = std::filesystem::file_size(in_path, ec);

    STEPControl_Reader reader;
    IFSelect_ReturnStatus status = reader.ReadFile(in_path);
    if (status != IFSelect_RetDone) {
        std::fprintf(stderr, "failed to read STEP file\n");
        return 1;
    }
    reader.TransferRoots();
    TopoDS_Shape shape = reader.OneShape();
    if (shape.IsNull()) {
        std::fprintf(stderr, "STEP file contains no shapes\n");
        return 1;
    }

    Bnd_Box box;
    BRepBndLib::Add(shape, box, Standard_False);
    double lin_deflection = 0.2;
    double ang_deflection = 0.5;
    if (!box.IsVoid()) {
        double xmin, ymin, zmin, xmax, ymax, zmax;
        box.Get(xmin, ymin, zmin, xmax, ymax, zmax);
        double dx = xmax - xmin, dy = ymax - ymin, dz = zmax - zmin;
        double diag = std::sqrt(dx * dx + dy * dy + dz * dz);
        double factor = (fsize > 15u * 1024u * 1024u)
                            ? 0.012
                            : (fsize > 3u * 1024u * 1024u ? 0.008 : 0.005);
        if (fsize > 15u * 1024u * 1024u) {
            ang_deflection = 0.7;
        }
        lin_deflection = std::clamp(diag * factor, 0.05, 5.0);
    }

    BRepMesh_IncrementalMesh mesher(
        shape, lin_deflection, Standard_False, ang_deflection, Standard_True);
    mesher.Perform();
    if (!mesher.IsDone()) {
        std::fprintf(stderr, "failed to tessellate STEP shape\n");
        return 1;
    }

    StlAPI_Writer writer;
    writer.ASCIIMode() = Standard_False;
    if (!writer.Write(shape, out_path)) {
        std::fprintf(stderr, "failed to write binary STL\n");
        return 1;
    }
    return 0;
}
