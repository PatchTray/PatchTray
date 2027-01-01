// Deterministic Win32 and DirectSound stand-ins. No real device or clock.
// This target includes the same implementation as the private JUCE build and
// is linked separately, so none of the substitutions can enter the engine.
#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include "../src/juce/DirectSoundWait.h"
#include <mmsystem.h>
#include <initguid.h>
#include <dsound.h>
#include <cstdio>
#include <cstdlib>
#include <initializer_list>

#define CHECK(expr) do { if (!(expr)) { \
    std::fprintf(stderr, "DirectSoundWait:%d: %s\n", __LINE__, #expr); std::exit(1); \
} } while (false)

namespace {
struct FakeWindows {
    bool event = true, timer = true, arm = true;
    DWORD result = WAIT_OBJECT_0, count = 0;
    int events = 0, timers = 0, armed = 0, waits = 0, sleeps = 0;
    LONGLONG due = 0;
    HANDLE handles[2]{};
} os;

HANDLE create_event(void* attributes, BOOL manual, BOOL signalled, const wchar_t* name) {
    CHECK(!attributes && !manual && !signalled && !name);
    if (!os.event) return nullptr;
    CHECK(++os.events == 1);
    return &os.events;
}

HANDLE create_timer(void* attributes, const wchar_t* name, DWORD flags, DWORD access) {
    CHECK(!attributes && !name && flags == CREATE_WAITABLE_TIMER_HIGH_RESOLUTION);
    CHECK(access == (TIMER_MODIFY_STATE | SYNCHRONIZE));
    if (!os.timer) return nullptr;
    CHECK(++os.timers == 1);
    return &os.timers;
}

BOOL close_handle(HANDLE h) {
    if (h == &os.events) CHECK(--os.events == 0);
    else CHECK(h == &os.timers && --os.timers == 0);
    return TRUE;
}

BOOL set_timer(HANDLE h, const LARGE_INTEGER* due, LONG period, PTIMERAPCROUTINE callback,
               void* data, BOOL resume) {
    CHECK(h == &os.timers && os.timers == 1 && !period && !callback && !data && !resume);
    ++os.armed;
    os.due = due->QuadPart;
    return os.arm;
}

DWORD wait_any(DWORD count, const HANDLE* handles, BOOL all, DWORD timeout) {
    CHECK(count > 0 && count <= 2 && !all && timeout == 1);
    ++os.waits;
    os.count = count;
    for (DWORD i = 0; i < count; ++i) os.handles[i] = handles[i];
    return os.result;
}

void sleep_ms(DWORD timeout) {
    CHECK(timeout == 1);
    ++os.sleeps;
}
}  // namespace

#define CreateEventW create_event
#define CreateWaitableTimerExW create_timer
#define SetWaitableTimer set_timer
#define WaitForMultipleObjects wait_any
#define CloseHandle close_handle
#define Sleep sleep_ms
#include "../src/juce/DirectSoundWait.cpp"
#undef CreateEventW
#undef CreateWaitableTimerExW
#undef SetWaitableTimer
#undef WaitForMultipleObjects
#undef CloseHandle
#undef Sleep

namespace {
struct Buffer final : IDirectSoundNotify {
    ULONG refs = 1;
    int queries = 0, registrations = 0;
    DWORD expected = 16;
    bool supported = true;
    HRESULT result = S_OK;

    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID iid, void** out) override {
        CHECK(iid == IID_IDirectSoundNotify);
        ++queries;
        *out = nullptr;
        if (!supported) return E_NOINTERFACE;
        *out = static_cast<IDirectSoundNotify*>(this);
        AddRef();
        return S_OK;
    }
    ULONG STDMETHODCALLTYPE AddRef() override { return ++refs; }
    ULONG STDMETHODCALLTYPE Release() override { return --refs; }
    HRESULT STDMETHODCALLTYPE SetNotificationPositions(DWORD n, LPCDSBPOSITIONNOTIFY p) override {
        CHECK(os.events == 1 && n == expected);
        ++registrations;
        for (DWORD i = 0; i < n; ++i) {
            CHECK(p[i].dwOffset == (i + 1) * 256 - 1);
            CHECK(p[i].hEventNotify == &os.events);
        }
        return result;
    }
};

