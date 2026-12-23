#include "IndependentDuplexDevice.h"

#include "AudioDeviceGuards.h"
#include "Diagnostics.h"

#include <algorithm>
#include <cmath>
#include <cstring>
#include <string>
#include <utility>

namespace patchtray {

#if defined(_WIN32)
// Defined only in the patched copy of JUCE's audio module. Without that patch
// the capture endpoint gains hidden delay after every stall, so do not link.
extern const int kJuceWasapiPatch;
#else
static constexpr int kJuceWasapiPatch = 0;
#endif

using engine_detail::dbg_logf;
using engine_detail::seh_close_device;
using engine_detail::seh_create_device;
using engine_detail::seh_open_device;
using engine_detail::seh_start_device;
using engine_detail::seh_stop_device;

namespace {

// Monotonic microseconds. One performance-counter read; safe on audio threads.
std::uint64_t now_us() noexcept {
    return static_cast<std::uint64_t>(
        juce::Time::highResolutionTicksToSeconds(
            juce::Time::getHighResolutionTicks()) * 1.0e6);
}

std::uint32_t now_ms() noexcept {
    return static_cast<std::uint32_t>(now_us() / 1'000);
}

void clear_channels(float* const* channels, int count, int frames) noexcept {
    if (channels == nullptr || frames <= 0) return;
    for (int channel = 0; channel < count; ++channel) {
        if (channels[channel] != nullptr) {
            std::memset(channels[channel], 0,
                        static_cast<std::size_t>(frames) * sizeof(float));
        }
    }
}

const char* describe(BridgeConfigResult result) noexcept {
    switch (result) {
        case BridgeConfigResult::ok: return "ok";
        case BridgeConfigResult::unsupported_format:
            return "a device uses an unsupported sample rate or buffer size";
        case BridgeConfigResult::buffer_limit:
            return "the devices' buffers exceed the 100 ms route limit";
        case BridgeConfigResult::capacity_exceeded:
            return "the new device format needs a full reopen";
    }
    return "unknown";
}

}  // namespace

// --- Construction ----------------------------------------------------------------

std::unique_ptr<IndependentDuplexDevice> IndependentDuplexDevice::create(
    juce::AudioIODeviceType& type, const juce::String& capture_name,
    const juce::String& render_name, BridgeLatencyProfile profile,
    IndependentRouteStats& stats, juce::String& error) {
    // An empty name selects a one-directional JUCE device.
    const juce::String none;
    std::unique_ptr<juce::AudioIODevice> render(
        seh_create_device(&type, &render_name, &none));
    if (render == nullptr) {
        error = "output device creation failed";
        return nullptr;
    }
    std::unique_ptr<juce::AudioIODevice> capture(
        seh_create_device(&type, &none, &capture_name));
    if (capture == nullptr) {
        error = "input device creation failed";
        return nullptr;
    }
    return std::unique_ptr<IndependentDuplexDevice>(new IndependentDuplexDevice(
        std::move(capture), std::move(render), profile, stats));
}

IndependentDuplexDevice::IndependentDuplexDevice(
    std::unique_ptr<juce::AudioIODevice> capture,
    std::unique_ptr<juce::AudioIODevice> render, BridgeLatencyProfile profile,
    IndependentRouteStats& stats)
    : juce::AudioIODevice(capture->getName() + " + " + render->getName(),
                          render->getTypeName()),
      profile_(profile),
      stats_(stats),
      bridge_(stats),
      capture_(std::move(capture)),
      render_(std::move(render)) {}

IndependentDuplexDevice::~IndependentDuplexDevice() { close(); }

// --- Lifecycle (message thread) -----------------------------------------------------

BridgeFormat IndependentDuplexDevice::current_format() const {
    BridgeFormat format;
    format.capture_rate = capture_->getCurrentSampleRate();
    format.capture_block = capture_->getCurrentBufferSizeSamples();
    format.render_rate = render_->getCurrentSampleRate();
    format.render_block = render_->getCurrentBufferSizeSamples();
    format.profile = profile_;
    return format;
}

bool IndependentDuplexDevice::open_endpoint(juce::AudioIODevice& device,
                                            bool is_input,
                                            const juce::BigInteger& channels,
                                            double sample_rate,
                                            int buffer_size) {
    const char* role = is_input ? "input" : "output";
    const juce::BigInteger none;
    std::string error;
    if (!seh_open_device(&device, is_input ? &channels : &none,
                         is_input ? &none : &channels, sample_rate, buffer_size,
                         &error) ||
        !error.empty()) {
        last_error_ = juce::String(role) + " device open failed: " +
                      juce::String(error);
        return false;
    }
    const auto active = is_input ? device.getActiveInputChannels()
                                 : device.getActiveOutputChannels();
    if (!device.isOpen() || device.getCurrentSampleRate() <= 0.0 ||
        device.getCurrentBufferSizeSamples() <= 0 ||
        active.countNumberOfSetBits() <= 0) {
        last_error_ =
            juce::String(role) + " device reported an invalid format";
        return false;
    }
    return true;
}

juce::String IndependentDuplexDevice::open(
    const juce::BigInteger& input_channels,
    const juce::BigInteger& output_channels, double sample_rate,
    int buffer_size) {
    close();
    last_error_.clear();
    format_rejected_ = false;
    capture_ran_ = false;
    render_ran_ = false;
    faulted_.store(false, std::memory_order_release);
    stats_.reset();

    // The requested format belongs to the render side. Capture opens at its
    // native format so Windows never adds a second, unobservable converter.
    if (!open_endpoint(*render_, false, output_channels, sample_rate,
                       buffer_size) ||
        !open_endpoint(*capture_, true, input_channels, 0.0, 0)) {
        close();
        return last_error_;
    }

    const auto format = current_format();
    const auto result = bridge_.prepare(
        format, capture_->getActiveInputChannels().countNumberOfSetBits());
    if (result != BridgeConfigResult::ok) {
        format_rejected_ = true;
        last_error_ = juce::String("input and output cannot be combined: ") +
                      describe(result);
        close();
        return last_error_;
    }
    allocate_input(format.render_block);
    capture_xruns_.store(capture_->getXRunCount(), std::memory_order_relaxed);
    publish_input_latency();
    open_ = true;
    dbg_logf("independent route open: capture sr=%.1f bs=%d render sr=%.1f "
             "bs=%d in=%d target_ms=%.1f juce_patch=%d",
             format.capture_rate, format.capture_block, format.render_rate,
             format.render_block, bridge_.channels(),
             bridge_.target_seconds() * 1000.0, kJuceWasapiPatch);
    return {};
}

void IndependentDuplexDevice::allocate_input(int frames) {
    const auto channels = static_cast<std::size_t>(bridge_.channels());
    input_.assign(channels,
                  std::vector<float>(static_cast<std::size_t>(frames), 0.0f));
    input_write_.resize(channels);
    input_read_.resize(channels);
    input_silent_.assign(channels, nullptr);
    for (std::size_t channel = 0; channel < channels; ++channel) {
        input_write_[channel] = input_[channel].data();
        input_read_[channel] = input_[channel].data();
    }
    input_frames_ = frames;
}

void IndependentDuplexDevice::refresh_format() {
    const auto format = current_format();
    // A changed channel count invalidates the compiled graph layout, so it
    // needs the full reopen path as well.
    const bool channels_match =
        capture_->getActiveInputChannels().countNumberOfSetBits() ==
        bridge_.channels();
    const auto result = channels_match ? bridge_.reconfigure(format)
                                       : BridgeConfigResult::capacity_exceeded;
    if (result != BridgeConfigResult::ok) {
        faulted_.store(true, std::memory_order_release);
    }
    publish_input_latency();
    dbg_logf("independent route format: capture sr=%.1f bs=%d render sr=%.1f "
             "bs=%d result=%s",
             format.capture_rate, format.capture_block, format.render_rate,
             format.render_block, describe(result));
}

void IndependentDuplexDevice::start(juce::AudioIODeviceCallback* callback) {
    if (!open_ || callback == nullptr ||
        started_.load(std::memory_order_acquire)) {
        return;
    }
    engine_callback_ = callback;
    stats_.last_capture_ms.store(now_ms(), std::memory_order_relaxed);

    // Capture first, so the bridge is already filling when rendering starts.
    if (!seh_start_device(capture_.get(), &capture_callback_) ||
        !capture_->isPlaying()) {
        last_error_ = "input device did not start";
        stop();
        return;
    }
    if (!seh_start_device(render_.get(), &render_callback_) ||
        !render_->isPlaying()) {
        last_error_ = "output device did not start";
        stop();
        return;
    }
    started_.store(true, std::memory_order_release);
}

void IndependentDuplexDevice::stop() {
    started_.store(false, std::memory_order_release);
    // Render first: it is the only thread that runs the engine callback, and
    // stopping it delivers audioDeviceStopped() exactly once.
    seh_stop_device(render_.get());
    seh_stop_device(capture_.get());
}

void IndependentDuplexDevice::close() {
    stop();
    seh_close_device(render_.get());
    seh_close_device(capture_.get());
    open_ = false;
}

bool IndependentDuplexDevice::isOpen() {
    return open_ && render_->isOpen();
}

bool IndependentDuplexDevice::isPlaying() {
    if (!started_.load(std::memory_order_acquire) ||
        faulted_.load(std::memory_order_acquire) || !render_->isPlaying()) {
        return false;
    }
    // Load the timestamp first so a concurrent capture callback cannot make it
    // newer than the clock sample.
    const auto last = stats_.last_capture_ms.load(std::memory_order_acquire);
    return now_ms() - last < kCaptureTimeoutMs;
}

// --- Properties ------------------------------------------------------------------------

juce::StringArray IndependentDuplexDevice::getOutputChannelNames() {
    return render_->getOutputChannelNames();
}

juce::StringArray IndependentDuplexDevice::getInputChannelNames() {
    return capture_->getInputChannelNames();
}

juce::Array<double> IndependentDuplexDevice::getAvailableSampleRates() {
    return render_->getAvailableSampleRates();
}

juce::Array<int> IndependentDuplexDevice::getAvailableBufferSizes() {
    return render_->getAvailableBufferSizes();
}

int IndependentDuplexDevice::getDefaultBufferSize() {
    return render_->getDefaultBufferSize();
}

int IndependentDuplexDevice::getCurrentBufferSizeSamples() {
    return render_->getCurrentBufferSizeSamples();
}

double IndependentDuplexDevice::getCurrentSampleRate() {
    return render_->getCurrentSampleRate();
}

int IndependentDuplexDevice::getCurrentBitDepth() {
    return render_->getCurrentBitDepth();
}

juce::BigInteger IndependentDuplexDevice::getActiveOutputChannels() const {
    return render_->getActiveOutputChannels();
}

juce::BigInteger IndependentDuplexDevice::getActiveInputChannels() const {
    return capture_->getActiveInputChannels();
}

int IndependentDuplexDevice::getOutputLatencyInSamples() {
    return render_->getOutputLatencyInSamples();
}

int IndependentDuplexDevice::getInputLatencyInSamples() {
    return input_latency_.load(std::memory_order_relaxed);
}

void IndependentDuplexDevice::publish_input_latency() {
    const double capture_rate = capture_->getCurrentSampleRate();
    int latency = 0;
    if (capture_rate > 0.0) {
        // JUCE's figure includes one capture block, and so does the bridge
        // target.
        const int hardware =
            std::max(0, capture_->getInputLatencyInSamples() -
                            capture_->getCurrentBufferSizeSamples());
        const double seconds = static_cast<double>(hardware) / capture_rate +
                               bridge_.target_seconds();
        latency = static_cast<int>(
            std::lround(seconds * render_->getCurrentSampleRate()));
    }
    input_latency_.store(latency, std::memory_order_relaxed);
}

int IndependentDuplexDevice::getXRunCount() const noexcept {
    // JUCE counts WASAPI discontinuities on the capture client only.
    return capture_xruns_.load(std::memory_order_relaxed);
}

// --- Capture endpoint callback ------------------------------------------------------------

void IndependentDuplexDevice::CaptureCallback::audioDeviceAboutToStart(
    juce::AudioIODevice*) {
    if (!std::exchange(owner_.capture_ran_, true)) return;
    // JUCE restarted the endpoint itself, normally at a new default format.
    owner_.stats_.capture_restart_count.fetch_add(1, std::memory_order_relaxed);
    owner_.refresh_format();
}

void IndependentDuplexDevice::CaptureCallback::audioDeviceError(
    const juce::String& message) {
    owner_.engine_callback_->audioDeviceError(message);
}

void IndependentDuplexDevice::CaptureCallback::audioDeviceIOCallbackWithContext(
    const float* const* input, int input_channels, float* const* output,
    int output_channels, int frames, const juce::AudioIODeviceCallbackContext&) {
    clear_channels(output, output_channels, frames);
    const auto now = now_us();
    owner_.bridge_.push(input, input_channels, frames, now);
    owner_.capture_xruns_.store(owner_.capture_->getXRunCount(),
                                std::memory_order_relaxed);
    owner_.stats_.capture_callback_count.fetch_add(1, std::memory_order_relaxed);
    owner_.stats_.last_capture_ms.store(static_cast<std::uint32_t>(now / 1'000),
                                        std::memory_order_release);
}

// --- Render endpoint callback --------------------------------------------------------------

void IndependentDuplexDevice::RenderCallback::audioDeviceAboutToStart(
    juce::AudioIODevice*) {
    if (std::exchange(owner_.render_ran_, true)) {
        owner_.refresh_format();
        // The render callback is stopped here, so its buffers can be replaced.
        owner_.allocate_input(
            std::max(1, owner_.render_->getCurrentBufferSizeSamples()));
    }
    owner_.engine_callback_->audioDeviceAboutToStart(&owner_);
}

void IndependentDuplexDevice::RenderCallback::audioDeviceStopped() {
    owner_.engine_callback_->audioDeviceStopped();
}

void IndependentDuplexDevice::RenderCallback::audioDeviceError(
    const juce::String& message) {
    owner_.engine_callback_->audioDeviceError(message);
}

void IndependentDuplexDevice::RenderCallback::audioDeviceIOCallbackWithContext(
    const float* const*, int, float* const* output, int output_channels,
    int frames, const juce::AudioIODeviceCallbackContext& context) {
    const juce::ScopedNoDenormals no_denormals;
    // JUCE keeps the block size fixed between starts. If a driver ever exceeds
    // it, the engine receives no input for that block instead of an overrun.
    const bool usable = frames <= owner_.input_frames_ &&
                        !owner_.faulted_.load(std::memory_order_acquire);
    if (usable) {
        owner_.bridge_.pull(owner_.input_write_.data(), frames, now_us());
    }
    owner_.engine_callback_->audioDeviceIOCallbackWithContext(
        usable ? owner_.input_read_.data() : owner_.input_silent_.data(),
        owner_.bridge_.channels(), output, output_channels, frames, context);
}

}  // namespace patchtray
