// Split-duplex session machinery for same-container WASAPI/DirectSound
// endpoint pairs (general-device-io plan section 4.1 item 4).
//
// "Split" names the two SEPARATE endpoint identities (capture + render IMMDevices
// sharing one container), not two runtime devices. This translation unit opens
// ONE full-duplex juce::AudioIODevice that owns both directional clients on a
// single JUCE thread:
//
//   * createDevice() is called ONCE with both the render (output) and capture
//     (input) names. JUCE builds one device holding both client IDs
//     (juce_WASAPI_windows.cpp:1842-1859; juce_DirectSound_windows.cpp:1271-1284).
//   * open() is called ONCE with both directional masks. JUCE validates the
//     combined format; in exclusive mode it rejects unequal capture/render buffer
//     sizes itself (juce_WASAPI_windows.cpp:1412-1424) and surfaces that as a
//     non-empty open() error string.
//   * start() attaches the engine's AudioIODeviceCallback to that one device,
//     ASIO-style, through a pass-through that publishes telemetry values.
//     JUCE services both directions from the single callback
//     on its own thread (juce_WASAPI_windows.cpp:1546-1619) — there is no PatchTray
//     FIFO bridging the directions and no sample-rate conversion.
//
// The one-device path removes PatchTray's former bridge/FIFO clocking defect.
// WASAPI-exclusive sub-default periods are nevertheless driver-dependent and
// are empirically cadence-qualified before use (AudioEngineCadenceProbe).
// Duplex open failure is TERMINAL — there is no fallback to a two-device path
// and no hidden buffer floor.
//
// THREADING: open()/start()/close() run on the JUCE message thread (the same COM
// affinity rule as the ASIO path in AudioEngineDevice.cpp) and are serialized
// with it by the caller.
//
// INTEGRATION: the class implemented here is declared in the internal engine
// header AudioEngineSplitDuplex.h — the single definition site, pulled in by
// AudioEngineImpl.h so AudioEngine::Impl can own a SplitDuplexSession. This file
// includes that header and carries the out-of-line member function definitions.
// The SEH guards around every driver call live in AudioDeviceGuards.cpp.
//
// INDEPENDENT ROUTE: when SplitDuplexOpenParams::independent is set, the device
// slot holds an IndependentDuplexDevice instead: two one-directional devices
// joined by a drift-corrected bridge. That mode is entered only by explicit
// request. It is never a fallback for a failed paired open.

#include "AudioEngineSplitDuplex.h"

#include "AudioDeviceGuards.h"
#include "Diagnostics.h"
#include "IndependentDuplexDevice.h"

#include <algorithm>
#include <cmath>
#include <iterator>
#include <string>
#include <utility>

