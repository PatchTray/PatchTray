#include "AudioEngineImpl.h"

#include "Diagnostics.h"

#include <algorithm>
#include <unordered_set>

#include <juce_core/juce_core.h>

namespace patchtray {

using engine_detail::dbg_log;
using engine_detail::dbg_logf;

namespace {

void build_absolute_to_dense(const std::vector<int>& active,
                             std::vector<int>& destination) {
    destination.assign(
        static_cast<std::size_t>(safety_limits::kDeviceChannelsPerDirection), -1);
    for (std::size_t slot = 0; slot < active.size(); ++slot) {
        const int absolute = active[slot];
        if (safety_limits::device_channel_index_valid(absolute)) {
            destination[static_cast<std::size_t>(absolute)] =
                static_cast<int>(slot);
        }
    }
}

}  // namespace

void AudioEngine::Impl::rebuild_current_device_layout() {
    DeviceIoLayout next;
    next.generation = current_device_layout.generation + 1;
    if (next.generation == 0) next.generation = 1;

    if (split_session) {
        // The duplex session owns one full-duplex JUCE device driving
        // audio_callback directly (ASIO-style); its actual active channel masks
        // are the authoritative layout, read exactly as the ASIO path reads them
        // from the device_manager device below.
        const auto inputs = split_session->active_input_channels();
        const auto outputs = split_session->active_output_channels();
        for (int channel = 0;
             channel < safety_limits::kDeviceChannelsPerDirection; ++channel) {
            if (inputs[channel]) next.active_input_channels.push_back(channel);
            if (outputs[channel]) next.active_output_channels.push_back(channel);
        }
        build_absolute_to_dense(next.active_input_channels,
                                next.input_absolute_to_callback_slot);
        build_absolute_to_dense(next.active_output_channels,
                                next.output_absolute_to_callback_slot);
    } else if (auto* device = device_manager.getCurrentAudioDevice()) {
        const auto inputs = device->getActiveInputChannels();
        const auto outputs = device->getActiveOutputChannels();
        for (int channel = 0;
             channel < safety_limits::kDeviceChannelsPerDirection; ++channel) {
            if (inputs[channel]) next.active_input_channels.push_back(channel);
            if (outputs[channel]) next.active_output_channels.push_back(channel);
        }
        build_absolute_to_dense(next.active_input_channels,
                                next.input_absolute_to_callback_slot);
        build_absolute_to_dense(next.active_output_channels,
                                next.output_absolute_to_callback_slot);
    }
    set_current_device_layout(std::move(next));
}

void AudioEngine::Impl::set_current_device_layout(DeviceIoLayout next) {
    {
        const std::lock_guard<std::mutex> lock(reconnect_mutex);
        std::swap(current_device_layout, next);
    }
    audio_callback.set_device_layout(current_device_layout);
}

bool AudioEngine::Impl::needs_preparing(const HostedPlugin& plugin,
                                        StreamFormat format) noexcept {
    // Only a failure below leaves a hosted instance suspended. It is then not
    // ready for the format it had before either.
    if (plugin.instance->isSuspended()) {
        return plugin.refused_sample_rate != format.sample_rate ||
               plugin.refused_block_size != format.block_size;
    }
    // A setup-only Voice edit is applied at the next quiescent session apply,
    // even if the user starts again with the very same driver format.
    if (plugin.voice_routing && plugin.voice_routing->needsRestart()) return true;
    return plugin.prepared_sample_rate.load(std::memory_order_acquire) !=
               format.sample_rate ||
           plugin.prepared_block_size.load(std::memory_order_acquire) !=
               format.block_size;
}

void AudioEngine::Impl::prepare_plugin_locked(const PluginHandle& handle,
                                              StreamFormat format) {
    const auto [sample_rate, block_size] = format;
    if (!needs_preparing(*handle, format)) return;

    const auto mark_active_nodes = [&](bool failed) {
        int marked = 0;
        if (!active_graph) return marked;
        for (std::size_t node = 0; node < active_graph->plugin_handles.size(); ++node) {
            if (active_graph->plugin_handles[node] == handle) {
                active_graph->nodes[node].failed.store(failed, std::memory_order_release);
                ++marked;
            }
        }
        return marked;
    };
    try {
        const double old_sample_rate =
            handle->prepared_sample_rate.load(std::memory_order_acquire);
        const int old_block_size =
            handle->prepared_block_size.load(std::memory_order_acquire);
        dbg_logf("prepare_plugin: path=%s old=%.1f/%d new=%.1f/%d",
                 handle->path.toStdString().c_str(), old_sample_rate,
                 old_block_size, sample_rate, block_size);

        // JUCE's plug-in lifecycle requires a running processor to be
        // suspended and released before prepareToPlay is called for a new
        // format. Calling prepareToPlay twice without releaseResources
        // leaves some VST3 delay/modulation buffers interpreting their
        // existing storage at the wrong rate: audible crackling with no
        // callback xrun. session_ready is already false, so the audio
        // thread cannot enter processBlock during this sequence.
        handle->instance->suspendProcessing(true);
        if (old_sample_rate > 0.0 && old_block_size > 0) {
            handle->instance->releaseResources();
        }
        handle->instance->setPlayConfigDetails(
            std::max(1, handle->num_inputs),
            std::max(1, handle->num_outputs), sample_rate, block_size);
        handle->instance->prepareToPlay(sample_rate, block_size);
        if (handle->voice_routing) {
            const int delay = handle->instance->getLatencySamples();
            handle->latency_samples.store(delay, std::memory_order_release);
            latency_dirty.store(true, std::memory_order_release);
        }
        handle->instance->reset();
        handle->instance->suspendProcessing(false);
        handle->prepared_sample_rate.store(sample_rate, std::memory_order_release);
        handle->prepared_block_size.store(block_size, std::memory_order_release);
        handle->refused_sample_rate = 0.0;
        handle->refused_block_size = 0;
        mark_active_nodes(false);
    } catch (...) {
        // A partially reconfigured instance stays suspended and is bypassed, in
        // this graph and in every later one that reuses it. Another format is
        // tried again. At this one, Reload Plugin is the recovery path.
        try {
            handle->instance->suspendProcessing(true);
        } catch (...) {
        }
        handle->refused_sample_rate = sample_rate;
        handle->refused_block_size = block_size;
        for (int left = mark_active_nodes(true); left > 0; --left) {
            push_event(Event{
                EVENT_ERROR, 34,
                "Plugin could not reconfigure at the current audio format; "
                "the slot is bypassed. Use Reload Plugin to recover it. (V34)"});
        }
    }
}

void AudioEngine::Impl::reprepare_graph_in_place(double sample_rate,
                                                  int block_size) {
    if (sample_rate <= 0.0 || block_size <= 0) return;

    std::lock_guard<std::mutex> lock(plugin_mutex);
    if (!active_graph) return;
    std::unordered_set<HostedPlugin*> prepared;
    for (const auto& handle : active_graph->plugin_handles) {
        if (!handle || !handle->instance || !prepared.insert(handle.get()).second) {
            continue;
        }
        prepare_plugin_locked(handle, {sample_rate, block_size});
    }
}

void AudioEngine::Impl::fail_apply_with_rollback_on_message_thread(
    const std::shared_ptr<ApplyTransaction>& transaction,
    const std::shared_ptr<ApplySessionSnapshot>& snapshot,
    const DeviceOpenParams& candidate, std::string error_code,
    std::string error_message, bool publish_device_state) {
    if (session_generation.load(std::memory_order_acquire) !=
        transaction->session_generation) {
        complete_apply_superseded(transaction);
        return;
    }

    if (publish_device_state) {
        DeviceSessionState state;
        state.status = "Error";
        state.driver_name = candidate.display_name;
        state.backend = candidate.backend;
        state.juce_type_name = candidate.juce_type_name;
        state.display_name = candidate.display_name;
        state.input_endpoint_id = candidate.input_endpoint_id;
        state.output_endpoint_id = candidate.output_endpoint_id;
        state.container_id = candidate.container_id;
        state.error_code = error_code;
        state.error_message = error_message;
        state.session_generation = transaction->session_generation;
        push_event(Event{EVENT_DEVICE_STATE, 1, device_state_json_ex(state)});
    }

    ApplyResult result;
    result.status = ApplyResultStatus::failed;
    result.error_code = std::move(error_code);
    result.error_message = std::move(error_message);
    restore_previous_session(*transaction,
                             snapshot ? *snapshot : ApplySessionSnapshot{},
                             result);
    device_switch_in_progress.store(false, std::memory_order_release);
    complete_apply_once(transaction, std::move(result));
}

void AudioEngine::Impl::restore_previous_session(
    const ApplyTransaction& transaction, const ApplySessionSnapshot& snapshot,
    ApplyResult& result) {
    const bool restorable = snapshot.old_was_open && snapshot.old_may_resume;
    result.rollback_attempted = restorable;
    result.rollback_succeeded = false;
    result.active_session_available = false;
    if (!restorable) {
        // First-ever session, or one that was lost and must not start again by
        // itself: nothing to go back to. Do not leave the failed candidate open
        // and muted.
        if (audio_callback_registered.load(std::memory_order_acquire)) {
            close_device_on_message_thread(false);
        }
        clear_reconnect_target();
        return;
    }

    const auto rollback = open_device_on_message_thread(
        snapshot.old_identity, transaction.request_id);
    if (!rollback.success ||
        !audio_callback_registered.load(std::memory_order_acquire)) {
        result.error_message += " | rollback of the previous session failed";
        if (!rollback.error_message.empty()) {
            result.error_message += ": " + rollback.error_message;
        }
        clear_reconnect_target();
        return;
    }
    result.rollback_succeeded = true;
    result.active_session_available = true;

    // This input delivered audio before, so the rollback does not wait for it
    // again. If it has gone silent, the watchdog reports and recovers it.
    publish_split_open_state();
    const auto start_generation = audio_callback.start_generation();
    rebuild_current_device_layout();
    // The device usually returns at its old format, but may not.
    double rate = audio_callback.sample_rate();
    if (rate <= 0.0) rate = snapshot.old_rate > 0.0 ? snapshot.old_rate : 48000.0;
    int block = audio_callback.buffer_size();
    if (block <= 0) block = snapshot.old_block > 0 ? snapshot.old_block : 512;
    reprepare_graph_in_place(rate, block);
    remember_operational_format(rate, block);
    {
        // A session accepted meanwhile owns the reconnect target.
        const std::lock_guard<std::mutex> lock(session_generation_mutex);
        if (session_generation.load(std::memory_order_acquire) !=
            transaction.session_generation) {
            return;
        }
        // A successfully restored session is a freshly reopened healthy
        // session: commit it as the reconnect target.
        commit_reconnect_target(active_device_identity);
    }
    make_session_live_if_current(transaction.session_generation,
                                 start_generation);
}

bool AudioEngine::Impl::open_stream_lost() {
    if (audio_callback.stopped_called() ||
        audio_callback.device_error_pending()) {
        return true;
    }
    auto* device =
        split_session ? nullptr : device_manager.getCurrentAudioDevice();
    const bool playing =
        split_session != nullptr
            ? split_session->is_playing() || split_session->awaiting_input()
            : manager_device_playing(device);
    if (!playing) return true;
    const std::lock_guard<std::mutex> lock(reconnect_mutex);
    if (!reconnect_armed) return false;
    // Without automatic reconnect, armed means reported lost and not recovered.
    // With it, a session that has just recovered is armed as well.
    return !reconnect_device_identity.auto_reconnect ||
           !classify_callback_liveness(
                audio_callback.last_callback_time_ms(),
                static_cast<std::uint64_t>(juce::Time::currentTimeMillis()))
                .healthy;
}

bool AudioEngine::Impl::unconfirmed_resume_allowed() {
    if (active_device_identity.auto_reconnect) return true;
    const std::lock_guard<std::mutex> lock(reconnect_mutex);
    return !reconnect_armed && !audio_callback.stopped_called() &&
           !audio_callback.device_error_pending() &&
           audio_callback.start_generation() ==
               audio_callback.live_start_generation();
}

bool AudioEngine::Impl::resume_open_session(
    std::uint64_t expected_generation) {
    const auto start_generation = audio_callback.start_generation();
    if (audio_callback.stopped_called() || !unconfirmed_resume_allowed()) {
        return false;
    }
    const double rate = audio_callback.sample_rate();
    const int block = audio_callback.buffer_size();
    if (rate > 0.0 && block > 0) {
        // A no-op unless the driver changed format while the session was muted.
        reprepare_graph_in_place(rate, block);
        remember_operational_format(rate, block);
    }
    return make_session_live_if_current(expected_generation, start_generation);
}

void AudioEngine::Impl::begin_exclusive_cadence_apply_qualification(
    std::shared_ptr<ApplyTransaction> transaction,
    std::shared_ptr<ApplySessionSnapshot> snapshot,
    DeviceOpenParams params, std::string graph_json,
    std::uint32_t max_plugin_nodes, bool preserve_plugin_instances,
    std::uint64_t generation,
    ExclusiveCadenceQualificationKey qualification_key,
    ExclusiveCadenceProbeTarget target,
    std::uint32_t default_buffer_size_samples,
    std::optional<CadenceControlBaseline> cached_control) {
    auto pending = std::make_shared<PendingExclusiveCadenceApply>();
    pending->transaction = std::move(transaction);
    pending->snapshot = std::move(snapshot);
    pending->params = std::move(params);
    pending->graph_json = std::move(graph_json);
    pending->max_plugin_nodes = max_plugin_nodes;
    pending->preserve_plugin_instances = preserve_plugin_instances;
    pending->generation = generation;
    pending->qualification_key = qualification_key;

    std::weak_ptr<PendingExclusiveCadenceApply> weak_pending = pending;
    pending->job = std::make_shared<ExclusiveCadenceQualificationJob>(
        std::move(target), default_buffer_size_samples, CadenceProbePolicy{},
        std::move(cached_control),
        [alive = this->alive, this, weak_pending](
            CadenceQualificationDecision decision) mutable {
            if (!alive->load(std::memory_order_acquire)) return;
            if (const auto locked = weak_pending.lock()) {
                finish_exclusive_cadence_apply_qualification(
                    locked, std::move(decision));
            }
        });
    pending_exclusive_cadence_apply = pending;
    dbg_logf("exclusive cadence apply: request_id=%llu generation=%llu "
             "starting async qualification sr=%u bs=%u",
             static_cast<unsigned long long>(pending->transaction->request_id),
             static_cast<unsigned long long>(generation),
             qualification_key.format.sample_rate_hz,
             qualification_key.format.buffer_size_samples);
    pending->job->start();
}

void AudioEngine::Impl::finish_exclusive_cadence_apply_qualification(
    const std::shared_ptr<PendingExclusiveCadenceApply>& pending,
    CadenceQualificationDecision decision) {
    if (pending_exclusive_cadence_apply != pending) return;
    pending_exclusive_cadence_apply.reset();

    const auto topology =
        endpoint_topology_generation.load(std::memory_order_acquire);
    const auto now = std::chrono::steady_clock::now();
    const std::string catalog = decision.first_attempt.catalog_id;
    if (!catalog.empty() &&
        decision.first_attempt.topology_generation == topology) {
        std::lock_guard<std::mutex> lock(exclusive_cadence_cache_mutex);
        auto& cache = exclusive_cadence_cache[catalog];
        if (cache.topology_generation != topology) {
            cache.formats.clear();
            cache.qualifications.clear();
            cache.control_baselines.clear();
            cache.topology_generation = topology;
        }
        cache.formats[decision.first_attempt.format] =
            decision.first_attempt;
        cache.qualifications[pending->qualification_key] =
            cadence_qualification_record_from_decision(
                decision, now, CadenceProbePolicy{});
        if (decision.control_baseline &&
            decision.control_baseline->valid) {
            ExclusiveCadenceQualificationKey control_key{
                ExclusiveCadenceFormatKey{
                    decision.control_baseline->sample_rate_hz,
                    decision.control_baseline->buffer_size_samples},
                decision.control_baseline->capture_channels,
                decision.control_baseline->render_channels};
            cache.control_baselines[control_key] =
                *decision.control_baseline;
        }
    }

    pending->job.reset();
    if (session_generation.load(std::memory_order_acquire) !=
        pending->generation) {
        complete_apply_superseded(pending->transaction);
        return;
    }

    if (decision.kind == CadenceQualificationDecisionKind::safe) {
        apply_audio_session_on_message_thread(
            pending->transaction, pending->params, pending->graph_json,
            pending->max_plugin_nodes, pending->preserve_plugin_instances,
            pending->generation, pending->snapshot);
        return;
    }

    std::string code;
    std::string message;
    switch (decision.kind) {
        case CadenceQualificationDecisionKind::unsafe_cadence:
            code = device_error_code::kExclusiveCadenceUnsafe;
            message =
                "WASAPI exclusive callback cadence failed twice at " +
                std::to_string(pending->qualification_key.format.sample_rate_hz) +
                " Hz / " +
                std::to_string(
                    pending->qualification_key.format.buffer_size_samples) +
                " samples. Choose another buffer size or Device Default.";
            break;
        case CadenceQualificationDecisionKind::unsafe_xruns:
            code = device_error_code::kExclusiveCadenceUnsafe;
            message =
                "WASAPI native discontinuities remained materially above "
                "the Device Default baseline on two fresh opens at " +
                std::to_string(pending->qualification_key.format.sample_rate_hz) +
                " Hz / " +
                std::to_string(
                    pending->qualification_key.format.buffer_size_samples) +
                " samples.";
            break;
        case CadenceQualificationDecisionKind::unstable:
            code = device_error_code::kExclusiveCadenceUnstable;
            message =
                "WASAPI exclusive qualification attempts disagreed at " +
                std::to_string(pending->qualification_key.format.sample_rate_hz) +
                " Hz / " +
                std::to_string(
                    pending->qualification_key.format.buffer_size_samples) +
                " samples. The format was not blacklisted; retry it later.";
            break;
        case CadenceQualificationDecisionKind::unsupported:
            code = device_error_code::kFormatNotAccepted;
            message =
                "duplex device does not support the requested exclusive format";
            break;
        case CadenceQualificationDecisionKind::failed:
            code = device_error_code::kDeviceOpenFailed;
            message = "exclusive cadence qualification could not complete: " +
                      decision.diagnostic;
            break;
        case CadenceQualificationDecisionKind::cancelled:
            code = apply_result_code::kApplyCancelled;
            message = "exclusive cadence qualification was cancelled";
            break;
        case CadenceQualificationDecisionKind::safe:
            break;
    }
    fail_apply_with_rollback_on_message_thread(
        pending->transaction, pending->snapshot, pending->params,
        std::move(code), std::move(message));
}

std::string AudioEngine::Impl::asio_layout_problem(
    const std::string& driver_name) {
    // The numbers in the patch mean the channels that the user last applied.
    if (!accepted_asio_layout.empty() &&
        accepted_asio_layout == open_asio_layout()) {
        return {};
    }
    return "PatchTray cannot confirm that the channels of \"" + driver_name +
           "\" are still the ones you applied, so this edit was not applied. "
           "Review the audio device and apply it to continue.";
}

std::string AudioEngine::Impl::keep_format_for_graph_edit(
    ApplySessionSnapshot& snapshot, DeviceOpenParams& params) {
    const bool open =
        snapshot.old_was_open &&
        audio_callback_registered.load(std::memory_order_acquire);
    DeviceOpenParams session;
    if (open) {
        session = snapshot.old_identity;
    } else {
        // Automatic reconnect is between two attempts, with no driver open.
        const std::lock_guard<std::mutex> lock(reconnect_mutex);
        if (reconnect_armed) session = reconnect_device_identity;
    }
    const bool playing = open && !snapshot.old_stream_lost;
    if (session.backend == DeviceBackend::unknown ||
        (!playing && !session.auto_reconnect)) {
        return "Audio stopped before this edit could be applied. Check the "
               "audio device, then start audio again.";
    }

    const auto same_selection = [](auto strict, auto preferred, auto requested) {
        return (preferred > 0 ? preferred : strict) == requested;
    };
    const bool split = device_backend_is_split(session.backend);
    const bool same_route =
        !split || (session.input_endpoint_id == params.input_endpoint_id &&
                   session.output_endpoint_id == params.output_endpoint_id &&
                   session.container_id == params.container_id &&
                   session.latency_profile == params.latency_profile);
    if (session.backend != params.backend ||
        session.juce_type_name != params.juce_type_name ||
        session.display_name != params.display_name || !same_route ||
        !same_selection(session.sample_rate, session.preferred_sample_rate,
                        params.sample_rate) ||
        !same_selection(session.buffer_size, session.preferred_buffer_size,
                        params.buffer_size)) {
        return "This edit was made for another audio device or format than the "
               "one in use, so it was not applied. Review the audio device and "
               "apply it to continue.";
    }
    if (open && !audio_callback.device_accepted()) {
        return "The audio driver changed while \"" + session.display_name +
               "\" was in use, so this edit was not applied. Review the audio "
               "device and apply it to continue.";
    }
    if (playing && !split) {
        auto problem = asio_layout_problem(session.display_name);
        if (!problem.empty()) return problem;
    }

    // A Windows route that is not playing is still asked for the selected
    // format, unless recovery already had to do without it.
    if (playing || !split) {
        hold_selected_format(session, playing ? snapshot.old_rate : 0.0,
                             playing ? snapshot.old_block : 0);
    }
    params.sample_rate = session.sample_rate;
    params.buffer_size = session.buffer_size;
    params.preferred_sample_rate = session.preferred_sample_rate;
    params.preferred_buffer_size = session.preferred_buffer_size;
    if (open) snapshot.old_identity = std::move(session);
    return {};
}

void AudioEngine::Impl::apply_audio_session_on_message_thread(
    std::shared_ptr<ApplyTransaction> transaction, DeviceOpenParams params,
    std::string graph_json, std::uint32_t max_plugin_nodes,
    bool preserve_plugin_instances, std::uint64_t generation,
    std::shared_ptr<ApplySessionSnapshot> snapshot, ApplyScope scope) {
    // WIN-11 (spec A7.3): a generation mismatch at entry means a newer apply
    // was accepted before this work ran. Complete superseded exactly once and
    // touch no state — the newer transaction owns final state.
    if (session_generation.load(std::memory_order_acquire) != generation) {
        complete_apply_superseded(transaction);
        return;
    }
    if (transaction->cancel_requested.load(std::memory_order_acquire)) {
        const bool active =
            audio_callback_registered.load(std::memory_order_acquire);
        if (active) resume_open_session(generation);
        ApplyResult result;
        result.status = ApplyResultStatus::failed;
        result.active_session_available = active;
        result.error_code = apply_result_code::kApplyCancelled;
        result.error_message =
            "the apply transaction was cancelled before device work began";
        complete_apply_once(transaction, std::move(result));
        return;
    }

    // A newer apply may arrive while an older request owns a temporary probe.
    // Cancel the old job, complete it as superseded, and inherit its original
    // session snapshot so the newer request can still roll that session back.
    if (pending_exclusive_cadence_apply &&
        pending_exclusive_cadence_apply->generation != generation) {
        const auto superseded = pending_exclusive_cadence_apply;
        if (!snapshot) snapshot = superseded->snapshot;
        if (superseded->job) superseded->job->cancel();
        pending_exclusive_cadence_apply.reset();
        complete_apply_superseded(superseded->transaction);
    }

    if (!snapshot) {
        snapshot = std::make_shared<ApplySessionSnapshot>();
        snapshot->old_identity = active_device_identity;
        snapshot->old_was_open =
            audio_callback_registered.load(std::memory_order_acquire);
        snapshot->old_rate = audio_callback.sample_rate();
        snapshot->old_block = audio_callback.buffer_size();
        snapshot->old_stream_lost =
            snapshot->old_was_open && open_stream_lost();
        snapshot->old_may_resume = unconfirmed_resume_allowed();
    }
    const bool currently_open =
        audio_callback_registered.load(std::memory_order_acquire);
    if (scope == ApplyScope::graph) {
        auto problem = keep_format_for_graph_edit(*snapshot, params);
        if (!problem.empty()) {
            dbg_logf("apply_audio_session: graph edit refused: %s",
                     problem.c_str());
            // Recovery may have opened this session a moment ago.
            publish_split_open_state();
            if (currently_open) resume_open_session(generation);
            ApplyResult result;
            result.status = ApplyResultStatus::failed;
            result.active_session_available = currently_open;
            result.error_code = apply_result_code::kDeviceReviewRequired;
            result.error_message = std::move(problem);
            complete_apply_once(transaction, std::move(result));
            return;
        }
    } else if (scope == ApplyScope::device && currently_open &&
               snapshot->old_was_open && !snapshot->old_stream_lost) {
        // The driver may have left the selected format without being closed.
        // Then the same request has to open it again, and going back must not
        // ask for what it no longer runs at.
        hold_selected_format(snapshot->old_identity, snapshot->old_rate,
                             snapshot->old_block);
    }
    const auto& old_identity = snapshot->old_identity;

    // Applying the same route to a lost stream has to open it again, because
    // nothing else will. Only when reconnecting stays on does the watchdog own
    // that: it keeps retrying, while a failed open here would end the session.
    const bool reopen_lost_stream =
        snapshot->old_stream_lost &&
        !(old_identity.auto_reconnect && params.auto_reconnect);

    const bool layout_unchanged = currently_open && snapshot->old_was_open &&
        !reopen_lost_stream &&
        old_identity.backend == params.backend &&
        old_identity.juce_type_name == params.juce_type_name &&
        old_identity.display_name == params.display_name &&
        old_identity.input_endpoint_id == params.input_endpoint_id &&
        old_identity.output_endpoint_id == params.output_endpoint_id &&
        old_identity.container_id == params.container_id &&
        old_identity.sample_rate == params.sample_rate &&
        // Set only while recovery is running without the selected format. Any
        // new request then replaces that selection, including "default".
        old_identity.preferred_sample_rate == params.preferred_sample_rate &&
        old_identity.preferred_buffer_size == params.preferred_buffer_size &&
        old_identity.buffer_size == params.buffer_size &&
        old_identity.latency_profile == params.latency_profile &&
        old_identity.input_channels == params.input_channels &&
        old_identity.output_channels == params.output_channels;

    // WASAPI-exclusive formats are user-owned. If the driver advertises a
    // rate/buffer and the exact production open accepts it, PatchTray commits
    // it directly. Runtime cadence observation may warn, but never blocks this
    // transaction or substitutes another buffer.

    // Refused here and not only by the open below, which closes the session that
    // is playing before it looks at the devices.
    if (!layout_unchanged && route_is_virtual_cable_loop(params)) {
        dbg_log("apply_audio_session: refused a loop through a virtual cable");
        publish_split_open_state();
        if (currently_open) resume_open_session(generation);
        ApplyResult result;
        result.status = ApplyResultStatus::failed;
        result.active_session_available = currently_open;
        result.error_code = device_error_code::kVirtualCableLoop;
        result.error_message = kVirtualCableLoopMessage;
        complete_apply_once(transaction, std::move(result));
        return;
    }

    audio_callback.set_session_ready(false);
    ApplyWork work{std::move(transaction), std::move(snapshot),
                   std::move(params),      std::move(graph_json),
                   max_plugin_nodes,       preserve_plugin_instances,
                   generation,             scope};
    if (layout_unchanged) {
        // Recovery may have opened this session a moment ago.
        publish_split_open_state();
        start_apply_graph(std::move(work), true);
        return;
    }
    // WIN-11 (spec A2/A7.4): the structured outcome — not
    // audio_callback_registered — is the evidence that the CANDIDATE open
    // succeeded; an old callback that remained or was restored can no
    // longer masquerade as a successful candidate open.
    auto opened = open_device_on_message_thread(work.params,
                                                work.transaction->request_id);
    if (opened.success) {
        // The device whose loss was reported is closed. An apply that replaces
        // this one must not open the new device again on its account.
        const std::lock_guard<std::mutex> lock(reconnect_mutex);
        if (!reconnect_device_identity.auto_reconnect) reconnect_armed = false;
    }
    // Copies: `work` moves into the function that receives them.
    const auto candidate = work.params;
    const auto owner = work.transaction;
    resume_after_input_check(
        std::move(opened), candidate, generation, owner,
        [this, work = std::move(work)](DeviceOpenOutcome outcome) mutable {
            continue_apply_after_open(std::move(work), std::move(outcome));
        });
}

void AudioEngine::Impl::continue_apply_after_open(ApplyWork work,
                                                  DeviceOpenOutcome opened) {
    if (session_generation.load(std::memory_order_acquire) !=
        work.generation) {
        // Superseded mid-open (a newer apply was accepted while this open
        // ran). The newer transaction owns the device and the final state:
        // do not roll back, do not touch reconnect/session state.
        complete_apply_superseded(work.transaction);
        return;
    }
    if (work.transaction->cancel_requested.load(std::memory_order_acquire)) {
        fail_apply_with_rollback_on_message_thread(
            work.transaction, work.snapshot, work.params,
            apply_result_code::kApplyCancelled,
            "the apply transaction was cancelled after device open");
        return;
    }
    if (!opened.success) {
        // WIN-11 (spec A8): the candidate failure result is NOT published
        // when the open first returns failure — the transaction rolls the
        // previous session back FIRST, and the result then describes the
        // final post-rollback state. The candidate's original error
        // code/message is preserved; a rollback failure only appends
        // context, never overwrites the primary error the caller receives.
        ApplyResult result;
        result.status = ApplyResultStatus::failed;
        result.error_code = std::move(opened.error_code);
        result.error_message = std::move(opened.error_message);
        restore_previous_session(*work.transaction, *work.snapshot, result);
        complete_apply_once(work.transaction, std::move(result));
        return;
    }
    if (work.scope == ApplyScope::graph &&
        work.params.backend == DeviceBackend::asio) {
        // The driver was opened again, so its channels can be new.
        auto problem = asio_layout_problem(work.params.display_name);
        if (!problem.empty()) {
            fail_apply_with_rollback_on_message_thread(
                work.transaction, work.snapshot, work.params,
                apply_result_code::kDeviceReviewRequired, std::move(problem),
                /*publish_device_state=*/false);
            return;
        }
    }
    rebuild_current_device_layout();
    start_apply_graph(std::move(work), false);
}

void AudioEngine::Impl::start_apply_graph(ApplyWork work,
                                          bool layout_unchanged) {
    const auto& snapshot = *work.snapshot;
    const double new_rate = audio_callback.sample_rate() > 0.0
                                ? audio_callback.sample_rate() : 48000.0;
    const int new_block = audio_callback.buffer_size() > 0
                              ? audio_callback.buffer_size() : 512;
    const bool runtime_format_changed =
        snapshot.old_was_open && operational_format_changed(new_rate, new_block);
    // Only the user can accept other channels.
    auto asio_layout = work.scope == ApplyScope::graph ? accepted_asio_layout
                                                       : open_asio_layout();

    // Plug-ins outlive the stream they were prepared for, so the snapshot cannot
    // tell which ones fit this one: after Stop it has no stream, and a superseded
    // apply may have opened this stream without preparing anything. The build
    // checks each instance that the new graph reuses, and no other.
    const auto transaction = work.transaction;
    set_graph_async(
        std::move(work.graph_json), work.max_plugin_nodes, work.generation,
        work.preserve_plugin_instances, transaction,
        [alive = this->alive, this, transaction, snapshot = work.snapshot,
         params = std::move(work.params), generation = work.generation,
         layout_unchanged, runtime_format_changed, new_rate, new_block,
         asio_layout = std::move(asio_layout)](
            GraphApplyOutcome outcome) mutable {
            if (!alive->load(std::memory_order_acquire)) return;
            finish_audio_session_graph_apply(
                std::move(transaction), std::move(snapshot),
                std::move(params), generation, layout_unchanged,
                runtime_format_changed, new_rate, new_block,
                std::move(asio_layout), std::move(outcome));
        },
        StreamFormat{new_rate, new_block});
}

void AudioEngine::Impl::finish_audio_session_graph_apply(
    std::shared_ptr<ApplyTransaction> transaction,
    std::shared_ptr<ApplySessionSnapshot> snapshot,
    DeviceOpenParams params, std::uint64_t generation,
    bool layout_unchanged, bool runtime_format_changed,
    double new_rate, int new_block, std::string asio_layout,
    GraphApplyOutcome outcome) {
    // The graph may have taken seconds to build. If the driver restarted its
    // stream at another format meanwhile, adopt it before going live.
    const auto start_generation = audio_callback.start_generation();
    const double live_rate = audio_callback.sample_rate();
    const int live_block = audio_callback.buffer_size();
    if (outcome.succeeded && !outcome.superseded && live_rate > 0.0 &&
        live_block > 0 && (live_rate != new_rate || live_block != new_block)) {
        reprepare_graph_in_place(live_rate, live_block);
        new_rate = live_rate;
        new_block = live_block;
        runtime_format_changed = true;
    }

    // Pair the post-publication decision/unmute with generation allocation.
    // If this transaction obtains the lock first, its publication and complete
    // success state linearize before the next apply is accepted. If the newer
    // apply obtains it first, this transaction completes superseded and never
    // overwrites the newer apply's session_ready=false transition.
    std::unique_lock<std::mutex> generation_commit_lock(
        session_generation_mutex);
    if (outcome.superseded ||
        session_generation.load(std::memory_order_acquire) != generation) {
        generation_commit_lock.unlock();
        // The generation guard inside set_graph rejected the unpublished
        // candidate, or a newer transaction linearized immediately after the
        // older candidate published. In both cases the newer transaction owns
        // the device and final session state. Rolling the old device back here
        // would tear down that newer transaction's target.
        complete_apply_superseded(transaction);
        return;
    }
    if (outcome.succeeded) {
        remember_operational_format(new_rate, new_block);
        // Stays muted when the stream has just stopped or restarted. The target
        // committed below lets the reconnect watchdog finish that recovery.
        if (!audio_callback.make_session_live(start_generation)) {
            dbg_log("finish_audio_session_graph_apply: stream changed at "
                    "commit; session stays muted until it is recovered");
        }
        if (runtime_format_changed) {
            emit_format_change_notice(new_rate, new_block, generation);
        }
        // WIN-11 (spec A7.7/A9): `applied` means the device is open, the graph
        // has been published, the operational format was recorded, and the
        // session is unmuted — only now does the transaction commit the active
        // identity as the reconnect target and complete the request. The ACK
        // remains for diagnostics but is no longer the persistence authority.
        // A retained device keeps its identity, but this preference is not part
        // of it and may be all that the request changed.
        active_device_identity.auto_reconnect = params.auto_reconnect;
        accepted_asio_layout = std::move(asio_layout);
        commit_reconnect_target(active_device_identity);
        push_event(Event{EVENT_ACK, 0,
                         "audio session transaction applied: generation " +
                             std::to_string(generation)});
        ApplyResult result;
        result.status = ApplyResultStatus::applied;
        result.active_session_available = true;
        complete_apply_once(transaction, std::move(result));
        return;
    }
    generation_commit_lock.unlock();

    // Candidate compilation failed. The old immutable graph was never
    // replaced; restore the previous device/layout and prepared format.
    // WIN-11 (spec A7.6/A8): complete failed only after the rollback block
    // finishes, and let the result describe the final post-rollback state.
    ApplyResult result;
    result.status = ApplyResultStatus::failed;
    result.error_code = outcome.error_code.empty()
                            ? apply_result_code::kGraphApplyFailed
                            : outcome.error_code;
    result.error_message = outcome.error_message.empty()
                               ? "graph construction or publication failed; "
                                 "the previous session was restored"
                               : outcome.error_message;
    if (!layout_unchanged) {
        close_device_on_message_thread(false);
        restore_previous_session(*transaction, *snapshot, result);
    } else {
        // The unchanged device was retained and never torn down: no rollback
        // was needed, the old session is still active, and its committed
        // reconnect target remains valid.
        resume_open_session(generation);
        result.rollback_attempted = false;
        result.active_session_available =
            audio_callback_registered.load(std::memory_order_acquire);
        if (!outcome.cancelled) {
            result.error_message =
                "graph construction or publication failed; the unchanged "
                "session was retained";
        }
    }
    complete_apply_once(transaction, std::move(result));
}

}  // namespace patchtray