struct Playback {
    bool reject = false, reject_large = false, reject_all = false;
    int attempts = 0;
    DWORD flags[4]{}, sizes[4]{};
    HRESULT CreateSoundBuffer(DSBUFFERDESC* desc, Buffer**, IUnknown*) {
        CHECK(attempts < 4);
        sizes[attempts] = desc->dwBufferBytes;
        flags[attempts++] = desc->dwFlags;
        if (reject_all || (reject_large && desc->dwBufferBytes > 4096)) return E_FAIL;
        return reject && (desc->dwFlags & DSBCAPS_CTRLPOSITIONNOTIFY) ? E_INVALIDARG : S_OK;
    }
};

void test_open_and_reopen() {
    os = {};
    patchtray::DirectSoundWait wake;
    DSBUFFERDESC desc{};
    desc.dwFlags = DSBCAPS_GETCURRENTPOSITION2 | DSBCAPS_GLOBALFOCUS;
    Playback ordinary, playback, legacy;
    Buffer capture, render;
    Buffer* out = nullptr;
    wake.prepare(128, 96000);
    CHECK(wake.polls_before_wait() == 3 && !os.events && !os.timers);
    CHECK(wake.create_playback(&ordinary, desc, &out) == S_OK);
    CHECK(ordinary.attempts == 1 && ordinary.flags[0] == desc.dwFlags);
    wake.attach(&capture, 256, 4096);
    wake.wait();
    CHECK(!capture.queries && os.sleeps == 1 && !os.waits && !os.armed);

    wake.prepare(64, 96000);
    CHECK(wake.polls_before_wait() == 1 && os.events && os.timers);
    CHECK(wake.create_playback(&playback, desc, &out) == S_OK);
    CHECK(playback.attempts == 1 && playback.flags[0] == (desc.dwFlags | DSBCAPS_CTRLPOSITIONNOTIFY));
    legacy.reject = true;
    CHECK(wake.create_playback(&legacy, desc, &out) == S_OK);
    CHECK(legacy.attempts == 2 && legacy.flags[0] == playback.flags[0] && legacy.flags[1] == desc.dwFlags);
    wake.attach(&render, 256, 4096);
    wake.attach(&capture, 256, 4096);
    CHECK(render.registrations == 1 && capture.registrations == 1 && render.refs == 1 && capture.refs == 1);
    wake.wait();
    CHECK(os.count == 2 && os.handles[0] == &os.events && os.handles[1] == &os.timers);
    CHECK(os.due == -833 && os.armed == 1 && os.sleeps == 1);
    os.result = WAIT_OBJECT_0 + 1;
    wake.wait();
    os.result = WAIT_TIMEOUT;
    wake.wait();
    CHECK(os.armed == 3 && os.waits == 3 && os.sleeps == 1);
    wake.wait(true);
    CHECK(os.due == -1 && os.count == 2);
    wake.wait();
    CHECK(os.due == -833 && os.count == 2);
    wake.prepare(256, 48000);
    CHECK(!os.events && !os.timers && wake.polls_before_wait() == 3);
    wake.reset();
}

