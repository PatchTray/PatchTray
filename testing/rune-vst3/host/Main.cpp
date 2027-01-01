// usage: vst3_fixture_host <flat .vst3> <bundle .vst3> <.vst3 without a factory>
//
// Runs PatchTray's production probe (src-cpp/src/PluginProbe.cpp) in this process, then the
// sample and state roundtrip. Exits 0 only if every check passes.

#include "Checks.h"
#include "PluginProbe.h"

#include <array>
#include <string>
#include <vector>

namespace {

struct Probe {
    bool success = false;
    std::string code;
    std::string message;
    std::vector<std::string> stages;
};

Probe probe(const char* path, double sample_rate, int block_size) {
    Probe result;
    std::array<char, 128> code{};
    std::array<char, 2048> message{};
    result.success = patchtray_probe_vst3(
                         path, sample_rate, block_size, 2, 2,
                         [](const char* stage, void* context) noexcept {
                             static_cast<Probe*>(context)->stages.emplace_back(stage);
                         },
                         &result, code.data(), code.size(), message.data(), message.size()) == 1;
    result.code = code.data();
    result.message = message.data();
    return result;
}

}  // namespace

int main(int argc, char** argv) {
    if (argc != 4) {
        std::fprintf(stderr, "usage: vst3_fixture_host <flat> <bundle> <no-factory>\n");
        return 64;
    }
    const std::vector<std::string> lifecycle{"initialization", "discovery", "instantiation",
                                             "capabilities",   "prepare",   "cleanup"};
    Checks checks;

    const auto flat = probe(argv[1], 48000.0, 512);
    checks.expect(flat.success && flat.code == "ok" && flat.stages == lifecycle,
                  "production probe accepts the single-file plug-in: " + flat.message);
    const auto bundle = probe(argv[2], 44100.0, 64);
    checks.expect(bundle.success && bundle.code == "ok" && bundle.stages == lifecycle,
                  "production probe accepts the bundle: " + bundle.message);
    const auto control = probe(argv[3], 48000.0, 512);
    checks.expect(!control.success && control.code == "probe_plugin_not_found" &&
                      control.stages.back() == "discovery",
                  "production probe rejects a DLL without a factory: " + control.message);

    check_roundtrip(checks, argv[2]);

    std::printf("%s\n", checks.failed == 0 ? "All host checks passed" : "Host checks FAILED");
    return checks.failed == 0 ? 0 : 1;
}
