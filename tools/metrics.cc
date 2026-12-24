// Prints the SSIMULACRA 2 score and the Butteraugli distance (3-norm, then
// maximum) of each distorted image against an original, one line per image.
//
// Needs the source tree of Jpegli; tools/compare_encoders.py says how to build
// it. Images are PNG or PPM files.

#include <cstdint>
#include <cstdio>
#include <vector>

#include "lib/base/memory_manager.h"
#include "lib/base/span.h"
#include "lib/extras/dec/color_hints.h"
#include "lib/extras/dec/decode.h"
#include "lib/extras/metrics.h"
#include "lib/extras/packed_image.h"
#include "tools/file_io.h"
#include "tools/no_memory_manager.h"
#include "tools/ssimulacra2.h"

namespace {

bool Load(const char* path, jpegli::extras::PackedPixelFile* image) {
  std::vector<uint8_t> bytes;
  return jpegli_tools::ReadFile(path, &bytes) &&
         jpegli::extras::DecodeBytes(jpegli::Bytes(bytes),
                                     jpegli::extras::ColorHints(), image);
}

}  // namespace

int main(int argc, char** argv) {
  jpegli::extras::PackedPixelFile original;
  if (argc < 3 || !Load(argv[1], &original)) {
    fprintf(stderr, "usage: metrics ORIGINAL DISTORTED...\n");
    return 1;
  }
  for (int i = 2; i < argc; ++i) {
    jpegli::extras::PackedPixelFile image;
    if (!Load(argv[i], &image) || image.xsize() != original.xsize() ||
        image.ysize() != original.ysize()) {
      fprintf(stderr, "cannot compare %s\n", argv[i]);
      return 1;
    }
    auto ssimulacra2 = ComputeSSIMULACRA2(original, image);
    jpegli::ButteraugliParams params;
    jpegli::ImageF map;
    float worst = jpegli::ButteraugliDistance(
        jpegli_tools::NoMemoryManager(), original, image, params, &map);
    auto norm = jpegli::ComputeDistanceP(map, params, 3.0);
    if (!ssimulacra2.ok() || !norm.ok()) return 1;
    printf("%.6f %.6f %.6f\n", std::move(ssimulacra2).value_().Score(),
           std::move(norm).value_(), worst);
  }
  return 0;
}
