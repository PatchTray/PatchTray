#pragma once

// The DirectSound service thread waits here before it takes JUCE's callback
// lock. No device or timer operation belongs in the graph or in a plug-in.
#include "DirectSoundRing.h"
#include <atomic>
#include <windows.h>
#include <unknwn.h>

namespace patchtray {

class DirectSoundWait final {
public:
    DirectSoundWait() = default;
    ~DirectSoundWait() { reset(); }
    DirectSoundWait(const DirectSoundWait&) = delete;
    DirectSoundWait& operator=(const DirectSoundWait&) = delete;

    // Stop the worker and release its buffers before resetting the handles.
    void prepare(int frames, int sample_rate) noexcept;
    void reset() noexcept;

    // JUCE declares its own subset of DirectSound in juce_DirectSound_windows.cpp.
    // Keep its descriptor type in that translation unit. Only a secondary playback
    // buffer needs the extra flag. A driver may reject it at creation time.
    template <class Device, class Descriptor, class Buffer>
    HRESULT create_playback(Device* device, Descriptor desc, Buffer** out) const noexcept {
        if (event_ != nullptr) {
            auto with_notify = desc;
            with_notify.dwFlags |= notify_flag;
            const auto hr = device->CreateSoundBuffer(&with_notify, out, nullptr);
            if (SUCCEEDED(hr)) return hr;
        }
        return device->CreateSoundBuffer(&desc, out, nullptr);
    }

    // With duplex audio a short scheduling pause can release several
    // microphone blocks together. A large play-to-write gap can leave too
    // few writable slots for that batch. More storage is not a prefill.
    template <class Device, class Descriptor, class Buffer>
    HRESULT create_output(Device* device, Descriptor desc, Buffer** out, int& ring_bytes,
                          int frames, bool duplex) const noexcept {
        if (duplex && frames == DirectSoundRing::frames) {
            auto larger = desc;
            larger.dwBufferBytes = (desc.dwBufferBytes / DirectSoundRing::blocks)
                                   * DirectSoundRing::playback_blocks;
            const auto hr = create_playback(device, larger, out);
            if (SUCCEEDED(hr)) {
                ring_bytes = static_cast<int>(larger.dwBufferBytes);
                return hr;
            }
        }
        return create_playback(device, desc, out);
    }

    // Register while stopped. A notification is only a hint to recheck the
    // cursors. Both directions, and all positions, can share one auto-reset event.
    void attach(IUnknown* buffer, int block_bytes, int ring_bytes) noexcept;
    // The stock loop polls three times before sleeping. With a wake source
    // one failed cursor check is enough. Always check again after the wait.
    int polls_before_wait() const noexcept { return event_ || timer_ ? 1 : 3; }
    // At 96 kHz the ring allows at most two early retries per block.
    void wait(bool early = false) const noexcept;

private:
    static constexpr DWORD notify_flag = 0x100; // DSBCAPS_CTRLPOSITIONNOTIFY
    HANDLE event_ = nullptr;
    HANDLE timer_ = nullptr;
    LARGE_INTEGER retry_{};
};

}  // namespace patchtray