void test_fallbacks() {
    os = {};
    patchtray::DirectSoundWait wake;
    Buffer unsupported, rejected;
    unsupported.supported = false;
    rejected.result = E_FAIL;
    wake.prepare(64, 48000);
    wake.attach(&unsupported, 256, 4096);
    wake.attach(&rejected, 256, 4096);
    CHECK(unsupported.queries == 1 && !unsupported.registrations && rejected.registrations == 1);
    CHECK(unsupported.refs == 1 && rejected.refs == 1);
    wake.wait();
    CHECK(os.due == -1666 && os.armed == 1 && !os.sleeps);
    os.result = WAIT_FAILED;
    wake.wait();
    CHECK(os.sleeps == 1);
    os.result = WAIT_TIMEOUT;
    os.timer = false;
    wake.prepare(64, 44100);
    wake.wait();
    CHECK(os.count == 1 && os.handles[0] == &os.events && os.armed == 2 && os.sleeps == 1);
    os.timer = true;
    os.event = false;
    wake.prepare(64, 88200);
    wake.wait();
    CHECK(os.count == 1 && os.handles[0] == &os.timers && os.armed == 3 && os.sleeps == 1);
    os.arm = false;
    wake.wait();
    CHECK(os.sleeps == 2);
    os.timer = false;
    wake.prepare(64, 96000);
    wake.wait();
    CHECK(os.sleeps == 3 && wake.polls_before_wait() == 3);
    os.event = os.timer = true;
    wake.prepare(64, 96000);
}

using Ring = patchtray::DirectSoundRing;

void test_playback_capacity() {
    os = {};
    patchtray::DirectSoundWait wake;
    DSBUFFERDESC desc{};
    desc.dwFlags = DSBCAPS_GLOBALFOCUS;
    desc.dwBufferBytes = 4096;
    constexpr int bytes = Ring::playback_blocks * 256;
    Buffer* out = nullptr;
    for (bool duplex : {true, false}) {
        for (int frames : {64, 128, 256}) {
            Playback device;
            int size = 4096;
            wake.prepare(frames, 96000);
            CHECK(wake.create_output(&device, desc, &out, size, frames, duplex) == S_OK);
            CHECK(size == (duplex && frames == 64 ? bytes : 4096));
            CHECK(device.attempts == 1 && device.sizes[0] == static_cast<DWORD>(size));
            CHECK(desc.dwBufferBytes == 4096 && desc.dwFlags == DSBCAPS_GLOBALFOCUS);
        }
    }
    wake.prepare(64, 96000);
    Buffer render;
    render.expected = Ring::playback_blocks;
    wake.attach(&render, 256, bytes);
    wake.attach(&render, 256, bytes - 1);
    wake.attach(&render, 256, bytes - 256);
    CHECK(render.queries == 1 && render.registrations == 1 && render.refs == 1);

    for (bool notify : {true, false}) {
        Playback device;
        device.reject = !notify;
        device.reject_large = true;
        int size = 4096;
        CHECK(wake.create_output(&device, desc, &out, size, 64, true) == S_OK);
        CHECK(size == 4096 && device.attempts == (notify ? 3 : 4));
        CHECK(device.sizes[0] == bytes && device.sizes[1] == bytes && device.sizes[2] == 4096);
        CHECK(device.flags[0] == device.flags[2] && device.flags[1] == desc.dwFlags);
    }
    Playback failed;
    failed.reject_all = true;
    int size = 4096;
    CHECK(FAILED(wake.create_output(&failed, desc, &out, size, 64, true)));
    CHECK(size == 4096 && failed.attempts == 4);
}

struct Channel {
    bool doneFlag = false;
    int xruns = 0, calls = 0, busy = 0;
    bool service(Ring*) {
        ++calls;
        return calls > busy;
    }
};

struct Channels {
    Channel item;
    int size() const { return 1; }
    Channel* getUnchecked(int i) { CHECK(i == 0); return &item; }
};

struct Clock {
    mutable std::int64_t now = 0;
    mutable int waits = 0;
    std::int64_t step = 1;
    int limit = 1;
    int polls_before_wait() const { return limit; }
    mutable int early_waits = 0;
    void wait(bool early) const {
        if (early) ++early_waits;
        CHECK(++waits <= 16);
        now += step;
    }
};

// Use a shared clock so a wait advances the same timeline the worker checks.
struct Fixture {
    Clock clock;
    Channels input, output;
    std::atomic<int> reported{0};
    Ring ring;
    explicit Fixture(int rate) : ring(rate, 10'000'000, &reported) {}

