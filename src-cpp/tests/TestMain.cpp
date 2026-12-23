extern int patchtray_run_native_tests();
extern int patchtray_run_endpoint_identity_tests();
extern int patchtray_run_split_duplex_session_tests();
extern int patchtray_run_device_catalog_tests();
extern int patchtray_run_exclusive_cadence_probe_tests();
extern int patchtray_run_apply_result_tests();
extern int patchtray_run_arrival_diagnostics_tests();
extern int patchtray_run_independent_route_tests();
extern int patchtray_run_headphone_monitor_tests();
extern int patchtray_run_midi_toggle_tests();

int main() {
    // Run every suite even when an earlier one fails so one CTest invocation
    // reports all failures at once.
    const int native = patchtray_run_native_tests();
    const int endpoint_identity = patchtray_run_endpoint_identity_tests();
    const int split_duplex_session = patchtray_run_split_duplex_session_tests();
    const int device_catalog = patchtray_run_device_catalog_tests();
    const int exclusive_cadence_probe =
        patchtray_run_exclusive_cadence_probe_tests();
    const int apply_result = patchtray_run_apply_result_tests();
    const int arrival_diagnostics = patchtray_run_arrival_diagnostics_tests();
    const int independent_route = patchtray_run_independent_route_tests();
    const int headphone_monitor = patchtray_run_headphone_monitor_tests();
    const int midi_toggle = patchtray_run_midi_toggle_tests();
    return (native == 0 && endpoint_identity == 0 && split_duplex_session == 0 &&
            device_catalog == 0 && exclusive_cadence_probe == 0 &&
            apply_result == 0 && arrival_diagnostics == 0 &&
            independent_route == 0 && headphone_monitor == 0 &&
            midi_toggle == 0)
               ? 0
               : 1;
}