namespace patchtray {

using engine_detail::dbg_logf;
using engine_detail::seh_close_device;
using engine_detail::seh_create_device;
using engine_detail::seh_open_device;
using engine_detail::seh_start_device;
using engine_detail::seh_stop_device;

namespace {

bool offers_rate(juce::AudioIODevice& device, double wanted) {
    for (const double rate : device.getAvailableSampleRates()) {
        if (std::abs(rate - wanted) <= 0.5) return true;
    }
    return false;
}

bool offers_buffer(juce::AudioIODevice& device, int wanted) {
    return device.getAvailableBufferSizes().contains(wanted);
}

}  // namespace

// --- Status pass-through --------------------------------------------------------

void SplitDuplexSession::StatusCallback::publish() noexcept {
    if (device_ == nullptr) return;
    constexpr auto relaxed = std::memory_order_relaxed;
    owner_.published_xruns_.store(device_->getXRunCount(), relaxed);
    owner_.published_input_latency_.store(device_->getInputLatencyInSamples(),
                                          relaxed);
    owner_.published_output_latency_.store(device_->getOutputLatencyInSamples(),
                                           relaxed);
}

void SplitDuplexSession::StatusCallback::audioDeviceAboutToStart(
    juce::AudioIODevice* device) {
    device_ = device;
    publish();
    owner_.callback_.audioDeviceAboutToStart(device);
}

void SplitDuplexSession::StatusCallback::audioDeviceStopped() {
    owner_.callback_.audioDeviceStopped();
}

void SplitDuplexSession::StatusCallback::audioDeviceError(
    const juce::String& message) {
    owner_.callback_.audioDeviceError(message);
}

void SplitDuplexSession::StatusCallback::audioDeviceIOCallbackWithContext(
    const float* const* input, int input_channels, float* const* output,
    int output_channels, int frames,
    const juce::AudioIODeviceCallbackContext& context) {
    publish();
    owner_.callback_.audioDeviceIOCallbackWithContext(
        input, input_channels, output, output_channels, frames, context);
}

// --- Session slot ---------------------------------------------------------------

void SplitSessionSlot::replace(
    std::unique_ptr<SplitDuplexSession> next) noexcept {
    {
        const std::lock_guard<std::mutex> lock(mutex_);
        session_.swap(next);
    }
    // `next` is now the previous session. Closing it can block on the driver.
    next.reset();
}

SplitSessionSample SplitSessionSlot::sample() const noexcept {
    const std::lock_guard<std::mutex> lock(mutex_);
    return session_ != nullptr ? session_->sample() : SplitSessionSample{};
}

// --- Split session -------------------------------------------------------------

SplitDuplexSession::~SplitDuplexSession() { close(); }

bool SplitDuplexSession::open(const SplitDuplexOpenParams& params) {
    close();
    last_error_ = {};
    route_format_rejected_ = false;
    published_xruns_.store(-1, std::memory_order_relaxed);
    published_input_latency_.store(0, std::memory_order_relaxed);
    published_output_latency_.store(0, std::memory_order_relaxed);

    if (params.device_type == nullptr) {
        last_error_ = "split device type is unavailable";
        return false;
    }
    if (params.capture_device_name.isEmpty() ||
        params.render_device_name.isEmpty()) {
        last_error_ = "split endpoints are incomplete";
        return false;
    }

    if (params.independent) {
        auto device = IndependentDuplexDevice::create(
            *params.device_type, params.capture_device_name,
            params.render_device_name, params.latency_profile, route_stats_,
            last_error_);
        if (device == nullptr) {
            close();
            return false;
        }
        independent_device_ = device.get();
        device_ = std::move(device);
    } else {
        // ONE full-duplex device owns both directions: render name is the
        // output, capture name is the input. JUCE builds a single device
        // holding both client IDs and services both from one callback thread.
        device_.reset(seh_create_device(params.device_type,
                                        &params.render_device_name,
                                        &params.capture_device_name));
        if (device_ == nullptr) {
            last_error_ = "duplex device creation failed";
            close();
            return false;
        }
    }

    // Prefix masks activate the requested channel count in each direction.
    juce::BigInteger input_mask;
    input_mask.setRange(0, std::max(1, params.capture_channels), true);
    juce::BigInteger output_mask;
    output_mask.setRange(0, std::max(1, params.render_channels), true);

    // The requested rate/buffer pass through unchanged: 0 selects the device's
    // combined default, which JUCE resolves from the endpoints' shared format.
    // No manual rate resolution and no buffer floor — exclusive buffer equality
    // is enforced by JUCE inside open() and reported as a non-empty error.
    const double rate_wish =
        params.sample_rate <= 0.0 && params.preferred_sample_rate > 0.0 &&
                offers_rate(*device_, params.preferred_sample_rate)
            ? params.preferred_sample_rate
            : params.sample_rate;
    const int buffer_wish =
        params.buffer_size <= 0 && params.preferred_buffer_size > 0 &&
                offers_buffer(*device_, params.preferred_buffer_size)
            ? params.preferred_buffer_size
            : params.buffer_size;
    // Listed but refused: give up one preference at a time and end with the
    // plain request, rather than fail every recovery attempt.
    const std::pair<double, int> attempts[] = {
        {rate_wish, buffer_wish},
        {rate_wish, params.buffer_size},
        {params.sample_rate, buffer_wish},
        {params.sample_rate, params.buffer_size}};
    std::string open_error;
    bool responded = false;
    for (const auto* attempt = std::begin(attempts);
         attempt != std::end(attempts); ++attempt) {
        if (std::find(std::begin(attempts), attempt, *attempt) != attempt) {
            continue;
        }
        if (attempt != std::begin(attempts)) {
            dbg_logf("split endpoint duplex open: preferred format refused (%s), "
                     "trying sr=%.1f bs=%d",
                     open_error.c_str(), attempt->first, attempt->second);
            seh_close_device(device_.get());
            open_error.clear();
        }
        responded = seh_open_device(device_.get(), &input_mask, &output_mask,
                                    attempt->first, attempt->second, &open_error);
        // A driver that faulted is not called again.
        if (!responded || open_error.empty()) break;
    }
    if (!responded || !open_error.empty()) {
        if (independent_device_ != nullptr) {
            // Already names the failed side.
            last_error_ = juce::String(open_error);
            route_format_rejected_ = independent_device_->format_rejected();
        } else {
            last_error_ =
                "duplex device open failed: " + juce::String(open_error);
        }
        close();
        return false;
    }

    const double rate = device_->getCurrentSampleRate();
    const int block = device_->getCurrentBufferSizeSamples();
    const int active_in =
        device_->getActiveInputChannels().countNumberOfSetBits();
    const int active_out =
        device_->getActiveOutputChannels().countNumberOfSetBits();
    if (!device_->isOpen() || rate <= 0.0 || block <= 0 || active_in <= 0 ||
        active_out <= 0) {
        last_error_ = "duplex device reported an invalid format";
        close();
        return false;
    }

    is_open_ = true;
    dbg_logf("split endpoint duplex open: sr=%.1f bs=%d in=%d out=%d", rate,
             block, active_in, active_out);
    return true;
}

bool SplitDuplexSession::start() {
    if (device_ == nullptr) {
        last_error_ = "duplex device is not open";
        return false;
    }
    // SEH-guarded: the empirical cadence probe multiplies driver start calls,
    // so a structured fault inside start() must yield an open failure rather
    // than terminate PatchTray. A faulted start leaves the session fully
    // closed — the driver state is unknown and the caller must not retry on
    // this session.
    if (!seh_start_device(device_.get(), &status_callback_)) {
        last_error_ = "duplex device faulted during start";
        close();
        return false;
    }
    if (!device_->isPlaying()) {
        last_error_ = independent_device_ != nullptr
                          ? device_->getLastError()
                          : juce::String("duplex device did not start");
        return false;
    }
    is_started_ = true;
    return true;
}

void SplitDuplexSession::close() noexcept {
    if (device_ != nullptr) {
        if (is_started_) {
            // SEH-guarded stop (catches structured driver faults the former
            // catch(...) could not see under /EHsc); a fault here still falls
            // through to the guarded close so the device handle is released.
            seh_stop_device(device_.get());
        }
        seh_close_device(device_.get());
        independent_device_ = nullptr;
        device_.reset();
    }
    is_open_ = false;
    is_started_ = false;
}

bool SplitDuplexSession::awaiting_input() const noexcept {
    return independent_device_ != nullptr &&
           route_stats_.prime_count.load(std::memory_order_acquire) == 0;
}

bool SplitDuplexSession::is_playing() const noexcept {
    return is_started_ && device_ != nullptr && device_->isPlaying();
}

double SplitDuplexSession::sample_rate() const noexcept {
    return device_ != nullptr ? device_->getCurrentSampleRate() : 0.0;
}

int SplitDuplexSession::block_frames() const noexcept {
    return device_ != nullptr ? device_->getCurrentBufferSizeSamples() : 0;
}

int SplitDuplexSession::input_latency_samples() const noexcept {
    return device_ != nullptr ? device_->getInputLatencyInSamples() : 0;
}

int SplitDuplexSession::output_latency_samples() const noexcept {
    return device_ != nullptr ? device_->getOutputLatencyInSamples() : 0;
}

int SplitDuplexSession::device_xrun_count() const noexcept {
    return device_ != nullptr ? device_->getXRunCount() : -1;
}

SplitSessionSample SplitDuplexSession::sample() const noexcept {
    constexpr auto relaxed = std::memory_order_relaxed;
    SplitSessionSample out;
    out.present = true;
    out.open = is_open_;
    out.playing = is_playing();
    if (is_open_) {
        out.device_xruns = published_xruns_.load(relaxed);
        out.input_latency = published_input_latency_.load(relaxed);
        out.output_latency = published_output_latency_.load(relaxed);
    }
    if (independent_device_ == nullptr) return out;

    auto& route = out.route;
    route.active = true;
    route.running = route_stats_.running.load(relaxed);
    route.capture_rate = route_stats_.capture_rate_hz.load(relaxed);
    route.render_rate = route_stats_.render_rate_hz.load(relaxed);
    route.capture_block = route_stats_.capture_block_frames.load(relaxed);
    route.render_block = route_stats_.render_block_frames.load(relaxed);
    route.fill = route_stats_.fill_frames.load(relaxed);
    route.target = route_stats_.target_frames.load(relaxed);
    route.correction_ppm = route_stats_.correction_ppm.load(relaxed);
    route.primes = route_stats_.prime_count.load(relaxed);
    route.underruns = route_stats_.underrun_count.load(relaxed);
    route.overflows = route_stats_.overflow_count.load(relaxed);
    route.recenters = route_stats_.recenter_count.load(relaxed);
    route.capture_restarts = route_stats_.capture_restart_count.load(relaxed);
    return out;
}

juce::BigInteger SplitDuplexSession::active_input_channels() const noexcept {
    return device_ != nullptr ? device_->getActiveInputChannels()
                              : juce::BigInteger{};
}

juce::BigInteger SplitDuplexSession::active_output_channels() const noexcept {
    return device_ != nullptr ? device_->getActiveOutputChannels()
                              : juce::BigInteger{};
}

}  // namespace patchtray