    bool next(int stop_after = 100) {
        input.item.doneFlag = output.item.doneFlag = false;
        return ring.service(input, output, 2, clock, [this] { return clock.now; },
                            [&] { return clock.waits >= stop_after; });
    }
};

// The graph's first result follows one service of the cleared buffers.
// Exercise the two wake delays that put a second block in flight before
// the next write. Only a single block of additional silence is permitted.
void test_playback_lead() {
    constexpr unsigned block = 256, bytes = Ring::blocks * block;
    for (int rate : {44100, 48000, 88200, 96000}) {
        Fixture f(rate);
        CHECK(f.ring.startup_lead(0, 0, bytes, block, 2 * block) == 0);
        CHECK(f.next());
        for (unsigned start : {0u, 60u, bytes - block, bytes - 4}) {
            for (unsigned ahead : {0u, 4u, block - 4, block, 2 * block}) {
                const auto offset = (start + ahead) % bytes;
                for (unsigned room : {block, 2 * block - 4, 2 * block, 12 * block}) {
                    const auto lead = f.ring.startup_lead(start, offset, bytes, block, room);
                    const auto wanted = rate == 96000 && ahead < block && room >= 2 * block;
                    CHECK(lead == (wanted ? block : 0u));
                    CHECK(lead + block <= room && f.reported == 0);
                }
            }
        }
        CHECK(f.next());
        CHECK(f.ring.startup_lead(0, 0, bytes, block, 2 * block) == 0);
    }

    for (auto wait : {6069, 6748, 8920}) {
        Fixture f(96000);
        CHECK(f.next());
        unsigned write = bytes - block;
        const auto lead = f.ring.startup_lead(write, write, bytes, block, 14 * block);
        auto offset = (write + lead) % bytes;
        CHECK(offset == 0 && f.reported == 0);
        // Times are 100 ns ticks. Advance the safe write cursor as the
        // driver would, including the work after the delayed wake.
        const auto work = wait == 6069 ? 656 : wait == 6748 ? 136 : 131;
        const auto elapsed = (wait + work) * 96000LL / (10'000'000LL * Ring::frames);
        // At this write the ordinary block and the delayed one have
        // both gone by. The old offset would now fall in the protected span.
        const auto unguarded = (write + block) % bytes;
        offset = (offset + block) % bytes;
        write = (write + (1 + static_cast<unsigned>(elapsed)) * block) % bytes;
        CHECK(offset == write && unguarded != write);
        f.ring.written(block, 0);
        CHECK(f.next() && f.reported == Ring::frames);
        if (wait == 6069) f.ring.underrun();
        else if (wait == 6748) CHECK(f.ring.restart());
        else f.ring.restored();
        CHECK(f.reported == 0);
        CHECK(f.ring.startup_lead(0, 0, bytes, block, 2 * block) == 0);
    }

    for (bool restart : {false, true}) {
        Fixture f(96000);
        CHECK(f.next());
        if (restart) CHECK(f.ring.restart());
        else f.ring.restored();
        CHECK(f.ring.startup_lead(0, 0, bytes, block, 2 * block) == 0);
    }

    // Single-direction streams cannot borrow room from a duplex start.
    struct Empty : Channels { int size() const { return 0; } } empty;
    for (bool input_only : {true, false}) {
        Fixture f(96000);
        auto now = [] { return 0LL; };
        auto stop = [] { return false; };
        if (input_only)
            CHECK(f.ring.service(f.input, empty, 1, f.clock, now, stop));
        else
            CHECK(f.ring.service(empty, f.output, 1, f.clock, now, stop));
        CHECK(f.ring.startup_lead(0, 0, bytes, block, 2 * block) == 0);
    }
}

