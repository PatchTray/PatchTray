#include "AudioEngineImpl.h"

#include "Diagnostics.h"

#include <algorithm>
#include <unordered_set>

#include <juce_core/juce_core.h>

namespace patchtray {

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
    current_device_layout = std::move(next);
    audio_callback.set_device_layout(current_device_layout);
}

void AudioEngine::Impl::reprepare_graph_in_place(double sample_rate,
                                                  int block_size) {
    if (sample_rate <= 0.0 || block_size <= 0) return;

    std::lock_guard<std::mutex> lock(plugin_mutex);
    if (!active_graph) return;
    std::unordered_set<HostedPlugin*> prepared;
    for (std::size_t i = 0; i < active_graph->plugin_handles.size(); ++i) {
        const auto& handle = active_graph->plugin_handles[i];
        if (!handle || !handle->instance || !prepared.insert(handle.get()).second) {
            continue;
        }
        if (handle->prepared_sample_rate.load(std::memory_order_acquire) == sample_rate &&
            handle->prepared_block_size.load(std::memory_order_acquire) == block_size) {
            continue;
        }
        try {
            const double old_sample_rate =
                handle->prepared_sample_rate.load(std::memory_order_acquire);
            const int old_block_size =
                handle->prepared_block_size.load(std::memory_order_acquire);
            dbg_logf("reprepare_graph_in_place: path=%s old=%.1f/%d new=%.1f/%d",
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
            handle->instance->reset();
            handle->instance->suspendProcessing(false);
            handle->prepared_sample_rate.store(sample_rate, std::memory_order_release);
            handle->prepared_block_size.store(block_size, std::memory_order_release);
            for (std::size_t node = 0; node < active_graph->plugin_handles.size(); ++node) {
                if (active_graph->plugin_handles[node] == handle) {
                    active_graph->nodes[node].failed.store(false, std::memory_order_release);
                }
            }
        } catch (...) {
            // A partially reconfigured instance stays suspended and is
            // bypassed below. Reload Plugin is the explicit recovery path.
            try {
                handle->instance->suspendProcessing(true);
            } catch (...) {
            }
            for (std::size_t node = 0; node < active_graph->plugin_handles.size(); ++node) {
                if (active_graph->plugin_handles[node] == handle) {
                    active_graph->nodes[node].failed.store(true, std::memory_order_release);
                    push_event(Event{
                        EVENT_ERROR, 34,
                        "Plugin could not reconfigure at the current audio format; "
                        "the slot is bypassed. Use Reload Plugin to recover it. (V34)"});
                }
            }
        }
    }
}

void AudioEngine::Impl::fail_apply_with_rollback_on_message_thread(
    const std::shared_ptr<ApplyTransaction>& transaction,
    const std::shared_ptr<ApplySessionSnapshot>& snapshot,
    const DeviceOpenParams& candidate, std::string error_code,
    std::string error_message, bool publish_device_state) {
    if (session_generation.load(std::memory_order_acquire) !=
        transaction->session_generation) {
        ApplyResult superseded;
        superseded.status = ApplyResultStatus::superseded;
        superseded.active_session_available =
            audio_callback_registered.load(std::memory_order_acquire);
        superseded.error_code = apply_result_code::kApplySuperseded;
        superseded.error_message =
            "a newer apply transaction owns the final session state";
        complete_apply_once(transaction, std::move(superseded));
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
    result.rollback_attempted = snapshot && snapshot->old_was_open;
    bool rollback_ok = false;
    if (snapshot && snapshot->old_was_open) {
        const auto rollback = open_device_on_message_thread(
            snapshot->old_identity, transaction->request_id);
        rollback_ok =
            rollback.success &&
            audio_callback_registered.load(std::memory_order_acquire);
        if (rollback_ok) {
            current_device_layout = snapshot->old_layout;
            audio_callback.set_device_layout(current_device_layout);
            reprepare_graph_in_place(
                snapshot->old_rate > 0.0 ? snapshot->old_rate : 48000.0,
                snapshot->old_block > 0 ? snapshot->old_block : 512);
            remember_operational_format(
                snapshot->old_rate > 0.0 ? snapshot->old_rate : 48000.0,
                snapshot->old_block > 0 ? snapshot->old_block : 512);
            audio_callback.set_session_ready(true);
            commit_reconnect_target(active_device_identity);
        } else {
            result.error_message +=
                " | rollback of the previous session failed";
            if (!rollback.error_message.empty()) {
                result.error_message += ": " + rollback.error_message;
            }
            clear_reconnect_target();
        }
    } else {
        clear_reconnect_target();
    }
    device_switch_in_progress.store(false, std::memory_order_release);
    result.rollback_succeeded = rollback_ok;
    result.active_session_available = rollback_ok;
    complete_apply_once(transaction, std::move(result));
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
        ApplyResult result;
        result.status = ApplyResultStatus::superseded;
        result.active_session_available =
            audio_callback_registered.load(std::memory_order_acquire);
        result.error_code = apply_result_code::kApplySuperseded;
        result.error_message =
            "a newer apply transaction owns the final session state";
        complete_apply_once(pending->transaction, std::move(result));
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

void AudioEngine::Impl::apply_audio_session_on_message_thread(
    std::shared_ptr<ApplyTransaction> transaction, DeviceOpenParams params,
    std::string graph_json, std::uint32_t max_plugin_nodes,
    bool preserve_plugin_instances, std::uint64_t generation,
    std::shared_ptr<ApplySessionSnapshot> snapshot) {
    // WIN-11 (spec A7.3): a generation mismatch at entry means a newer apply
    // was accepted before this work ran. Complete superseded exactly once and
    // touch no state — the newer transaction owns final state.
    if (session_generation.load(std::memory_order_acquire) != generation) {
        ApplyResult result;
        result.status = ApplyResultStatus::superseded;
        result.active_session_available =
            audio_callback_registered.load(std::memory_order_acquire);
        result.error_code = apply_result_code::kApplySuperseded;
        result.error_message =
            "a newer apply transaction owns the final session state";
        complete_apply_once(transaction, std::move(result));
        return;
    }
    if (transaction->cancel_requested.load(std::memory_order_acquire)) {
        const bool active =
            audio_callback_registered.load(std::memory_order_acquire);
        if (active) audio_callback.set_session_ready(true);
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
        ApplyResult result;
        result.status = ApplyResultStatus::superseded;
        result.active_session_available =
            audio_callback_registered.load(std::memory_order_acquire);
        result.error_code = apply_result_code::kApplySuperseded;
        result.error_message =
            "a newer apply transaction owns the final session state";
        complete_apply_once(superseded->transaction, std::move(result));
    }

    if (!snapshot) {
        snapshot = std::make_shared<ApplySessionSnapshot>();
        snapshot->old_identity = active_device_identity;
        snapshot->old_layout = current_device_layout;
        snapshot->old_was_open =
            audio_callback_registered.load(std::memory_order_acquire);
        snapshot->old_rate = audio_callback.sample_rate();
        snapshot->old_block = audio_callback.buffer_size();
    }
    const auto& old_identity = snapshot->old_identity;
    const auto& old_layout = snapshot->old_layout;
    const bool old_was_open = snapshot->old_was_open;
    const double old_rate = snapshot->old_rate;
    const int old_block = snapshot->old_block;
    const bool currently_open =
        audio_callback_registered.load(std::memory_order_acquire);

    const bool layout_unchanged = currently_open && old_was_open &&
        old_identity.backend == params.backend &&
        old_identity.juce_type_name == params.juce_type_name &&
        old_identity.display_name == params.display_name &&
        old_identity.input_endpoint_id == params.input_endpoint_id &&
        old_identity.output_endpoint_id == params.output_endpoint_id &&
        old_identity.container_id == params.container_id &&
        old_identity.sample_rate == params.sample_rate &&
        old_identity.buffer_size == params.buffer_size &&
        old_identity.input_channels == params.input_channels &&
        old_identity.output_channels == params.output_channels;

    // WASAPI-exclusive formats are user-owned. If the driver advertises a
    // rate/buffer and the exact production open accepts it, PatchTray commits
    // it directly. Runtime cadence observation may warn, but never blocks this
    // transaction or substitutes another buffer.

    audio_callback.set_session_ready(false);
    if (!layout_unchanged) {
        // WIN-11 (spec A2/A7.4): the structured outcome — not
        // audio_callback_registered — is the evidence that the CANDIDATE open
        // succeeded; an old callback that remained or was restored can no
        // longer masquerade as a successful candidate open.
        const auto open_outcome =
            open_device_on_message_thread(params, transaction->request_id);
        if (session_generation.load(std::memory_order_acquire) != generation) {
            // Superseded mid-open (a newer apply was accepted while this open
            // ran). The newer transaction owns the device and the final state:
            // do not roll back, do not touch reconnect/session state.
            ApplyResult result;
            result.status = ApplyResultStatus::superseded;
            result.active_session_available =
                audio_callback_registered.load(std::memory_order_acquire);
            result.error_code = apply_result_code::kApplySuperseded;
            result.error_message =
                "a newer apply transaction owns the final session state";
            complete_apply_once(transaction, std::move(result));
            return;
        }
        if (transaction->cancel_requested.load(std::memory_order_acquire)) {
            fail_apply_with_rollback_on_message_thread(
                transaction, snapshot, params,
                apply_result_code::kApplyCancelled,
                "the apply transaction was cancelled after device open");
            return;
        }
        if (!open_outcome.success) {
            // WIN-11 (spec A8): the candidate failure result is NOT published
            // when the open first returns failure — the transaction rolls the
            // previous session back FIRST, and the result then describes the
            // final post-rollback state. The candidate's original error
            // code/message is preserved; a rollback failure only appends
            // context, never overwrites the primary error the caller receives.
            ApplyResult result;
            result.status = ApplyResultStatus::failed;
            result.error_code = open_outcome.error_code;
            result.error_message = open_outcome.error_message;
            result.rollback_attempted = old_was_open;
            bool rollback_ok = false;
            if (old_was_open) {
                const auto rollback = open_device_on_message_thread(
                    old_identity, transaction->request_id);
                rollback_ok =
                    rollback.success &&
                    audio_callback_registered.load(std::memory_order_acquire);
                if (rollback_ok) {
                    rebuild_current_device_layout();
                    audio_callback.set_session_ready(true);
                    // A successfully restored session is a freshly reopened
                    // healthy session: commit it as the reconnect target.
                    commit_reconnect_target(active_device_identity);
                } else {
                    result.error_message +=
                        " | rollback of the previous session failed";
                    if (!rollback.error_message.empty()) {
                        result.error_message += ": " + rollback.error_message;
                    }
                    clear_reconnect_target();
                }
            } else {
                // First-ever failure: nothing to roll back, no session left.
                clear_reconnect_target();
            }
            result.rollback_succeeded = rollback_ok;
            result.active_session_available = rollback_ok;
            complete_apply_once(transaction, std::move(result));
            return;
        }
        rebuild_current_device_layout();
    }

    const double new_rate = audio_callback.sample_rate() > 0.0
                                ? audio_callback.sample_rate() : 48000.0;
    const int new_block = audio_callback.buffer_size() > 0
                              ? audio_callback.buffer_size() : 512;
    const bool runtime_format_changed =
        old_was_open && operational_format_changed(new_rate, new_block);
    if (old_was_open && (new_rate != old_rate || new_block != old_block)) {
        reprepare_graph_in_place(new_rate, new_block);
    }

    set_graph_async(
        std::move(graph_json), max_plugin_nodes, generation,
        preserve_plugin_instances, transaction,
        [alive = this->alive, this, transaction, snapshot,
         params = std::move(params), generation, layout_unchanged,
         runtime_format_changed, new_rate, new_block](
            GraphApplyOutcome outcome) mutable {
            if (!alive->load(std::memory_order_acquire)) return;
            finish_audio_session_graph_apply(
                std::move(transaction), std::move(snapshot),
                std::move(params), generation, layout_unchanged,
                runtime_format_changed, new_rate, new_block,
                std::move(outcome));
        });
}

void AudioEngine::Impl::finish_audio_session_graph_apply(
    std::shared_ptr<ApplyTransaction> transaction,
    std::shared_ptr<ApplySessionSnapshot> snapshot,
    DeviceOpenParams params, std::uint64_t generation,
    bool layout_unchanged, bool runtime_format_changed,
    double new_rate, int new_block, GraphApplyOutcome outcome) {
    (void)params;
    const auto& old_identity = snapshot->old_identity;
    const auto& old_layout = snapshot->old_layout;
    const bool old_was_open = snapshot->old_was_open;
    const double old_rate = snapshot->old_rate;
    const int old_block = snapshot->old_block;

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
        ApplyResult result;
        result.status = ApplyResultStatus::superseded;
        result.active_session_available =
            audio_callback_registered.load(std::memory_order_acquire);
        result.error_code = apply_result_code::kApplySuperseded;
        result.error_message =
            "a newer apply transaction owns the final session state";
        complete_apply_once(transaction, std::move(result));
        return;
    }
    if (outcome.succeeded) {
        remember_operational_format(new_rate, new_block);
        audio_callback.set_session_ready(true);
        if (runtime_format_changed) {
            emit_format_change_notice(new_rate, new_block, generation);
        }
        // WIN-11 (spec A7.7/A9): `applied` means the device is open, the graph
        // has been published, the operational format was recorded, and the
        // session is unmuted — only now does the transaction commit the active
        // identity as the reconnect target and complete the request. The ACK
        // remains for diagnostics but is no longer the persistence authority.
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
        result.rollback_attempted = old_was_open;
        bool rollback_ok = false;
        if (old_was_open) {
            const auto rollback = open_device_on_message_thread(
                old_identity, transaction->request_id);
            rollback_ok =
                rollback.success &&
                audio_callback_registered.load(std::memory_order_acquire);
            if (rollback_ok) {
                current_device_layout = old_layout;
                reprepare_graph_in_place(
                    old_rate > 0.0 ? old_rate : 48000.0,
                    old_block > 0 ? old_block : 512);
                remember_operational_format(
                    old_rate > 0.0 ? old_rate : 48000.0,
                    old_block > 0 ? old_block : 512);
                audio_callback.set_session_ready(true);
                commit_reconnect_target(active_device_identity);
            } else {
                result.error_message +=
                    " | rollback of the previous session failed";
                if (!rollback.error_message.empty()) {
                    result.error_message += ": " + rollback.error_message;
                }
                clear_reconnect_target();
            }
        } else {
            clear_reconnect_target();
        }
        result.rollback_succeeded = rollback_ok;
        result.active_session_available = rollback_ok;
    } else {
        // The unchanged device was retained and never torn down: no rollback
        // was needed, the old session is still active, and its committed
        // reconnect target remains valid.
        audio_callback.set_session_ready(true);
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
