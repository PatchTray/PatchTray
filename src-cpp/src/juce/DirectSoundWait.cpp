#include "DirectSoundWait.h"

#include <mmsystem.h>
#include <initguid.h>
#include <dsound.h>

namespace patchtray {

void DirectSoundWait::reset() noexcept {
    if (timer_ != nullptr) CloseHandle(timer_);
    if (event_ != nullptr) CloseHandle(event_);
    timer_ = event_ = nullptr;
}

void DirectSoundWait::prepare(int frames, int sample_rate) noexcept {
    reset();
    if (frames != DirectSoundRing::frames || sample_rate <= 0) return;

    event_ = CreateEventW(nullptr, FALSE, FALSE, nullptr);
    timer_ = CreateWaitableTimerExW(nullptr, nullptr, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                                    TIMER_MODIFY_STATE | SYNCHRONIZE);
    // Negative relative time in 100 ns units. Ask for one eighth of a block
    // to cover lost or unsupported notifications. Windows can wake us later.
    retry_.QuadPart = -(10'000'000LL * frames / (8LL * sample_rate));
}

void DirectSoundWait::attach(IUnknown* buffer, int block_bytes, int ring_bytes) noexcept {
    static_assert(notify_flag == DSBCAPS_CTRLPOSITIONNOTIFY);
    if (event_ == nullptr || buffer == nullptr || block_bytes <= 0 || ring_bytes <= 0) return;
    const auto blocks = ring_bytes / block_bytes;
    if (ring_bytes % block_bytes != 0 ||
        (blocks != DirectSoundRing::blocks && blocks != DirectSoundRing::playback_blocks)) return;

    IDirectSoundNotify* notify = nullptr;
    if (FAILED(buffer->QueryInterface(IID_IDirectSoundNotify, reinterpret_cast<void**>(&notify))) ||
        notify == nullptr) return;

    DSBPOSITIONNOTIFY positions[DirectSoundRing::playback_blocks]{};
    for (int i = 0; i < blocks; ++i) {
        positions[i].dwOffset = static_cast<DWORD>((i + 1) * block_bytes - 1);
        positions[i].hEventNotify = event_;
    }
    // Registration is optional. On failure the timer still checks for progress.
    notify->SetNotificationPositions(blocks, positions);
    notify->Release();
}

void DirectSoundWait::wait(bool early) const noexcept {
    HANDLE handles[2];
    DWORD count = 0;
    if (event_ != nullptr) handles[count++] = event_;

    // Request the earliest timer wake for the first two checks at 96 kHz.
    // Windows chooses the actual wake time. Fall back to the normal retry
    // interval for a stalled device, even on a very fine-grained clock.
    auto due = retry_;
    if (early) due.QuadPart = -1;
    if (timer_ != nullptr && SetWaitableTimer(timer_, &due, 0, nullptr, nullptr, FALSE))
        handles[count++] = timer_;

    // A finite wait preserves the driver's shutdown and resync checks. If the
    // platform cannot wait on either handle, keep JUCE's original backoff.
    if (count == 0 || WaitForMultipleObjects(count, handles, FALSE, 1) == WAIT_FAILED)
        Sleep(1);
}

}  // namespace patchtray
