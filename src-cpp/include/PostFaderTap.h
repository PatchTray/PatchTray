#pragma once

namespace patchtray {

// Receives a copy of the finished main output: after the graph, the fade-in, and
// the output gain. Every method runs on an audio or device thread and must not
// lock, allocate, wait, log, or throw.
class PostFaderTap {
public:
    // outputs[i] is the device channel channels[i] and is valid only during the
    // call. A channel that is not listed is not open.
    virtual void on_block(const float* const* outputs, const int* channels,
                          int channel_count, int frames) noexcept = 0;
    // The main output was muted for this block.
    virtual void on_silent_block(int frames) noexcept = 0;
    // The main stream has stopped. If it starts again, its format may differ.
    virtual void on_stream_stopped() noexcept = 0;

protected:
    ~PostFaderTap() = default;
};

}  // namespace patchtray
