#include "AudioEngineImpl.h"

#include "MessageThreadHelpers.h"
#include "ParameterTypes.h"

#include <juce_core/juce_core.h>

#include <algorithm>
#include <cmath>
#include <limits>
#include <mutex>

namespace patchtray {
namespace {

juce::var make_object() {
    return juce::var(new juce::DynamicObject());
}

juce::String jstr(const std::string& value) {
    return juce::String::fromUTF8(value.data(), static_cast<int>(value.size()));
}

}  // namespace

MidiControlTargetState AudioEngine::Impl::resolve_midi_control_target(
    const CompiledMidiControlBinding& binding) {
    MidiControlTargetState result;
    std::lock_guard<std::mutex> lock(plugin_mutex);
    if (!active_graph || midi_control.bindings_retired()) {
        result.error_code = "BIND_UNKNOWN_NODE";
        return result;
    }
    const auto node_entry = active_graph->node_index.find(binding.node_id);
    if (node_entry == active_graph->node_index.end() ||
        node_entry->second >= active_graph->nodes.size()) {
        result.error_code = "BIND_UNKNOWN_NODE";
        return result;
    }
    const auto& node = active_graph->nodes[node_entry->second];
    if (node.kind != NodeKind::Plugin) {
        result.error_code = binding.target_type ==
                                    MidiControlTargetType::NodeAction
                                ? "BIND_ACTION_UNSUPPORTED"
                                : "BIND_PARAM_NOT_ELIGIBLE";
        return result;
    }

    if (binding.target_type == MidiControlTargetType::NodeAction) {
        result.available = true;
        result.continuous = false;
        result.boolean_value =
            binding.action == MidiRuntimeAction::Bypass ? node.bypassed
                                                        : node.muted;
        result.normalized_value = result.boolean_value ? 1.0 : 0.0;
        return result;
    }

    const auto plugin_entry = plugin_cache.find(binding.node_id);
    if (plugin_entry == plugin_cache.end() || !plugin_entry->second.plugin) {
        result.error_code = "BIND_PARAM_NOT_ELIGIBLE";
        return result;
    }
    const auto& plugin = plugin_entry->second.plugin;
    for (int index = 0; index < plugin->param_descriptors.size(); ++index) {
        const auto& descriptor = plugin->param_descriptors.getReference(index);
        if (descriptor.id != binding.param_id) continue;
        constexpr auto prohibited = vst3_param_flags::kIsReadOnly |
                                    vst3_param_flags::kIsHidden |
                                    vst3_param_flags::kIsBypass |
                                    vst3_param_flags::kIsProgramChange;
        const bool target_continuous = descriptor.stepCount <= 0;
        const auto assigned_end = node.assigned_param_ids.begin() +
                                  node.assigned_param_count;
        const bool explicitly_assigned =
            std::find(node.assigned_param_ids.begin(), assigned_end,
                      binding.param_id) != assigned_end;
        if ((descriptor.flags & vst3_param_flags::kCanAutomate) == 0 ||
            (descriptor.flags & prohibited) != 0 ||
            (!descriptor.isCurated && !explicitly_assigned) ||
            target_continuous != binding.continuous) {
            result.error_code = "BIND_PARAM_NOT_ELIGIBLE";
            return result;
        }
        result.available = true;
        result.continuous = target_continuous;
        // currentValueNormalized is refreshed from the cached exact processor
        // mapping on the message thread. last_param_values remains the polling
        // delivery baseline so an initially mismatched catalog value can still
        // produce a corrective semantic event.
        result.normalized_value = descriptor.currentValueNormalized;
        if (!std::isfinite(result.normalized_value)) {
            result.normalized_value = descriptor.defaultValueNormalized;
        }
        // From here on every change to the parameter is told apart by its
        // origin. A value that is still on its way counts already.
        auto& tracker = plugin->midi_parameters[binding.param_id];
        tracker.seen_revision = tracker.revision;
        result.normalized_value = std::clamp(
            tracker.upcoming(result.normalized_value), 0.0, 1.0);
        result.boolean_value = result.normalized_value >= 0.5;
        result.change_revision = tracker.revision;
        return result;
    }
    result.error_code = "BIND_PARAM_NOT_ELIGIBLE";
    return result;
}

void AudioEngine::Impl::dispatch_midi_control_parameter(
    const CompiledMidiControlBinding& binding, double value) {
    MidiParameterWrite write;
    write.minimum = binding.minimum;
    write.maximum = binding.maximum;
    if (binding.continuous) {
        if (binding.mode == MidiControlMode::Absolute && binding.pickup) {
            write.kind = MidiParameterWrite::Kind::Pickup;
        }
    } else if (binding.behavior == MidiControlBehavior::Toggle) {
        write.kind = MidiParameterWrite::Kind::Toggle;
    }
    dispatch_param_value(binding.node_id, binding.param_id,
                         std::clamp(value, 0.0, 1.0), write);
}

void AudioEngine::Impl::dispatch_midi_control_step(
    const CompiledMidiControlBinding& binding, double value, double step) {
    MidiParameterWrite write;
    write.kind = MidiParameterWrite::Kind::Step;
    write.step = step;
    write.minimum = binding.minimum;
    write.maximum = binding.maximum;
    dispatch_param_value(binding.node_id, binding.param_id,
                         std::clamp(value, 0.0, 1.0), write);
}

void AudioEngine::Impl::dispatch_midi_runtime_control(
    const CompiledMidiControlBinding& binding, bool value) {
    apply_node_runtime_control(binding.node_id, binding.action, value,
                               RuntimeControlOrigin::Midi);
}

void AudioEngine::Impl::emit_midi_control_event(std::uint32_t kind,
                                                std::string payload) {
    push_event(Event{kind, 0, std::move(payload)});
}

void AudioEngine::Impl::set_node_runtime_control(const std::string& payload) {
    const auto parsed = juce::JSON::parse(jstr(payload));
    const auto* object = parsed.getDynamicObject();
    if (object == nullptr) {
        push_event(Event{EVENT_ERROR, 1,
                         "runtime MIDI control requires a JSON object"});
        return;
    }
    // Optional. A rejected request was handled too: nothing will follow it.
    const auto request = object->getProperty("request_id");
    if (request.isInt() || request.isInt64()) {
        const auto id = static_cast<juce::int64>(request);
        if (id > 0) {
            runtime_control_request = std::max(
                runtime_control_request, static_cast<std::uint64_t>(id));
        }
    }
    const auto node = object->getProperty("node_id");
    const auto action = object->getProperty("action");
    const auto value = object->getProperty("value");
    if (!node.isString() || node.toString().isEmpty() ||
        node.toString().getNumBytesAsUTF8() >
            static_cast<int>(safety_limits::kNodeIdBytes) ||
        !action.isString() || !value.isBool() ||
        (action.toString() != "bypass" && action.toString() != "mute")) {
        push_event(Event{EVENT_ERROR, 1,
                         "runtime MIDI control payload is invalid"});
        return;
    }
    apply_node_runtime_control(
        node.toString().toStdString(),
        action.toString() == "bypass" ? MidiRuntimeAction::Bypass
                                       : MidiRuntimeAction::Mute,
        static_cast<bool>(value), RuntimeControlOrigin::Application);
}

void AudioEngine::Impl::remember_runtime_switch_locked(
    const std::string& node_id, const juce::String& path,
    MidiRuntimeAction action, bool value) {
    const auto generation = session_generation.load(std::memory_order_acquire);
    // Only the latest switch of a node and action matters, and none of an
    // older generation can be published any more. That also bounds the list.
    std::erase_if(runtime_switches, [&](const RuntimeSwitch& entry) {
        return entry.session_generation != generation ||
               (entry.action == action && entry.node_id == node_id);
    });
    runtime_switches.push_back(
        RuntimeSwitch{node_id, path, action, value, generation});
}

void AudioEngine::Impl::keep_runtime_switches_locked(
    GraphSnapshot& graph, std::uint64_t expected_session_generation) const {
    for (const auto& entry : runtime_switches) {
        if (entry.session_generation != expected_session_generation) continue;
        const auto found = graph.node_index.find(entry.node_id);
        if (found == graph.node_index.end() ||
            found->second >= graph.nodes.size()) {
            continue;
        }
        auto& node = graph.nodes[found->second];
        if (node.kind != NodeKind::Plugin || node.path != entry.path) continue;
        // The graph is not live yet, so there is no final block to wait for.
        if (entry.action == MidiRuntimeAction::Bypass) {
            node.bypassed = entry.value;
            node.bypass_active.store(entry.value, std::memory_order_release);
        } else {
            node.muted = entry.value;
            node.mute_active.store(entry.value, std::memory_order_release);
        }
    }
}

void AudioEngine::Impl::emit_node_runtime_control(
    const std::string& node_id, MidiRuntimeAction action, bool value,
    RuntimeControlOrigin origin) {
    auto event = make_object();
    auto* object = event.getDynamicObject();
    object->setProperty("node_id", jstr(node_id));
    object->setProperty("action",
                        action == MidiRuntimeAction::Bypass ? "bypass" : "mute");
    object->setProperty("value", value);
    object->setProperty("origin",
                        origin == RuntimeControlOrigin::Midi ? "midi" : "ui");
    object->setProperty("after_request",
                        static_cast<juce::int64>(runtime_control_request));
    // An apply leaves the registry before its result is queued. Queueing the
    // event under the same lock puts it ahead of the result of any apply that
    // it says is still in progress.
    std::lock_guard<std::mutex> lock(in_flight_applies_mutex);
    const auto generation = session_generation.load(std::memory_order_acquire);
    const bool during_apply = std::any_of(
        in_flight_applies.begin(), in_flight_applies.end(),
        [&](const std::shared_ptr<ApplyTransaction>& transaction) {
            return transaction->session_generation == generation;
        });
    object->setProperty("during_apply", during_apply);
    push_event(Event{EVENT_MIDI_RUNTIME_CONTROL, 0,
                     juce::JSON::toString(event, true).toStdString()});
}

void AudioEngine::Impl::apply_node_runtime_control(
    const std::string& node_id, MidiRuntimeAction action, bool value,
    RuntimeControlOrigin origin) {
    PluginHandle reset_plugin;
    bool found = false;
    {
        std::lock_guard<std::mutex> lock(plugin_mutex);
        // Worked out just before another document's graph went live.
        if (origin == RuntimeControlOrigin::Midi &&
            midi_control.bindings_retired()) {
            return;
        }
        if (active_graph) {
            const auto entry = active_graph->node_index.find(node_id);
            if (entry != active_graph->node_index.end() &&
                entry->second < active_graph->nodes.size()) {
                auto& node = active_graph->nodes[entry->second];
                if (node.kind == NodeKind::Plugin) {
                    found = true;
                    remember_runtime_switch_locked(node_id, node.path, action,
                                                   value);
                    const bool midi_routed =
                        entry->second < active_graph->incoming_midi_routes.size() &&
                        !active_graph->incoming_midi_routes[entry->second].empty();
                    const bool can_deliver_final_block =
                        value && midi_routed && node.plugin != nullptr &&
                        !node.failed.load(std::memory_order_acquire) &&
                        audio_callback_registered.load(std::memory_order_acquire) &&
                        audio_callback.session_ready() &&
                        !node.bypass_active.load(std::memory_order_acquire) &&
                        !node.mute_active.load(std::memory_order_acquire);
                    if (action == MidiRuntimeAction::Bypass) {
                        node.bypassed = value;
                        if (!value) {
                            node.bypass_pending.store(false,
                                                      std::memory_order_release);
                            node.bypass_active.store(false,
                                                     std::memory_order_release);
                        } else if (can_deliver_final_block) {
                            node.midi_panic_required.store(
                                true, std::memory_order_release);
                            node.bypass_pending.store(true,
                                                      std::memory_order_release);
                        } else {
                            node.bypass_pending.store(false,
                                                      std::memory_order_release);
                            node.bypass_active.store(true,
                                                     std::memory_order_release);
                            if (midi_routed && node.plugin != nullptr &&
                                entry->second <
                                    active_graph->plugin_handles.size()) {
                                reset_plugin = active_graph->plugin_handles[
                                    entry->second];
                            }
                        }
                    } else {
                        node.muted = value;
                        if (!value) {
                            node.mute_pending.store(false,
                                                    std::memory_order_release);
                            node.mute_active.store(false,
                                                   std::memory_order_release);
                        } else if (can_deliver_final_block) {
                            node.midi_panic_required.store(
                                true, std::memory_order_release);
                            node.mute_pending.store(true,
                                                    std::memory_order_release);
                        } else {
                            node.mute_pending.store(false,
                                                    std::memory_order_release);
                            node.mute_active.store(true,
                                                   std::memory_order_release);
                            if (midi_routed && node.plugin != nullptr &&
                                entry->second <
                                    active_graph->plugin_handles.size()) {
                                reset_plugin = active_graph->plugin_handles[
                                    entry->second];
                            }
                        }
                    }
                }
            }
        }
        // Queued before another graph can go live, and so ahead of the result
        // of the apply that brings it. Afterwards the application would take it
        // for a switch of the new graph's node.
        if (found) emit_node_runtime_control(node_id, action, value, origin);
    }

    if (!found) {
        push_event(Event{EVENT_ERROR, 1,
                         "runtime MIDI control target unavailable"});
        return;
    }

    // If the node was already hard-silent (or no callback is running), a final
    // block cannot carry panic. Reset on the JUCE message thread instead.
    if (reset_plugin && reset_plugin->instance) {
        auto* manager = juce::MessageManager::getInstanceWithoutCreating();
        if (manager != nullptr) {
            auto reset = [alive = this->alive, this, node_id, reset_plugin] {
                if (!alive->load(std::memory_order_acquire)) return;
                std::lock_guard<std::mutex> lock(plugin_mutex);
                const auto current = plugin_cache.find(node_id);
                if (current != plugin_cache.end() &&
                    current->second.plugin == reset_plugin &&
                    reset_plugin->instance) {
                    reset_plugin->instance->reset();
                }
            };
            if (manager->isThisTheMessageThread()) reset();
            else (void)engine_detail::safe_call_async(manager, std::move(reset));
        }
    }
}

void AudioEngine::Impl::service_runtime_control_resets() {
    auto* manager = juce::MessageManager::getInstanceWithoutCreating();
    if (manager == nullptr) return;

    struct ResetTarget {
        std::string node_id;
        PluginHandle plugin;
    };
    std::array<ResetTarget, safety_limits::kGraphNodes> targets{};
    std::size_t count = 0;
    {
        std::lock_guard<std::mutex> lock(plugin_mutex);
        if (!active_graph) return;
        for (std::size_t index = 0;
             index < active_graph->nodes.size() && count < targets.size();
             ++index) {
            auto& node = active_graph->nodes[index];
            if (!node.runtime_reset_required.exchange(
                    false, std::memory_order_acq_rel)) {
                continue;
            }
            if (index < active_graph->plugin_handles.size() &&
                active_graph->plugin_handles[index]) {
                targets[count++] =
                    ResetTarget{node.id.toStdString(),
                                active_graph->plugin_handles[index]};
            }
        }
    }

    for (std::size_t index = 0; index < count; ++index) {
        auto target = std::move(targets[index]);
        const auto retry_node_id = target.node_id;
        auto reset = [alive = this->alive, this,
                      target = std::move(target)] {
            if (!alive->load(std::memory_order_acquire)) return;
            std::lock_guard<std::mutex> lock(plugin_mutex);
            const auto current = plugin_cache.find(target.node_id);
            if (current != plugin_cache.end() &&
                current->second.plugin == target.plugin &&
                target.plugin->instance) {
                target.plugin->instance->reset();
            }
        };
        if (!engine_detail::safe_call_async(manager, std::move(reset))) {
            std::lock_guard<std::mutex> lock(plugin_mutex);
            if (active_graph) {
                const auto node = active_graph->node_index.find(
                    retry_node_id);
                if (node != active_graph->node_index.end() &&
                    node->second < active_graph->nodes.size()) {
                    active_graph->nodes[node->second]
                        .runtime_reset_required.store(
                            true, std::memory_order_release);
                }
            }
        }
    }
}

}  // namespace patchtray
