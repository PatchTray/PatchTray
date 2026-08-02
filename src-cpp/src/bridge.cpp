// C++ side of the cxx FFI bridge, compiled by cxx_build (not CMake) because it
// depends on the cxx-generated header. FFI bridge code connecting Rust and C++
// with exception barriers at all entry points.

#include "AudioEngine.h"

// cxx-generated header.
#include "patchtray/src/bridge.rs.h"

#include <cstdio>
#include <exception>

namespace patchtray {

std::unique_ptr<AudioEngine> new_audio_engine() {
    try {
        return std::make_unique<AudioEngine>();
    } catch (const std::exception& e) {
        std::fprintf(stderr, "[PatchTray DBG] new_audio_engine exception: %s\n", e.what());
        std::fflush(stderr);
        return nullptr;
    } catch (...) {
        std::fprintf(stderr, "[PatchTray DBG] new_audio_engine exception: unknown\n");
        std::fflush(stderr);
        return nullptr;
    }
}

bool engine_start(AudioEngine& engine) {
    try {
        return engine.start();
    } catch (...) {
        return false;
    }
}

void engine_stop(AudioEngine& engine) {
    try {
        engine.stop();
    } catch (...) {
    }
}

bool engine_send_command(AudioEngine& engine, EngineCommand cmd) {
    try {
        Command native;
        native.kind = cmd.kind;
        native.id = cmd.id;
        native.payload = std::string(cmd.payload);
        native.max_plugin_nodes = cmd.max_plugin_nodes;
        return engine.send_command(std::move(native));
    } catch (...) {
        return false;
    }
}

bool engine_poll_event(AudioEngine& engine, EngineEvent& out) {
    try {
        Event native;
        if (!engine.poll_event(native)) {
            return false;
        }
        out.kind = native.kind;
        out.code = native.code;
        out.message = rust::String(native.message);
        return true;
    } catch (...) {
        return false;
    }
}

// WIN-11: drains one terminal apply-transaction result from the dedicated
// non-droppable queue. Status is converted to the pinned 0/1/2 wire values
// (applied/failed/superseded); every other field is copied exactly. No C++
// exception may unwind across the boundary — match the existing bridge policy
// and report any failure as "no result available".
bool engine_poll_apply_result(AudioEngine& engine, EngineApplyResult& out) {
    try {
        ApplyResult native;
        if (!engine.poll_apply_result(native)) {
            return false;
        }
        out.request_id = native.request_id;
        out.session_generation = native.session_generation;
        out.status = static_cast<std::uint8_t>(native.status);
        out.active_session_available = native.active_session_available;
        out.rollback_attempted = native.rollback_attempted;
        out.rollback_succeeded = native.rollback_succeeded;
        out.error_code = rust::String(native.error_code);
        out.error_message = rust::String(native.error_message);
        return true;
    } catch (...) {
        return false;
    }
}

bool engine_is_running(const AudioEngine& engine) {
    try {
        return engine.is_running();
    } catch (...) {
        return false;
    }
}

}  // namespace patchtray

// extern "C" FFI for direct resize (no cxx bridge).
extern "C" void patchtray_resize_editor(patchtray::AudioEngine* engine, const char* node_id, size_t node_id_len, int width, int height, int strip_height_physical) {
    try {
        if (engine == nullptr || node_id == nullptr) return;
        engine->resize_editor(std::string(node_id, node_id_len), width, height, strip_height_physical);
    } catch (...) {
    }
}
