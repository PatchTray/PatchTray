#pragma once

#include "AudioEngine.h"
#include "AudioEngineCallback.h"
#include "GraphTypes.h"
#include "PluginEditorChildWindow.h"
#include "TelemetryFIFO.h"

#include <atomic>
#include <condition_variable>
#include <cstdint>
#include <deque>
#include <memory>
#include <mutex>
#include <string>
#include <thread>
#include <unordered_map>
#include <vector>

#include <juce_audio_devices/juce_audio_devices.h>
#include <juce_audio_processors/juce_audio_processors.h>
#include <juce_core/juce_core.h>
#include <juce_events/juce_events.h>

namespace patchtray {

struct AudioEngine::Impl {
    // JUCE/COM initialisation is owned by the engine lifetime. The engine object
    // is constructed before the control thread starts and destroyed after stop().
    juce::ScopedJuceInitialiser_GUI juce_init;

    // Parameters for opening an ASIO device with specific channel activation.
    // input_channels/output_channels are absolute ASIO channel indices (0-based).
    // If empty, default channels (0..max-1) are activated.
    struct DeviceOpenParams {
        juce::String device_name;
        std::vector<int> input_channels;
        std::vector<int> output_channels;
    };

    std::atomic<bool> running{false};
    // Engine-lifetime control thread model: the control thread is spawned once at
    // engine mount (start()) and joined once at ~AudioEngine. Interactive STOP/START
    // are device commands (CLOSE_DEVICE / OPEN_DEVICE), never thread restarts. This
    // structurally eliminates the old tearing_down / D5-deadlock machinery: the
    // control thread never blocks on the message thread, so stop() never needs a
    // special teardown path for close_device().
    //
    // session_generation is incremented whenever a device open/close is initiated.
    // A callAsync lambda captures the generation value at post time; if it fires
    // after a newer open/close was initiated, its captured generation no longer
    // matches session_generation and it no-ops (stale lambda). This makes the
    // non-blocking (fire-and-forget) open/close safe against reuse of the engine.
    std::atomic<std::uint64_t> session_generation{0};
    // While GET_GRAPH is capturing plugin state, skip 30Hz param polling so the
    // message thread is not flooded with callAsync work that can stall capture.
    std::atomic<bool> graph_capture_pending{false};
    // Bumps each poll_plugin_parameters invocation; stale fire-and-forget lambdas no-op.
    std::atomic<std::uint64_t> param_poll_generation{0};
    std::shared_ptr<bool> alive = std::make_shared<bool>(true);
    std::thread control_thread;

    std::mutex cmd_mutex;
    std::condition_variable cmd_cv;
    std::deque<Command> cmd_queue;

    std::mutex evt_mutex;
    std::deque<Event> evt_queue;

    TelemetryFIFO<4096> telemetry_fifo;
    std::atomic<double>& input_gain;
    std::atomic<double>& output_gain;
    AudioEngineCallback audio_callback;
    juce::AudioDeviceManager device_manager;
    std::atomic<bool> audio_callback_registered{false};
    std::atomic<bool> device_switch_in_progress{false};
    bool device_manager_initialised{false};
    juce::String active_driver_name;

    juce::AudioPluginFormatManager plugin_format_manager;
    std::mutex plugin_mutex;
    std::unique_ptr<juce::AudioPluginInstance> active_plugin;
    juce::String active_plugin_path;
    std::unordered_map<std::string, PluginCacheEntry> plugin_cache;
    // Plugins retired from a graph swap whose quiesce wait TIMED OUT. These cannot
    // be safely released yet because a callback may still be inside processBlock
    // with the old graph. They are drained on the next successful quiesce or on
    // engine shutdown. See issue: plugin-audio-static.md (H6).
    std::unordered_map<std::string, PluginCacheEntry> pending_retirement;
    // Defer destruction of an old GraphSnapshot whose quiesce wait TIMED OUT.
    // Its output_buffers/input_buffers may still be in use by the RT callback.
    // Drained on the next successful quiesce or on engine shutdown.
    std::unique_ptr<GraphSnapshot> pending_graph_retirement;
    std::unordered_map<std::string, std::unique_ptr<PluginEditorChildWindow>> editor_windows;
    std::unique_ptr<GraphSnapshot> active_graph;
    int last_latency_samples{0};
    int last_total_latency_samples{-1};
    std::unordered_map<std::string, int> last_plugin_latency_samples;

    Impl(std::atomic<double>& input_gain_ref, std::atomic<double>& output_gain_ref);

    ~Impl();

    void push_event(Event ev);

    void control_loop();

    void handle_command(const Command& c);

    void handle_set_gain(const std::string& payload);

    juce::AudioIODeviceType* asio_type();

    void enumerate_asio_devices();

    void open_device(const juce::String& requested_name);

    void open_device_on_message_thread(const DeviceOpenParams& params);

    void close_device(bool emit_state = true);

    void close_device_on_message_thread(bool emit_state);

    void load_plugin(const juce::String& path);

    void unload_plugin();

    void get_plugin_state();

    void set_plugin_state(const juce::String& base64_state);

    void open_plugin_editor(const juce::String& payload);

    void close_plugin_editor(const juce::String& node_id = {}, bool emit = true);

    void close_editors_for_nodes(const std::vector<std::string>& node_ids);

    void resize_editor(const juce::String& payload);

    std::unique_ptr<juce::AudioPluginInstance> create_plugin_instance(const juce::String& path,
                                                                      int num_inputs,
                                                                      int num_outputs,
                                                                      double sr,
                                                                      int bs,
                                                                      juce::String& error);

    void set_graph(const juce::String& graph_json);

    void get_graph();

    void get_plugin_params(const std::string& payload);

    void set_param(const std::string& payload);

    void poll_plugin_parameters();

    void publish_telemetry();

    void re_evaluate_latency();
};

}  // namespace patchtray
