#pragma once

#include <atomic>
#include <cstdint>
#include <cstring>

namespace patchtray {

// Only the 64-sample DirectSound worker uses this loop. A modulo cursor
// cannot tell how many times the device has passed the same position.
class DirectSoundRing final {
public:
    static constexpr int frames = 64;
    static constexpr int blocks = 16;
    // A 64 KiB playback ring covers the observed 130 ms scheduling gap
    // at 96 kHz. Keep the capture timeout and the queue limit at 16 blocks.
    static constexpr int playback_blocks = 16 * blocks;
    static constexpr unsigned block_bytes = frames * sizeof(int);
    // Leave room for the driver's protected region and queued results.
    // Refresh every 16 slots, leaving at least 208 silent slots (139 ms
    // at 96 kHz) when the device provides the entire writable span.
    static constexpr int clear_blocks = playback_blocks - 2 * blocks;

    DirectSoundRing(int sample_rate, std::int64_t frequency, std::atomic<int>* reported_lead = nullptr) noexcept
        : at_96k_(sample_rate == 96000), reported_lead_(reported_lead),
          startup_(at_96k_ ? Startup::silence : Startup::done),
          duration_(sample_rate > 0 ? (frequency * frames * blocks + sample_rate - 1) / sample_rate : 0) {}

    void underrun() noexcept {
        xrun_ = true;
        until_clear_ = 0;
        report(0);
    }

    // The device sends silence before the first graph result, both at open
    // and after a full-ring interruption. Only that first result may get
    // an extra block, and only if both blocks fit beyond the write cursor.
    unsigned startup_lead(unsigned write, unsigned offset, unsigned bytes, unsigned block,
                          unsigned available) const noexcept {
        if (startup_ != Startup::first_result || block == 0 || available / 2 < block ||
            available > bytes || write >= bytes || offset >= bytes) return 0;
        return distance(write, offset, bytes) < block ? block : 0;
    }

    // A looping buffer can replay old speech if the worker is descheduled.
    // Periodically clear unused space in the same DirectSound lock. Reuse
    // this silence for the next capture lap of writes. The cleared space
    // remains writable, and never counts toward the queue or its latency.
    unsigned silence_tail(unsigned bytes, unsigned block, unsigned available, unsigned lead) const noexcept {
        if (!padding_ || block != block_bytes || bytes != playback_blocks * block ||
            available > bytes || available < block + lead || until_clear_ >= block + lead) return 0;
        const auto room = available - block - lead;
        return room < clear_blocks * block ? room : clear_blocks * block;
    }

    // Retain the original pointers and lengths for Unlock. Only the returned
    // one-block view is passed to JUCE's interleaved PCM conversion.
    template <class Size>
    static bool audio_span(int*& first, Size& bytes1, int*& second, Size& bytes2,
                           unsigned lead, unsigned tail) noexcept {
        constexpr unsigned pair = sizeof(int); // two interleaved 16-bit samples
        constexpr unsigned block = frames * pair;
        const auto length = lead + block + tail;
        if ((lead && lead != block) || tail > clear_blocks * block || tail % pair ||
            !first || !bytes1 || bytes1 > length || bytes1 % pair ||
            bytes2 != length - bytes1 || (bytes2 && !second)) return false;

        if (lead || tail) {
            std::memset(first, 0, bytes1);
            if (bytes2) std::memset(second, 0, bytes2);
        }
        const auto head = bytes1 < lead ? static_cast<unsigned>(bytes1) : lead;
        first += head / pair;
        bytes1 -= head;
        if (lead > head) second += (lead - head) / pair;
        if (bytes1 > block) bytes1 = block;
        bytes2 = block - bytes1;
        return true;
    }

    // A driver may create a bigger ring but refuse the combined lock.
    // Retry at the next cursor check with an ordinary one-block write.
    void write_failed(unsigned lead, unsigned tail) noexcept {
        if (tail) padding_ = false;
        if (lead) restored();
    }

    void written(unsigned lead, unsigned tail) noexcept {
        const auto advance = block_bytes + lead;
        if (tail) {
            // A long driver lead can truncate the silent region. Refresh
            // sooner in that case, still spacing out the larger writes.
            const auto interval = tail < clear_blocks * block_bytes ? blocks / 2 : blocks;
            until_clear_ = (interval - 1) * block_bytes;
        } else {
            until_clear_ = until_clear_ > advance ? until_clear_ - advance : 0;
        }
        if (lead) report(frames);
    }

    void restored() noexcept {
        startup_ = Startup::done;
        until_clear_ = 0;
        report(0);
    }

