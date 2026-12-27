// Engine side of the optional headphone copy of the main output. The JSON
// interface and the audio path are described in HeadphoneMonitor.h.
//
// THREADING: the control thread parses command 28, posts it, and sends event 30.
// The message thread owns the headphone device and everything it depends on. The
// two share headphone_state, under its own innermost lock, and three atomics.

#include "AudioEngineImpl.h"
#include "Diagnostics.h"
#include "MessageThreadHelpers.h"

#include <chrono>
#include <exception>
#include <memory>
#include <mutex>
#include <string>
#include <utility>

namespace patchtray {

using engine_detail::dbg_logf;
using engine_detail::safe_call_async;

namespace {

constexpr int kServiceIntervalMs = 100;
// The main callback holds the tap only while it copies one block.
constexpr auto kDetachTimeout = std::chrono::milliseconds(100);
// The ramp has to leave the device before it is closed. That takes about 60 ms
// with Windows' usual 10 ms period.
constexpr auto kFadeTimeout = std::chrono::milliseconds(80);

constexpr const char* kMainStopped = "the main audio route was stopped";
constexpr const char* kMainRestarted =
    "the main audio route stopped or restarted";
constexpr const char* kOneChannel =
    "this device has one channel, so only the first source channel is played";

}  // namespace

// --- Control thread ------------------------------------------------------------------

void AudioEngine::Impl::set_headphone_monitor(const std::string& payload) {
    HeadphoneMonitorRequest request;
    auto problem = parse_headphone_monitor_request(payload, request);
    const auto generation =
        headphone_request_generation.fetch_add(1, std::memory_order_acq_rel) + 1;
    // Silence a running monitor now, however busy the message thread is.
    if (!request.enabled) silence_headphone_monitor();
    const auto epoch = headphone_stop_epoch.load(std::memory_order_acquire);

    auto* mm = juce::MessageManager::getInstanceWithoutCreating();
    if (mm == nullptr || mm->isThisTheMessageThread()) {
        apply_headphone_request(request, problem, generation, epoch);
        return;
    }
    const auto token = request.token;
    const bool posted = safe_call_async(
        mm, [alive = this->alive, this, request = std::move(request),
             problem = std::move(problem), generation, epoch] {
            if (!alive->load(std::memory_order_acquire)) return;
            apply_headphone_request(request, problem, generation, epoch);
        });
    if (!posted) {
        silence_headphone_monitor();
        const std::lock_guard<std::mutex> lock(headphone_state_mutex);
        headphone_state = {};
        headphone_state.status = headphone_status::kError;
        headphone_state.token = token;
        headphone_state.message = "the audio engine is not accepting requests";
    }
}

void AudioEngine::Impl::silence_headphone_monitor() noexcept {
    headphone_stop_epoch.fetch_add(1, std::memory_order_acq_rel);
}

void AudioEngine::Impl::publish_headphone_monitor(
    std::chrono::steady_clock::time_point now) {
    HeadphoneMonitorState current;
    {
        const std::lock_guard<std::mutex> lock(headphone_state_mutex);
        if (headphone_state == headphone_state_sent) return;
        current = headphone_state;
    }
    if (!headphone_event_due(headphone_state_sent, current,
                             now - headphone_state_sent_at)) {
        return;
    }
    const bool failed = current.status == headphone_status::kError;
    if (!push_event(Event{EVENT_HEADPHONE_MONITOR, failed ? 1 : 0,
                          headphone_monitor_state_json(current)})) {
        return;  // the queue is full; the next tick tries again
    }
    headphone_state_sent = std::move(current);
    headphone_state_sent_at = now;
}

// --- Message thread --------------------------------------------------------------------

void AudioEngine::Impl::apply_headphone_request(
    const HeadphoneMonitorRequest& request, const std::string& problem,
    std::uint64_t generation, std::uint64_t epoch) {
    // Only the newest command counts. Older ones may still be in the queue.
    if (headphone_request_generation.load(std::memory_order_acquire) !=
        generation) {
        return;
    }

    HeadphoneMonitorState next;
    next.token = request.token;
    next.output_endpoint_id = request.output_endpoint_id;
    try {
        if (!problem.empty()) {
            close_headphone_monitor();
            next.status = headphone_status::kError;
            next.message = problem;
        } else if (!request.enabled) {
            close_headphone_monitor();
        } else if (headphone_stop_epoch.load(std::memory_order_acquire) !=
                   epoch) {
            // Stop was accepted after this command.
            close_headphone_monitor();
            next.message = kMainStopped;
        } else if (headphone_monitor && headphone_monitor->epoch() == epoch &&
                   headphone_request.same_route(request) &&
                   headphone_main_unchanged(headphone_request, headphone_main) &&
                   headphone_monitor->check(HeadphoneMonitor::now_us()) ==
                       HeadphoneMonitor::Health::running) {
            headphone_monitor->set_level(request.gain_db, request.muted);
            describe_running_headphones(next);
        } else if (request.update_only) {
            // A volume gesture may have been queued just as a device was
            // lost. Only a deliberate Start can open a new playback stream.
            close_headphone_monitor();
            next.status = headphone_status::kDisconnected;
            next.message = "Check your headphones and start monitoring again.";
        } else {
            close_headphone_monitor();
            open_headphone_monitor(request, epoch, next);
        }
    } catch (const std::exception& e) {
        dbg_logf("apply_headphone_request threw: %s", e.what());
        close_headphone_monitor();
        next.status = headphone_status::kError;
        next.message = "headphone monitoring failed unexpectedly";
    }
    const std::lock_guard<std::mutex> lock(headphone_state_mutex);
    headphone_state = std::move(next);
}

std::string AudioEngine::Impl::read_windows_headphone_main(
    const HeadphoneMonitorRequest& request, HeadphoneMainStream& stream) {
    if (!split_session || !split_session->is_playing() ||
        active_device_identity.backend != DeviceBackend::wasapi_shared ||
        audio_callback.stopped_called()) {
        return "headphone monitoring needs a running Windows Audio route";
    }
    const auto& main_output = active_device_identity.output_endpoint_id;
    if (request.primary_output_endpoint_id != main_output) {
        return "the main output has changed";
    }
    if (juce::String::fromUTF8(request.output_endpoint_id.c_str())
            .equalsIgnoreCase(juce::String::fromUTF8(main_output.c_str()))) {
        return "the headphones must be a different device from the main output";
    }
    stream.sample_rate = split_session->sample_rate();
    stream.block_frames = split_session->block_frames();
    stream.output_channels = split_session->active_output_channels();
    return {};
}

std::string AudioEngine::Impl::read_asio_headphone_main(
    const std::string& driver_name, HeadphoneMainStream& stream) {
    if (split_session || active_device_identity.backend != DeviceBackend::asio) {
        return "this monitor needs a running ASIO route";
    }
    if (active_device_identity.display_name != driver_name) {
        return "the main ASIO driver has changed";
    }
    // No device means not running. isPlaying() alone is not enough either: JUCE
    // still reports it after a driver reset that failed to reopen the driver.
    auto* device = device_manager.getCurrentAudioDevice();
    if (device == nullptr || !device->isOpen() || !device->isPlaying() ||
        !audio_callback_registered.load(std::memory_order_acquire) ||
        audio_callback.stopped_called()) {
        return "the main ASIO driver is not running";
    }
    // The open keeps JUCE from replacing a driver that disappears. A copy of the
    // wrong one would be serious, so do not rely on that here.
    if (device->getTypeName() !=
            device_backend_juce_type_name(DeviceBackend::asio) ||
        device->getName().toStdString() != driver_name) {
        return "a different ASIO driver is open";
    }
    stream.sample_rate = device->getCurrentSampleRate();
    stream.block_frames = device->getCurrentBufferSizeSamples();
    stream.output_channels = device->getActiveOutputChannels();
    stream.start_generation = audio_callback.start_generation();
    return {};
}

std::string AudioEngine::Impl::asio_headphone_start_problem(
    const std::string& driver_name, const HeadphoneMainStream& stream) {
    if (*vm_profile_for_asio_driver(driver_name) != '\0') {
        return "the output of a VoiceMeeter Insert driver cannot be monitored";
    }
    auto* device = device_manager.getCurrentAudioDevice();
    if (device == nullptr || device->getActiveInputChannels().isZero() ||
        stream.output_channels.isZero()) {
        return "the main ASIO route needs both inputs and outputs";
    }
    // Muted while a route is applied, or after a reset until the plug-ins are
    // prepared again. The channel list below is out of date until then.
    if (!audio_callback.session_ready()) {
        return "the main audio route is not ready yet; try again";
    }
    // The tap finds its sources through this list, so it has to describe the
    // stream exactly. Otherwise the copy could contain another channel.
    juce::BigInteger listed;
    for (const int channel : current_device_layout.active_output_channels) {
        listed.setBit(channel);
    }
    if (listed != stream.output_channels ||
        audio_callback.sample_rate() != stream.sample_rate ||
        audio_callback.buffer_size() != stream.block_frames) {
        return "the format of the main ASIO driver is unclear; start the main "
               "route again";
    }
    return {};
}

bool AudioEngine::Impl::headphone_main_unchanged(
    const HeadphoneMonitorRequest& request, const HeadphoneMainStream& stream) {
    if (request.primary_asio_driver.empty()) return true;
    HeadphoneMainStream now;
    return read_asio_headphone_main(request.primary_asio_driver, now).empty() &&
           now == stream;
}

void AudioEngine::Impl::open_headphone_monitor(
    const HeadphoneMonitorRequest& request, std::uint64_t epoch,
    HeadphoneMonitorState& state) {
    const auto reject = [&state](const char* status, std::string message) {
        dbg_logf("headphone monitor rejected: %s", message.c_str());
        state.status = status;
        state.message = std::move(message);
    };

    // Read what is really open, not what the request assumes.
    const auto& asio_driver = request.primary_asio_driver;
    HeadphoneMainStream main_stream;
    auto problem = asio_driver.empty()
                       ? read_windows_headphone_main(request, main_stream)
                       : read_asio_headphone_main(asio_driver, main_stream);
    if (problem.empty() && !asio_driver.empty()) {
        problem = asio_headphone_start_problem(asio_driver, main_stream);
    }
    if (!problem.empty()) {
        return reject(headphone_status::kError, std::move(problem));
    }
    for (const int channel : request.source_channels) {
        if (!main_stream.output_channels[channel]) {
            return reject(headphone_status::kError,
                          "main output channel " + std::to_string(channel + 1) +
                              " is not in use");
        }
    }
    const auto target = resolve_shared_render_endpoint(
        request.output_endpoint_id, active_device_identity.input_endpoint_id);
    if (!target.outcome.success) {
        state.error_code = target.outcome.error_code;
        return reject(target.outcome.recoverable ? headphone_status::kDisconnected
                                                 : headphone_status::kError,
                      target.outcome.error_message);
    }

    if (audio_callback.post_fader_tap_idle()) retired_headphone_monitors.clear();
    // Reserved now, so that giving up a monitor later cannot fail.
    retired_headphone_monitors.reserve(retired_headphone_monitors.size() + 1);

    auto monitor =
        std::make_unique<HeadphoneMonitor>(request, headphone_stop_epoch, epoch);
    if (!monitor->open(*target.device_type, target.render_token,
                       main_stream.sample_rate, main_stream.block_frames) ||
        !monitor->start()) {
        return reject(headphone_status::kError, monitor->last_error());
    }
    // The monitor hears about a main restart only once it is attached. Opening a
    // device can disturb an ASIO driver that shares its hardware.
    if (!headphone_main_unchanged(request, main_stream)) {
        return reject(headphone_status::kDisconnected, kMainRestarted);
    }
    headphone_monitor = std::move(monitor);
    headphone_request = request;
    headphone_main = std::move(main_stream);
    // Last, when nothing can fail any more.
    audio_callback.attach_post_fader_tap(*headphone_monitor);
    headphone_timer.start(kServiceIntervalMs);
    describe_running_headphones(state);
}

void AudioEngine::Impl::describe_running_headphones(HeadphoneMonitorState& state) {
    state.status = headphone_status::kRunning;
    const bool partial =
        headphone_monitor->device_channels() <
        static_cast<int>(headphone_request.source_channels.size());
    state.message = partial ? kOneChannel : "";
    headphone_monitor->describe(state);
}

void AudioEngine::Impl::close_headphone_monitor() {
    headphone_timer.stop();
    if (!headphone_monitor) return;
    auto monitor = std::move(headphone_monitor);
    monitor->begin_stop();
    const bool detached = audio_callback.detach_post_fader_tap(kDetachTimeout);
    monitor->wait_until_silent(kFadeTimeout);
    monitor->close();
    if (!detached) {
        // The main callback was suspended inside its copy. Keep the memory until
        // it has left; the headphone device is already closed.
        dbg_logf("headphone monitor: main callback still in the tap, retiring");
        retired_headphone_monitors.push_back(std::move(monitor));
    }
}

void AudioEngine::Impl::end_headphone_monitor(const char* status,
                                              std::string message) {
    if (!headphone_monitor) return;
    dbg_logf("headphone monitor ended: %s (%s)", status, message.c_str());
    close_headphone_monitor();
    const std::lock_guard<std::mutex> lock(headphone_state_mutex);
    headphone_state.status = status;
    headphone_state.message = std::move(message);
    headphone_state.sample_rate = 0;
    headphone_state.buffer_size = 0;
    headphone_state.latency_ms = 0.0;
}

void AudioEngine::Impl::service_headphone_monitor(std::uint64_t now) {
    if (!headphone_monitor) {
        headphone_timer.stop();
        return;
    }
    if (headphone_monitor->epoch() !=
        headphone_stop_epoch.load(std::memory_order_acquire)) {
        // Stop was accepted, but a newer apply kept the main device open. A
        // disable command replaces this state in a moment.
        end_headphone_monitor(headphone_status::kStopped, kMainStopped);
        return;
    }
    if (!headphone_main_unchanged(headphone_request, headphone_main)) {
        end_headphone_monitor(headphone_status::kDisconnected, kMainRestarted);
        return;
    }
    switch (headphone_monitor->check(now)) {
        case HeadphoneMonitor::Health::running: {
            HeadphoneMonitorState next;
            describe_running_headphones(next);
            const std::lock_guard<std::mutex> lock(headphone_state_mutex);
            next.token = headphone_state.token;
            next.output_endpoint_id = headphone_state.output_endpoint_id;
            headphone_state = std::move(next);
            return;
        }
        case HeadphoneMonitor::Health::headphones_lost:
            return end_headphone_monitor(
                headphone_status::kDisconnected,
                "the headphone device stopped or was disconnected");
        case HeadphoneMonitor::Health::headphones_unusable:
            return end_headphone_monitor(
                headphone_status::kError,
                "the headphone device changed to an unsupported format");
        case HeadphoneMonitor::Health::main_lost:
            return end_headphone_monitor(headphone_status::kDisconnected,
                                         kMainRestarted);
    }
}

}  // namespace patchtray