// Model a long interruption followed by another late wake in the same stream.
// The first successful transfer on recovery contains silence. Only the next
// result may receive a reserve. A subsequent restart must not stack latency.
void test_recovered_lead() {
    constexpr unsigned block = 256, bytes = Ring::blocks * block;
    for (int rate : {44100, 48000, 88200, 96000}) {
        Fixture f(rate);
        CHECK(f.next() && f.next());
        for (int lap = 0; lap < 3; ++lap) {
            f.clock.now += 1'307'461; // observed gap in 100 ns ticks
            CHECK(!f.next() && f.ring.restart() && f.reported == 0);
            CHECK(f.ring.startup_lead(0, 0, bytes, block, bytes) == 0);
            CHECK(f.next());
            const auto lead = f.ring.startup_lead(0, 0, bytes, block, 2 * block);
            CHECK(lead == (rate == 96000 ? block : 0u));
            CHECK(f.ring.startup_lead(0, block, bytes, block, 2 * block) == 0);
            CHECK(f.ring.startup_lead(0, 0, bytes, block, 2 * block - 4) == 0);
            if (lead != 0) f.ring.written(block, 0);
            CHECK(f.next());
            CHECK(f.ring.startup_lead(0, 0, bytes, block, bytes) == 0);
            f.clock.now += 8920 + 131;
            CHECK(f.next() && f.reported == (rate == 96000 ? Ring::frames : 0));
        }
    }

    struct Empty : Channels { int size() const { return 0; } } empty;
    struct Two {
        Channel objects[2];
        int size() const { return 2; }
        Channel* getUnchecked(int i) { return &objects[i]; }
    } two;
    Fixture g(96000);
    auto now = [] { return 0LL; };
    auto stop = [] { return false; };
    CHECK(g.ring.restart());
    CHECK(g.ring.service(empty, g.output, 1, g.clock, now, stop));
    CHECK(g.ring.startup_lead(0, 0, bytes, block, bytes) == 0);
    CHECK(g.ring.restart());
    CHECK(g.ring.service(g.input, two, 3, g.clock, now, stop));
    CHECK(g.ring.startup_lead(0, 0, bytes, block, bytes) == 0);
}

// Check every split of the graph block and its optional silence. A
// DirectSound lock can wrap inside any of the three spans.
void test_silence() {
    constexpr unsigned pairs = Ring::frames;
    constexpr unsigned block = pairs * sizeof(int), tail = Ring::clear_blocks * block;
    constexpr unsigned bytes = Ring::playback_blocks * block;
    constexpr int old = 0x10203040;
    for (unsigned lead : {0u, block}) {
        Fixture f(96000);
        CHECK(f.ring.silence_tail(4096, block, 4096, lead) == 0); // smaller fallback ring
        CHECK(f.ring.silence_tail(bytes, block, block + lead, lead) == 0);
        CHECK(f.ring.silence_tail(bytes, block, block + lead + 4, lead) == 4);
        CHECK(f.ring.silence_tail(bytes, block, bytes, lead) == tail);
        for (unsigned pad : {0u, 4u, tail}) {
            const auto total = (lead + block + pad) / sizeof(int);
            int a[(Ring::clear_blocks + 2) * pairs + 2], b[(Ring::clear_blocks + 2) * pairs + 2];
            for (unsigned split = 1; split <= total; ++split) {
                // Cover every possible split of the PCM and the beginning,
                // middle and end of a longer run of silence.
                if (split > 2 * pairs + 1 && split < total - 1 && split != total / 2) continue;
                for (auto& v : a) v = old;
                for (auto& v : b) v = old;
                int* x = a + 1;
                int* y = split == total ? nullptr : b + 1;
                DWORD nx = split * sizeof(int), ny = lead + block + pad - nx;
                CHECK(Ring::audio_span(x, nx, y, ny, lead, pad));
                CHECK(nx + ny == block);
                int next = 0;
                for (DWORD i = 0; i < nx / sizeof(int); ++i) x[i] = ++next;
                for (DWORD i = 0; i < ny / sizeof(int); ++i) y[i] = ++next;
                CHECK(next == Ring::frames);
                for (unsigned i = 0; i < total; ++i) {
                    const int pos = int(i) - int(lead / sizeof(int));
                    const int wanted = pos >= 0 && pos < Ring::frames ? pos + 1 : 0;
                    CHECK((i < split ? a[i + 1] : b[i - split + 1]) == wanted);
                }
                CHECK(a[0] == old && b[0] == old && a[split + 1] == old && b[total - split + 1] == old);
            }
        }
        f.ring.write_failed(lead, tail);
        CHECK(f.ring.silence_tail(bytes, block, bytes, lead) == 0);
    }

    // A lock with other lengths is refused before anything is moved or written.
    int a[pairs], b[pairs];
    const auto accepts = [&](DWORD nx, int* second, DWORD ny) {
        for (auto& v : a) v = old;
        for (auto& v : b) v = old;
        int* x = a;
        int* y = second;
        const auto n1 = nx, n2 = ny;
        if (Ring::audio_span(x, nx, y, ny, block, 0)) return true;
        CHECK(x == a && y == second && nx == n1 && ny == n2);
        for (auto v : a) CHECK(v == old);
        for (auto v : b) CHECK(v == old);
        return false;
    };
    constexpr unsigned pair = sizeof(int);
    CHECK(accepts(block, b, block));
    CHECK(!accepts(block, nullptr, block)); // missing second span
    CHECK(!accepts(block - pair, b, block)); // short, by one whole pair of samples
    CHECK(!accepts(block, b, block - pair));
    CHECK(!accepts(block, b, block + pair)); // long
    CHECK(!accepts(block - 1, b, block + 1)); // split inside a sample
}

