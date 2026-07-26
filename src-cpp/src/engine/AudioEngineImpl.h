#pragma once

#include "AudioEngine.h"
#include "AudioEngineCallback.h"
#include "GraphTypes.h"
#include "PluginEditorChildWindow.h"
#include "SafetyLimits.h"
#include "TelemetryFIFO.h"

#include <atomic>
#include <array>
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

struct HostedPlugin {
    juce::String path;
    int num_inputs{};
    int num_outputs{};
    std::unique_ptr<juce::AudioPluginInstance> instance;
    std::atomic<int> latency_samples{0};
    std::atomic<bool> editor_open{false};

    // Access to the following discovery/polling metadata is serialized by
    // AudioEngine::Impl::plugin_mutex. Keeping it on the shared handle means a
    // transactional graph candidate cannot lose a delayed discovery result.
    juce::Array<ParamDescriptor> param_descriptors;
    std::vector<double> last_param_values;
    std::vector<int> meter_parameter_indices;
    std::vector<int> non_meter_parameter_indices;
    std::size_t meter_poll_cursor{};
    std::size_t non_meter_poll_cursor{};

    ~HostedPlugin() noexcept;
};

struct PluginCacheEntry {
    PluginHandle plugin;
};

struct EditorEntry {
    // Member order is intentional: destruction is reverse declaration order,
    // so the native window/editor is destroyed before the processor handle.
    PluginHandle plugin;
    std::unique_ptr<PluginEditorChildWindow> window;

    EditorEntry() = default;
    EditorEntry(PluginHandle plugin_in,
                std::unique_ptr<PluginEditorChildWindow> window_in) noexcept
        : plugin(std::move(plugin_in)), window(std::move(window_in)) {}
    EditorEntry(EditorEntry&&) noexcept = default;
    EditorEntry& operator=(EditorEntry&& other) noexcept {
        if (this != &other) {
            window.reset();
            plugin.reset();
            plugin = std::move(other.plugin);
            window = std::move(other.window);
        }
        return *this;
    }
    EditorEntry(const EditorEntry&) = delete;
    EditorEntry& operator=(const EditorEntry&) = delete;
};

struct RetiredGraph {
    std::uint64_t safe_after_generation{};
    std::unique_ptr<GraphSnapshot> graph;
};

struct EditorCloseRequest {
    std::string key;
    PluginHandle plugin;
};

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
    std::shared_ptr<std::atomic_bool> alive = std::make_shared<std::atomic_bool>(true);
    std::thread control_thread;

    std::mutex cmd_mutex;
    std::condition_variable cmd_cv;
    std::deque<Command> cmd_queue;
    std::size_t outstanding_command_count{};
    std::size_t queued_command_bytes{};

    std::mutex evt_mutex;
    std::deque<Event> evt_queue;
    std::size_t queued_event_bytes{};
    std::size_t queued_replaceable_events{};
    std::uint64_t dropped_replaceable_events{};
    std::uint64_t authoritative_overflow_events{};
    bool overflow_error_pending{};

    TelemetryFIFO<4096> telemetry_fifo;
    std::atomic<double>& input_gain;
    std::atomic<double>& output_gain;
    AudioEngineCallback audio_callback;
    juce::AudioDeviceManager device_manager;
    // Serializes callback registration with standalone raw-pointer
    // publication.  The guard is held from synchronous removal through the
    // owner/raw swap so an asynchronous device open cannot add the callback in
    // the middle of that lifetime transition.
    std::mutex audio_callback_mutex;
    std::atomic<bool> audio_callback_registered{false};
    std::atomic<bool> device_switch_in_progress{false};
    bool device_manager_initialised{false};
    juce::String active_driver_name;

    juce::AudioPluginFormatManager plugin_format_manager;
    std::mutex plugin_factory_mutex;
    std::mutex plugin_mutex;
    PluginHandle active_plugin;
    juce::String active_plugin_path;
    std::unordered_map<std::string, PluginCacheEntry> plugin_cache;
    std::unordered_map<std::string, EditorEntry> editor_windows;
    std::unique_ptr<GraphSnapshot> active_graph;
    std::vector<RetiredGraph> retired_graphs;
    std::uint64_t next_graph_generation{1};
    int last_latency_samples{0};
    int last_total_latency_samples{-1};
    std::unordered_map<std::string, int> last_plugin_latency_samples;
    std::atomic<bool> latency_dirty{true};
    std::atomic<bool> param_poll_pending{false};
    std::size_t param_poll_plugin_cursor{};

    Impl(std::atomic<double>& input_gain_ref, std::atomic<double>& output_gain_ref);

    ~Impl();

    bool push_event(Event ev);

    void drain_retired_graphs(bool force = false);

    void shutdown_owners_on_message_thread();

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

    void set_plugin_state(const std::string& base64_state);

    void open_plugin_editor(const juce::String& payload);

    void close_plugin_editor(const juce::String& node_id = {}, bool emit = true,
                             PluginHandle expected = {});

    void close_editors_for_nodes(std::vector<EditorCloseRequest> requests);

    void resize_editor(const juce::String& payload);

    PluginHandle create_plugin_instance(const juce::String& path,
                                        int num_inputs,
                                        int num_outputs,
                                        double sr,
                                        int bs,
                                        juce::String& error);

    // `max_plugin_nodes` is the entitlement decision made by the licensing
    // layer and revalidated here. It is deliberately required rather than
    // defaulted: a caller that cannot state a limit has not authorized a graph.
    void set_graph(const std::string& graph_json, std::uint32_t max_plugin_nodes);

    void get_graph();

    void get_plugin_params(const std::string& payload);

    void set_param(const std::string& payload);

    void poll_plugin_parameters();

    void publish_telemetry();

    void re_evaluate_latency();
};

}  // namespace patchtray