    // Compare to the last committed write. A failed lock must not consume
    // proof that playback advanced. Always recheck both cursors on retry.
    template <class Position>
    bool prepare_playback(Position play, Position write, Position& offset, Position last,
                          unsigned bytes) noexcept {
        if (play >= bytes || write >= bytes || offset >= bytes) return false;
        if (recovering_ && play == last) return false;
        if (play == write && bytes == playback_blocks * block_bytes) {
            // With coincident cursors, keep one block clear of the play
            // head. A full physical lap is impossible with the queue cap.
            const auto queued = distance(play, offset, bytes);
            if (recovering_ || queued == 0 || queued > blocks * block_bytes) {
                if (play == last) return false;
                if (!recovering_ && last < bytes && last != offset) underrun();
                offset = (play + block_bytes) % bytes;
            }
        } else if (recovering_) {
            if (write != play) offset = write;
        } else if (last < bytes && last != offset && play != write &&
                   distance(last, play, bytes) >= distance(last, offset, bytes)) {
            // Playback reached the end of the queued audio. Looking only at
            // the new cursors would misread an empty ring as a full one and
            // leave capture permanently behind. Start at the safe write head.
            offset = write;
            underrun();
        }
        return true;
    }

    // Limit queued audio independently of the size of the physical ring.
    // The extra storage accommodates the driver's protected span, never an
    // additional lap of user audio. JUCE already checks the free space.
    static bool can_queue(unsigned write, unsigned offset, unsigned bytes, unsigned block) noexcept {
        if (block == 0 || write >= bytes || offset >= bytes) return false;
        return bytes <= blocks * block || distance(write, offset, bytes) <= (blocks - 1) * block;
    }

    // The span from the safe read cursor through the capture head is
    // still being recorded. Keep every complete, aligned block beyond it
    // unless a full ring elapsed and the old offset became ambiguous.
    bool prepare_capture(unsigned capture, unsigned read, unsigned bytes, unsigned block,
                         unsigned& offset) noexcept {
        const auto unread = distance(offset, read, bytes);
        const auto safe = bytes - distance(read, capture, bytes);
        if (block == 0 || unread < block || safe <= block) return false;
        if (recovering_) {
            // Only use a newly available block. A stationary read cursor
            // (or an exact wrap) has to advance before we can resume.
            offset = (read + bytes - block) % bytes;
        } else if (unread >= safe) {
            const auto skip = (1 + (unread - safe) / block) * block;
            offset = (offset + skip) % bytes;
            xrun_ = true;
            if (unread - skip < block) return false;
        }
        return true;
    }

    // JUCE clears the done flags before entry. Do not complete a block
    // until every channel is ready. A false return means stop or restart.
    template <class Inputs, class Outputs, class Wait, class Clock, class Stopping>
    bool service(Inputs& inputs, Outputs& outputs, int remaining, const Wait& waiter,
                 Clock now, Stopping stopping) noexcept {
        const int limit = waiter.polls_before_wait();
        int polls = limit;
        int early = at_96k_ ? 2 : 0;
        for (;;) {
            if (stopping() || expired(now())) return false;
            // During recovery, don't hold an old microphone block while a
            // stalled output catches up. Sample the newest input only once
            // the output is writable. Keep JUCE's normal order otherwise.
            if (!recovering_) poll(inputs, remaining);
            const bool writable = poll(outputs, remaining);
            if (recovering_ && writable) poll(inputs, remaining);
            // Recheck before waiting as well as before the callback. A
            // driver call can itself be interrupted with one side pending.
            const auto end = now();
            if (stopping() || expired(end)) return false;
            if (remaining == 0) {
                if (xrun_ && !recovering_ && outputs.size() > 0) ++outputs.getUnchecked(0)->xruns;
                xrun_ = false;
                // A DirectSound output channel carries a pair of samples.
                // Don't shift multiple output buffers relative to each other.
                const bool priming = startup_ == Startup::silence || (recovering_ && at_96k_);
                startup_ = priming && inputs.size() > 0 && outputs.size() == 1
                               ? Startup::first_result : Startup::done;
                last_ = end;
                recovering_ = false;
                return true;
            }
            if (--polls == 0) {
                waiter.wait(early > 0);
                if (early > 0) --early;
                polls = limit;
            }
        }
    }

    // Count one interruption even if the device stays silent for several rings.
    bool restart() noexcept {
        const bool first = !recovering_;
        recovering_ = true;
        restored();
        timed_ = xrun_ = false;
        return first;
    }

private:
    template <class Channels>
    bool poll(Channels& channels, int& remaining) noexcept {
        bool ready = true;
        for (int i = channels.size(); --i >= 0;) {
            auto* channel = channels.getUnchecked(i);
            if (channel->doneFlag) continue;
            if (channel->service(this)) {
                channel->doneFlag = true;
                --remaining;
            } else {
                ready = false;
            }
        }
        return ready;
    }

    static unsigned distance(unsigned from, unsigned to, unsigned bytes) noexcept {
        return to >= from ? to - from : bytes - from + to;
    }

    bool expired(std::int64_t ticks) noexcept {
        if (!timed_) {
            last_ = ticks;
            timed_ = true;
        }
        return duration_ > 0 && ticks - last_ >= duration_;
    }

    void report(int samples) noexcept {
        if (reported_lead_) reported_lead_->store(samples, std::memory_order_relaxed);
    }

    enum class Startup { silence, first_result, done };
    const bool at_96k_;
    std::atomic<int>* const reported_lead_;
    Startup startup_;
    const std::int64_t duration_;
    std::int64_t last_ = 0;
    unsigned until_clear_ = 0;
    bool padding_ = true;
    bool timed_ = false, recovering_ = false, xrun_ = false;
};

}  // namespace patchtray