void test_deadlines() {
    for (int rate : {44100, 48000, 88200, 96000}) {
        const auto period = (10'000'000LL * 1024 + rate - 1) / rate;
        Fixture f(rate);
        CHECK(f.next());
        // Do not expire a valid block at JUCE's old 5 ms timeout.
        f.output.item.busy = 2;
        f.clock.step = period - 1;
        CHECK(f.next());
        CHECK(f.clock.waits == 1 && f.input.item.calls == 2 && f.output.item.calls == 3);
        // Even a fully ready pair cannot disambiguate a cursor after a lap.
        f.clock.now += period;
        CHECK(!f.next() && f.ring.restart());
        CHECK(f.input.item.calls == 2 && f.output.item.calls == 3);
        // Playback remains frozen. No stale capture is taken on this retry.
        f.output.item.busy = 4;
        f.clock.step = period;
        CHECK(!f.next() && !f.ring.restart());
        CHECK(f.input.item.calls == 2 && f.output.item.calls == 4);
        CHECK(f.next() && f.input.item.calls == 3 && f.output.item.calls == 5);
        f.clock.now += period;
        CHECK(!f.next() && f.ring.restart());
    }
    // A long wait on a slow or disconnected device must not become
    // an unbounded series of requests for immediate timer expiry.
    for (int rate : {44100, 48000, 88200, 96000}) {
        Fixture f(rate);
        f.input.item.busy = 6;
        CHECK(f.next() && f.clock.waits == 6);
        CHECK(f.clock.early_waits == (rate == 96000 ? 2 : 0));
        f.input.item.busy = f.input.item.calls + 3;
        CHECK(f.next() && f.clock.waits == 9);
        CHECK(f.clock.early_waits == (rate == 96000 ? 4 : 0));
    }
    Fixture stopped(96000);
    stopped.clock.limit = 3;
    stopped.input.item.busy = 10;
    CHECK(!stopped.next(1));
    CHECK(stopped.clock.waits == 1 && stopped.input.item.calls == 3 && stopped.output.item.calls == 1);

    // Pause inside the service pass, after the initial time check.
    Fixture interrupted(96000);
    int calls = 0;
    CHECK(!interrupted.ring.service(interrupted.input, interrupted.output, 2, interrupted.clock,
        [&] { return calls++ == 0 ? 0 : 106667; }, [] { return false; }));
    CHECK(interrupted.input.item.doneFlag && interrupted.output.item.doneFlag);
    // Do not add another wait when the driver stalled with one side pending.
    Fixture partial(96000);
    partial.output.item.busy = 1;
    calls = 0;
    CHECK(!partial.ring.service(partial.input, partial.output, 2, partial.clock,
        [&] { return calls++ == 0 ? 0 : 106667; }, [] { return false; }));
    CHECK(partial.input.item.doneFlag && !partial.output.item.doneFlag && partial.clock.waits == 0);
}

