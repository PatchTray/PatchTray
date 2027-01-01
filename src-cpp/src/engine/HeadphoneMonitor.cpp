#include "HeadphoneMonitor.h"

#include "AudioDeviceGuards.h"
#include "Diagnostics.h"
#include "JsonUtils.h"
#include "SafetyLimits.h"

#include <algorithm>
#include <cmath>
#include <cstddef>
#include <thread>
#include <utility>

namespace patchtray {

using engine_detail::dbg_logf;
using engine_detail::seh_close_device;
using engine_detail::seh_create_device;
using engine_detail::seh_open_device;
using engine_detail::seh_start_device;
using engine_detail::seh_stop_device;

namespace {

constexpr double kMinimumGainDb = -60.0;
constexpr double kMaximumGainDb = 0.0;
constexpr std::size_t kMaximumTokenDigits = 20;  // any 64-bit number
constexpr std::size_t kMaximumIdentityBytes = 1'024;

// A stream that has delivered no callback for this long is gone.
constexpr std::uint64_t kStallUs = 2'000'000;
// JUCE restarts a device by itself when its format changes. Allow for that.
constexpr std::uint64_t kRestartGraceUs = 500'000;

constexpr auto kTokenEventInterval = std::chrono::milliseconds(100);
constexpr auto kXrunEventInterval = std::chrono::seconds(5);

bool valid_token(const std::string& token) noexcept {
    return !token.empty() && token.size() <= kMaximumTokenDigits &&
           std::all_of(token.begin(), token.end(),
                       [](char c) { return c >= '0' && c <= '9'; });
}

// An endpoint ID or an ASIO driver name.
bool read_identity(const juce::var& value, std::string& out) {
    if (!value.isString()) return false;
    out = value.toString().toStdString();
    return !out.empty() && out.size() <= kMaximumIdentityBytes;
}

bool read_source_channels(const juce::var& value, std::vector<int>& out) {
    const auto* list = value.getArray();
    if (list == nullptr || list->isEmpty() || list->size() > kHeadphoneChannels) {
        return false;
    }
    for (const auto& item : *list) {
        if (!item.isInt() ||
            !safety_limits::device_channel_index_valid(static_cast<int>(item))) {
            return false;
        }
        out.push_back(static_cast<int>(item));
    }
    return true;
}

bool older_than(std::uint64_t now, std::uint64_t then,
                std::uint64_t limit) noexcept {
    // An audio thread may have stored a newer time than `now`.
    return now > then && now - then > limit;
}

const char* describe_rejection(BridgeConfigResult result) noexcept {
    return result == BridgeConfigResult::buffer_limit
               ? "the main output and headphone buffers exceed the 100 ms limit"
               : "the headphone device uses an unsupported sample rate or "
                 "buffer size";
}

}  // namespace

// --- JSON interface ------------------------------------------------------------------

bool HeadphoneMonitorRequest::same_route(
    const HeadphoneMonitorRequest& other) const noexcept {
    return enabled == other.enabled &&
           output_endpoint_id == other.output_endpoint_id &&
           primary_output_endpoint_id == other.primary_output_endpoint_id &&
           primary_asio_driver == other.primary_asio_driver &&
           source_channels == other.source_channels &&
           safe_buffer == other.safe_buffer;
}

std::string parse_headphone_monitor_request(const std::string& payload,
                                            HeadphoneMonitorRequest& request) {
    request = {};
    const auto parsed = juce::JSON::parse(juce::String::fromUTF8(
        payload.data(), static_cast<int>(payload.size())));
    if (parsed.getDynamicObject() == nullptr) return "expected a JSON object";

    const auto& token = parsed["token"];
    if (token.isString()) request.token = token.toString().toStdString();
    if (!valid_token(request.token)) {
        request.token.clear();
        return "token must be a string of 1 to 20 decimal digits";
    }
    const auto& enabled = parsed["enabled"];
    if (!enabled.isBool()) return "enabled must be true or false";
    if (!static_cast<bool>(enabled)) return {};
    if (parsed.hasProperty("update_only")) {
        const auto& update = parsed["update_only"];
        if (!update.isBool()) return "update_only must be true or false";
        request.update_only = static_cast<bool>(update);
    }

    if (!read_identity(parsed["output_endpoint_id"],
                       request.output_endpoint_id)) {
        return "output_endpoint_id is missing or invalid";
    }
    const bool asio_main = parsed.hasProperty("primary_asio_driver");
    if (asio_main == parsed.hasProperty("primary_output_endpoint_id")) {
        return "exactly one of primary_output_endpoint_id and "
               "primary_asio_driver is required";
    }
    if (asio_main) {
        if (!read_identity(parsed["primary_asio_driver"],
                           request.primary_asio_driver)) {
            return "primary_asio_driver is missing or invalid";
        }
    } else if (!read_identity(parsed["primary_output_endpoint_id"],
                              request.primary_output_endpoint_id)) {
        return "primary_output_endpoint_id is missing or invalid";
    }
    if (!read_source_channels(parsed["source_channels"],
                              request.source_channels)) {
        return "source_channels must be one or two channel numbers";
    }
    const auto& gain = parsed["gain_db"];
    if (!gain.isDouble() && !gain.isInt() && !gain.isInt64()) {
        return "gain_db must be a number";
    }
    request.gain_db = static_cast<double>(gain);
    // Written so that NaN fails too.
    if (!(request.gain_db >= kMinimumGainDb &&
          request.gain_db <= kMaximumGainDb)) {
        return "gain_db must be between -60 and 0";
    }
    const auto& muted = parsed["muted"];
    const auto& safe_buffer = parsed["safe_buffer"];
    if (!muted.isBool() || !safe_buffer.isBool()) {
        return "muted and safe_buffer must be true or false";
    }
    request.muted = static_cast<bool>(muted);
    request.safe_buffer = static_cast<bool>(safe_buffer);
    request.enabled = true;
    return {};
}

std::string headphone_monitor_state_json(const HeadphoneMonitorState& state) {
    const auto text = [](const std::string& value) {
        return juce::String::fromUTF8(value.data(),
                                      static_cast<int>(value.size()));
    };
    auto* object = new juce::DynamicObject();
    const juce::var json(object);
    object->setProperty("status", text(state.status));
    object->setProperty("token", text(state.token));
    object->setProperty("output_endpoint_id", text(state.output_endpoint_id));
    object->setProperty("message", text(state.message));
    object->setProperty("error_code", text(state.error_code));
    object->setProperty("sample_rate", state.sample_rate);
    object->setProperty("buffer_size", state.buffer_size);
    object->setProperty("latency_ms", state.latency_ms);
    object->setProperty("xruns", static_cast<juce::int64>(state.xruns));
    return json_to_string(json);
}

bool headphone_event_due(const HeadphoneMonitorState& sent,
                         const HeadphoneMonitorState& current,
                         std::chrono::steady_clock::duration since_sent) noexcept {
    if (current.status != sent.status || current.message != sent.message ||
        current.error_code != sent.error_code ||
        current.output_endpoint_id != sent.output_endpoint_id ||
        current.sample_rate != sent.sample_rate ||
        current.buffer_size != sent.buffer_size ||
        current.latency_ms != sent.latency_ms) {
        return true;
    }
    if (current.token != sent.token) return since_sent >= kTokenEventInterval;
    return current.xruns != sent.xruns && since_sent >= kXrunEventInterval;
}

// --- Lifecycle (message thread) --------------------------------------------------------

HeadphoneMonitor::HeadphoneMonitor(const HeadphoneMonitorRequest& request,
                                   const std::atomic<std::uint64_t>& stop_epoch,
                                   std::uint64_t epoch)
    : sources_{request.source_channels.front(), request.source_channels.back()},
      source_count_(static_cast<int>(request.source_channels.size())),
      profile_(request.safe_buffer ? BridgeLatencyProfile::safe
                                   : BridgeLatencyProfile::mirror),
      stop_epoch_(stop_epoch),
      epoch_(epoch) {
    set_level(request.gain_db, request.muted);
}

HeadphoneMonitor::~HeadphoneMonitor() { close(); }

std::uint64_t HeadphoneMonitor::now_us() noexcept {
    return static_cast<std::uint64_t>(
        std::chrono::duration_cast<std::chrono::microseconds>(
            std::chrono::steady_clock::now().time_since_epoch())
            .count());
}

bool HeadphoneMonitor::fail(std::string message) {
    last_error_ = std::move(message);
    return false;
}

BridgeFormat HeadphoneMonitor::adopt_device_format() {
    rate_ = device_->getCurrentSampleRate();
    block_ = device_->getCurrentBufferSizeSamples();
    device_channels_ = std::min(
        source_count_, device_->getActiveOutputChannels().countNumberOfSetBits());

    scratch_frames_ = std::clamp(block_, 1, bridge_limits::kMaximumBlock);
    for (std::size_t channel = 0; channel < scratch_.size(); ++channel) {
        scratch_[channel].assign(static_cast<std::size_t>(scratch_frames_), 0.0f);
        scratch_write_[channel] = scratch_[channel].data();
    }
    ramp_frames_ =
        std::isfinite(rate_) && rate_ > 0.0
            ? std::max(1, static_cast<int>(std::lround(rate_ * kRampSeconds)))
            : 1;
    // The newest block is queued only after its callback returns, and JUCE keeps
    // Windows' buffer full, which is a little over two blocks. The reported
    // latency should cover one block and the device, but not that buffer.
    const int one_block = std::max(0, block_);
    drain_frames_ = std::int64_t{3} * one_block +
                    std::max(one_block, device_->getOutputLatencyInSamples());

    BridgeFormat format;
    format.capture_rate = main_rate_;
    format.capture_block = main_block_;
    format.render_rate = rate_;
    format.render_block = block_;
    format.profile = profile_;
    return format;
}

bool HeadphoneMonitor::open(juce::AudioIODeviceType& type,
                            const juce::String& device_name, double main_rate,
                            int main_block) {
    main_rate_ = main_rate;
    main_block_ = main_block;

    // An empty input name selects an output-only device.
    const juce::String none;
    device_.reset(seh_create_device(&type, &device_name, &none));
    if (device_ == nullptr) return fail("the headphone device is unavailable");

    const juce::BigInteger no_inputs;
    juce::BigInteger outputs;
    outputs.setRange(0, source_count_, true);
    std::string error;
    // The device's own format, so that Windows adds no second converter.
    if (!seh_open_device(device_.get(), &no_inputs, &outputs, 0.0, 0, &error)) {
        return fail("the headphone driver failed while opening");
    }
    if (!error.empty()) {
        return fail("the headphone device could not be opened: " + error);
    }
    const auto format = adopt_device_format();
    if (!device_->isOpen() || device_channels_ <= 0) {
        return fail("the headphone device has no usable output channel");
    }
    const auto result = bridge_.prepare(format, source_count_);
    if (result != BridgeConfigResult::ok) {
        return fail(describe_rejection(result));
    }
    dbg_logf("headphone monitor open: main sr=%.1f bs=%d headphones sr=%.1f "
             "bs=%d ch=%d target_ms=%.1f",
             main_rate_, main_block_, rate_, block_, device_channels_,
             bridge_.target_seconds() * 1000.0);
    return true;
}

bool HeadphoneMonitor::start() {
    // Both streams get the full stall time from here to deliver a callback.
    const auto now = now_us();
    last_main_us_.store(now, std::memory_order_relaxed);
    last_headphone_us_.store(now, std::memory_order_relaxed);
    if (!seh_start_device(device_.get(), this) || !device_->isPlaying()) {
        return fail("the headphone device did not start");
    }
    return true;
}

void HeadphoneMonitor::set_level(double gain_db, bool muted) noexcept {
    level_.store(muted ? 0.0f
                       : static_cast<float>(std::pow(10.0, gain_db / 20.0)),
                 std::memory_order_relaxed);
}

void HeadphoneMonitor::begin_stop() noexcept {
    stopping_.store(true, std::memory_order_release);
}

void HeadphoneMonitor::wait_until_silent(
    std::chrono::milliseconds timeout) const noexcept {
    const auto timeout_us =
        static_cast<std::uint64_t>(timeout.count()) * std::uint64_t{1'000};
    const auto start = now_us();
    while (!silent_.load(std::memory_order_acquire)) {
        const auto now = now_us();
        if (now - start >= timeout_us ||
            older_than(now, last_headphone_us_.load(std::memory_order_acquire),
                       timeout_us)) {
            return;
        }
        std::this_thread::sleep_for(std::chrono::milliseconds(1));
    }
}

void HeadphoneMonitor::close() noexcept {
    if (device_ == nullptr) return;
    seh_stop_device(device_.get());
    seh_close_device(device_.get());
}

HeadphoneMonitor::Health HeadphoneMonitor::check(std::uint64_t now) noexcept {
    if (unusable_.load(std::memory_order_acquire)) {
        return Health::headphones_unusable;
    }
    if (main_stopped_.load(std::memory_order_acquire) ||
        older_than(now, last_main_us_.load(std::memory_order_acquire), kStallUs)) {
        return Health::main_lost;
    }
    if (device_ == nullptr || device_error_.load(std::memory_order_acquire) ||
        older_than(now, last_headphone_us_.load(std::memory_order_acquire),
                   kStallUs)) {
        return Health::headphones_lost;
    }
    if (device_->isPlaying()) {
        not_playing_since_ = 0;
        return Health::running;
    }
    if (not_playing_since_ == 0) not_playing_since_ = std::max<std::uint64_t>(now, 1);
    return older_than(now, not_playing_since_, kRestartGraceUs)
               ? Health::headphones_lost
               : Health::running;
}

void HeadphoneMonitor::describe(HeadphoneMonitorState& state) const {
    state.sample_rate = static_cast<int>(std::lround(rate_));
    state.buffer_size = block_;
    const double device_seconds =
        rate_ > 0.0 ? std::max(0, device_->getOutputLatencyInSamples()) / rate_
                    : 0.0;
    // One decimal is already more precise than the estimate.
    state.latency_ms =
        std::round((bridge_.target_seconds() + device_seconds) * 10'000.0) / 10.0;
    state.xruns = xruns();
}

// --- Main audio thread -------------------------------------------------------------------

void HeadphoneMonitor::on_block(const float* const* outputs, const int* channels,
                                int channel_count, int frames) noexcept {
    // A restarted stream may run at another rate. This run cannot follow it.
    if (main_stopped_.load(std::memory_order_acquire)) return;
    std::array<const float*, kHeadphoneChannels> selected{};
    for (int source = 0; source < source_count_; ++source) {
        const auto index = static_cast<std::size_t>(source);
        const int* end = channels + channel_count;
        const int* found = std::find(channels, end, sources_[index]);
        if (found != end) selected[index] = outputs[found - channels];
    }
    const auto now = now_us();
    bridge_.push(selected.data(), source_count_, frames, now);
    last_main_us_.store(now, std::memory_order_release);
}

void HeadphoneMonitor::on_silent_block(int frames) noexcept {
    // Keeps the two clocks locked, so that the sound returns without a gap.
    if (main_stopped_.load(std::memory_order_acquire)) return;
    const auto now = now_us();
    bridge_.push(nullptr, 0, frames, now);
    last_main_us_.store(now, std::memory_order_release);
}

void HeadphoneMonitor::on_stream_stopped() noexcept {
    main_stopped_.store(true, std::memory_order_release);
}

// --- Headphone device ----------------------------------------------------------------------

bool HeadphoneMonitor::stopping() const noexcept {
    return stopping_.load(std::memory_order_acquire) ||
           main_stopped_.load(std::memory_order_acquire) ||
           stop_epoch_.load(std::memory_order_acquire) != epoch_;
}

void HeadphoneMonitor::audioDeviceAboutToStart(juce::AudioIODevice*) {
    if (!std::exchange(started_before_, true)) return;
    // JUCE reopened the endpoint in place, normally at a new default format. The
    // headphone callback is stopped here, and this is the message thread.
    const auto format = adopt_device_format();
    const auto result = bridge_.reconfigure(format);
    const bool usable = result == BridgeConfigResult::ok && device_channels_ > 0;
    unusable_.store(!usable, std::memory_order_release);
    last_headphone_us_.store(now_us(), std::memory_order_release);
    dbg_logf("headphone monitor format: sr=%.1f bs=%d ch=%d usable=%d", rate_,
             block_, device_channels_, usable ? 1 : 0);
}

// check() sees the stop through isPlaying(), which also covers a silent death.
void HeadphoneMonitor::audioDeviceStopped() {}

void HeadphoneMonitor::audioDeviceError(const juce::String&) {
    device_error_.store(true, std::memory_order_release);
}

void HeadphoneMonitor::audioDeviceIOCallbackWithContext(
    const float* const*, int, float* const* output, int output_channels,
    int frames, const juce::AudioIODeviceCallbackContext&) {
    const juce::ScopedNoDenormals no_denormals;
    const auto now = now_us();
    const bool usable = !unusable_.load(std::memory_order_acquire);

    const float target = !usable || stopping()
                             ? 0.0f
                             : level_.load(std::memory_order_relaxed);
    if (target != ramp_target_) {
        ramp_target_ = target;
        ramp_left_ = ramp_frames_;
        ramp_step_ = (target - gain_) / static_cast<float>(ramp_frames_);
    }

    for (int done = 0; done < frames;) {
        const int count = std::min(frames - done, scratch_frames_);
        if (usable) bridge_.pull(scratch_write_.data(), count, now);
        for (int frame = 0; frame < count; ++frame) {
            if (ramp_left_ > 0) {
                gain_ = --ramp_left_ == 0 ? ramp_target_ : gain_ + ramp_step_;
            }
            silent_frames_ = gain_ == 0.0f ? silent_frames_ + 1 : 0;
            for (int channel = 0; channel < output_channels; ++channel) {
                if (output[channel] == nullptr) continue;
                const float sample =
                    usable && channel < source_count_
                        ? scratch_[static_cast<std::size_t>(channel)]
                                  [static_cast<std::size_t>(frame)]
                        : 0.0f;
                // A broken plug-in can output NaN or infinity. Neither belongs
                // in a headphone.
                output[channel][done + frame] =
                    std::isfinite(sample) ? sample * gain_ : 0.0f;
            }
        }
        done += count;
    }
    silent_.store(silent_frames_ >= drain_frames_, std::memory_order_release);
    last_headphone_us_.store(now, std::memory_order_release);
}

}  // namespace patchtray