void test_silence_interval() {
    Fixture f(96000);
    auto& ring = f.ring;
    constexpr unsigned block = Ring::block_bytes, bytes = Ring::playback_blocks * block;
    constexpr unsigned tail = Ring::clear_blocks * block;
    unsigned clean = 0;
    for (int i = 0; i < 4 * Ring::playback_blocks; ++i) {
        const auto lead = i == 1 ? block : 0u;
        const auto pad = ring.silence_tail(bytes, block, bytes - 14 * block, lead);
        CHECK(pad == (i == 0 || (i + 1) % Ring::blocks == 0 ? tail : 0u));
        ring.written(lead, pad);
        clean = pad ? pad : clean - (block + lead);
        CHECK(clean >= tail - Ring::blocks * block);
    }
    ring.underrun();
    CHECK(ring.silence_tail(bytes, block, bytes, 0) == tail);
    ring.written(0, tail);
    CHECK(ring.silence_tail(bytes, block, bytes, 0) == 0);
    CHECK(ring.restart() && ring.silence_tail(bytes, block, bytes, 0) == tail);

    // Less room because the driver protects 32 blocks. Refresh before a
    // later pause and one more capture tick could expose an earlier lap.
    const auto room = bytes - 33 * block;
    const auto shorter = ring.silence_tail(bytes, block, room, 0);
    CHECK(shorter == room - block && shorter < tail);
    ring.written(0, shorter);
    for (int i = 1; i < Ring::blocks / 2; ++i) {
        CHECK(!ring.silence_tail(bytes, block, room, 0));
        ring.written(0, 0);
    }
    CHECK(ring.silence_tail(bytes, block, room, 0) == shorter);
}

void test_playback_progress() {
    constexpr unsigned block = 256;
    for (unsigned bytes : {Ring::blocks * block, Ring::playback_blocks * block}) {
        for (unsigned start : {0u, 60u, bytes - 4, bytes - 2 * block}) {
            for (unsigned advance : {0u, 4u, 2 * block - 4, 2 * block, 2 * block + 4, 11 * block}) {
                Fixture f(96000);
                const auto end = (start + 2 * block) % bytes;
                auto offset = end;
                const auto play = (start + advance) % bytes;
                const auto write = (play + block) % bytes;
                // A stationary cursor, or one short of the end, cannot by
                // itself prove an underrun. Touching the tail counts too.
                const bool crossed = advance >= 2 * block;
                CHECK(f.ring.prepare_playback(play, write, offset, start, bytes));
                CHECK(offset == (crossed ? write : end));
                CHECK(f.next() && f.output.item.xruns == int(crossed));
                CHECK(f.next() && f.output.item.xruns == int(crossed));
            }

            Fixture f(96000);
            unsigned offset = start; // full at the previous cursor
            auto play = (start + block) % bytes;
            auto write = (play + 2 * block) % bytes;
            CHECK(f.ring.prepare_playback(play, write, offset, start, bytes));
            CHECK(offset == start && f.next() && f.output.item.xruns == 0);
            CHECK(!f.ring.prepare_playback(bytes, write, offset, start, bytes));
            CHECK(!f.ring.prepare_playback(play, bytes, offset, start, bytes));
            CHECK(offset == start);
            // Nothing written yet, so there is no last cursor.
            CHECK(f.ring.prepare_playback(play, write, offset, ~0u, bytes));
            CHECK(offset == start && f.next() && f.output.item.xruns == 0);
        }
    }
    constexpr unsigned bytes = Ring::playback_blocks * block;
    const auto start = bytes - 4;
    CHECK(Ring::can_queue(start, (start + 15 * block) % bytes, bytes, block));
    CHECK(!Ring::can_queue(start, (start + 15 * block + 4) % bytes, bytes, block));
    CHECK(!Ring::can_queue(start, (start + 16 * block) % bytes, bytes, block));
    CHECK(Ring::can_queue(start, start, bytes, block));

    // No reported write lead. A moving device still has space beyond
    // the play head, including when that head has just wrapped.
    Fixture coincident(96000);
    auto last = start, offset = start;
    CHECK(!coincident.ring.prepare_playback(start, start, offset, last, bytes));
    CHECK(coincident.ring.prepare_playback(0u, 0u, offset, last, bytes) && offset == block);
    last = 0; // previous write succeeded
    CHECK(coincident.ring.restart());
    CHECK(!coincident.ring.prepare_playback(0u, 0u, offset, last, bytes));
    CHECK(coincident.ring.prepare_playback(block, block, offset, last, bytes) && offset == 2 * block);
}

void test_safe_ranges() {
    Fixture f(96000);
    auto& ring = f.ring;
    constexpr unsigned bytes = 4096, block = 256;
    unsigned offset = 4064;
    CHECK(!ring.prepare_capture(420, 220, bytes, block, offset)); // one frame short
    CHECK(ring.prepare_capture(424, 224, bytes, block, offset) && offset == 4064);
    // A 14-block backlog touches the head when capture leads read by two.
    // Only the first block is unsafe. Keep all the others in order.
    offset = 0;
    CHECK(ring.prepare_capture(0, 3584, bytes, block, offset) && offset == block);
    ring.underrun();
    CHECK(f.next() && f.output.item.xruns == 1);
    CHECK(f.next() && f.output.item.xruns == 1);
    // Less than one complete, safe block is never enough, even after a wrap.
    offset = 0;
    CHECK(!ring.prepare_capture(256, 512, bytes, block, offset));
    CHECK(ring.restart());
    CHECK(!ring.prepare_capture(512, 0, bytes, block, offset));
    CHECK(ring.prepare_capture(2560, 2048, bytes, block, offset) && offset == 1792);
    CHECK(ring.prepare_capture(640, 128, bytes, block, offset) && offset == 3968);
    unsigned last = 256, write = 2048;
    CHECK(!ring.prepare_playback(256u, 768u, write, last, bytes) && write == 2048);
    CHECK(ring.prepare_playback(512u, 1024u, write, last, bytes) && write == 1024);
    // A padded lock failed. The next query still proves motion even if
    // neither cursor has moved again in those few microseconds.
    ring.write_failed(0, block);
    CHECK(ring.prepare_playback(512u, 1024u, write, last, bytes) && write == 1024);
    last = 512;
    CHECK(!ring.prepare_playback(512u, 1024u, write, last, bytes));
    CHECK(ring.prepare_playback(768u, 768u, write, last, bytes) && write == 1024);
    last = 768;
    CHECK(f.next());
    // Playback has now reached the previously queued end, so start over
    // at the safe cursor instead of waiting a full lap for room.
    CHECK(ring.prepare_playback(1024u, 1536u, write, last, bytes) && write == 1536);
    CHECK(f.next() && f.output.item.xruns == 2);
}
}  // namespace

int main() {
    test_open_and_reopen();
    test_fallbacks();
    test_deadlines();
    test_safe_ranges();
    test_playback_lead();
    test_recovered_lead();
    test_silence();
    test_silence_interval();
    test_playback_capacity();
    test_playback_progress();
    CHECK(!os.events && !os.timers);
    std::puts("DirectSound buffer wait tests passed");
}
